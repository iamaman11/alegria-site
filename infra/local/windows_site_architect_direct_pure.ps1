#requires -Version 7.0
<#
Private native siteArchitect single-step transport. No Access, approval, grant,
SQL issuer, provider client, public listener or per-task build.

Status:   inspect the exact installed native owner set; no Temporal Start.
Validate: validate the outer JSON envelope offline; no Docker access.
Run:      send operation + input to the installed orchestrator over Docker stdin.

The operator must already be authorized to use Windows B and its Docker engine.
This process does NOT confer remote/public authorization. Every Run gets a
fresh, printed correlation UUID before Docker exec, allowing History lookup
after a timeout. Unknown Starts are NEVER automatically replayed.
#>
[CmdletBinding()]
param(
    [ValidateSet('Status', 'Validate', 'Run')][string]$Action = 'Status',
    [string]$CommandJson,
    [string]$HomeOnB = 'B:\Alegria'
)

$ErrorActionPreference = 'Stop'

function Assert-PureCommand([string]$Json) {
    if ([string]::IsNullOrWhiteSpace($Json) -or
        [Text.Encoding]::UTF8.GetByteCount($Json) -gt 16384) {
        throw 'INVALID_PURE_COMMAND: expected bounded operation + input JSON'
    }
    try { $command = ConvertFrom-Json -InputObject $Json -AsHashtable -Depth 24 -ErrorAction Stop }
    catch { throw 'INVALID_PURE_COMMAND: invalid JSON' }
    if ($command -isnot [System.Collections.IDictionary] -or
        @($command.Keys).Count -ne 2 -or
        -not $command.Contains('operation') -or -not $command.Contains('input') -or
        $command.operation -isnot [System.Collections.IDictionary] -or
        @($command.operation.Keys).Count -ne 2 -or
        -not $command.operation.Contains('id') -or
        -not $command.operation.Contains('revision') -or
        $command.operation.id -isnot [string] -or
        $command.operation.id -cnotmatch '^[a-z][a-z0-9._-]{0,127}$' -or
        $command.operation.revision -isnot [long] -and $command.operation.revision -isnot [int] -or
        $command.operation.revision -lt 1 -or
        $command.input -isnot [System.Collections.IDictionary]) {
        throw 'INVALID_PURE_COMMAND: only operation{id,revision} and input{} are allowed'
    }
    return $command
}

function Get-ExpectedPureOwnerEnvironment([string]$Role, [string]$BuildId) {
    # Each entry must be an independent string. In PowerShell, an ungrouped
    # string + variable inside @(..., ...) can absorb the following entries.
    $expected = @(
        "WORKER_BUILD_ID=$BuildId"
        'TEMPORAL_URL=http://temporal-server:7233'
        'TEMPORAL_NAMESPACE=site-architect-pilot'
    )
    if ($Role -ne 'acquisition') {
        $expected += 'TEMPORAL_OPERATION_DAG_CATALOG_PATH=/etc/alegria/acquisition-catalog.json'
    }
    if ($Role -eq 'orchestrator') {
        $expected += 'ALLOW_OPERATION_DAG_V2_WITH_OWNER_VALIDATION=true'
        $expected += 'TEMPORAL_ORCHESTRATOR_TASK_QUEUE=alegria-operation-dag-v2'
    }
    return $expected
}

if ($Action -ne 'Status') { $pureCommand = Assert-PureCommand $CommandJson }
if ($Action -eq 'Validate') {
    Write-Output 'PURE_COMMAND=STRUCTURALLY_VALID_NOT_STARTED OWNER_DTO=NOT_VALIDATED'
    return
}

. (Join-Path $PSScriptRoot 'windows_site_architect_process.ps1')
$docker = Join-Path $HomeOnB 'docker\app\resources\bin\docker.exe'
if (-not (Test-Path -LiteralPath $docker -PathType Leaf)) {
    throw 'NATIVE_TRANSPORT_NO_GO: exact Windows B Docker CLI absent'
}
foreach ($variable in @('DOCKER_HOST','DOCKER_CONTEXT','DOCKER_CONFIG',
        'DOCKER_TLS_VERIFY','DOCKER_CERT_PATH')) {
    if ([Environment]::GetEnvironmentVariable($variable)) {
        throw "NATIVE_TRANSPORT_NO_GO: unexpected $variable override"
    }
}

function Invoke-PureDockerRead([string[]]$Arguments, [string]$Stage) {
    $result = Invoke-BoundedSiteArchitectProcess -Executable $script:docker `
        -Arguments (@('--context', 'desktop-linux') + $Arguments) -TimeoutSeconds 12
    if ($result.timed_out -or $result.error_kind -or $result.exit_code -ne 0) {
        throw "NATIVE_TRANSPORT_NO_GO: $Stage not verified"
    }
    return $result.stdout.Trim()
}

$endpoint = Invoke-PureDockerRead @('context','inspect','desktop-linux',
    '--format','{{.Endpoints.docker.Host}}') 'desktop endpoint'
$identity = Invoke-PureDockerRead @('info','--format','{{.Name}}|{{.OSType}}|{{.OperatingSystem}}') 'Docker engine'
if ($endpoint -cne 'npipe:////./pipe/dockerDesktopLinuxEngine' -or
    $identity -cne 'docker-desktop|linux|Docker Desktop') {
    throw 'NATIVE_TRANSPORT_NO_GO: unexpected Docker daemon'
}

$network = Resolve-SiteArchitectPilotNetwork $docker
$owners = @(
    @{Name='alegria_site_architect_orchestrator_pilot_v1'; Role='orchestrator'},
    @{Name='alegria_site_architect_acquisition_pilot_v1'; Role='acquisition'},
    @{Name='alegria_site_architect_semantic_pilot_v1'; Role='semantic'}
)
$sourceSha = $null
foreach ($owner in $owners) {
    $containerJson = Invoke-PureDockerRead @('container','inspect',$owner.Name,
        '--format','{{json .}}') "inspect $($owner.Role)"
    $container = ConvertFrom-Json -InputObject $containerJson
    if (-not ($container.Config.Image -cmatch ('^alegria-site-architect-' + $owner.Role + ':([a-f0-9]{40})$'))) {
        throw "NATIVE_TRANSPORT_NO_GO: $($owner.Role) image is unpinned"
    }
    $sha = $Matches[1]
    if ($null -eq $sourceSha) { $sourceSha = $sha }
    if ($sha -cne $sourceSha -or
        $container.State.Running -ne $true -or
        $container.State.Health.Status -cne 'healthy' -or
        $container.Config.Labels.'com.docker.compose.project' -cne 'alegria-site-architect-owners' -or
        $container.Config.Labels.'com.docker.compose.service' -cne $owner.Role -or
        $container.Config.Labels.'com.docker.compose.oneoff' -cne 'False' -and
            $container.Config.Labels.'com.docker.compose.oneoff' -cne 'false' -or
        $container.HostConfig.NetworkMode -cne $network -or
        $container.HostConfig.ReadonlyRootfs -ne $true -or
        $container.HostConfig.Privileged -eq $true -or
        @($container.HostConfig.CapDrop) -notcontains 'ALL' -or
        @($container.HostConfig.PortBindings.PSObject.Properties).Count -ne 0) {
        throw "NATIVE_TRANSPORT_NO_GO: $($owner.Role) is not a healthy isolated owner"
    }
    $imageJson = Invoke-PureDockerRead @('image','inspect',$container.Config.Image,
        '--format','{{json .}}') "verify $($owner.Role) image"
    $image = ConvertFrom-Json -InputObject $imageJson
    $entrypoint = '/usr/local/bin/temporal_' + $owner.Role
    if ($owner.Role -eq 'semantic') { $entrypoint = '/usr/local/bin/temporal_semantic_pure' }
    if ($owner.Role -eq 'acquisition') { $entrypoint = '/usr/local/bin/temporal_acquisition_pure' }
    if ($container.Image -cne $image.Id -or
        $image.Config.Labels.'by.alegria.source-head-sha' -cne $sourceSha -or
        @($image.Config.Entrypoint).Count -ne 1 -or
        $image.Config.Entrypoint[0] -cne $entrypoint) {
        throw "NATIVE_TRANSPORT_NO_GO: $($owner.Role) image identity differs"
    }
    if ($owner.Role -eq 'orchestrator' -and
        $image.Config.Labels.'by.alegria.site-architect-direct-pure-v1' -cne 'true') {
        throw 'NATIVE_TRANSPORT_NO_GO: orchestrator image predates direct pure runner'
    }
    $expectedEnvironment = @(Get-ExpectedPureOwnerEnvironment $owner.Role $sourceSha)
    if ($owner.Role -ne 'acquisition') {
        if (@($container.Mounts | Where-Object { $_.Destination -ceq '/etc/alegria' -and $_.RW -eq $false }).Count -ne 1) {
            throw "NATIVE_TRANSPORT_NO_GO: $($owner.Role) trusted catalog not read-only"
        }
    }
    foreach ($pair in $expectedEnvironment) {
        if (@($container.Config.Env) -cnotcontains $pair) {
            throw "NATIVE_TRANSPORT_NO_GO: $($owner.Role) installed environment differs"
        }
    }
}

if ($Action -eq 'Status') {
    Write-Output "DIRECT_PURE=INSTALLED_OWNERS_HEALTHY_NOT_STARTED SOURCE_SHA=$sourceSha NETWORK=INTERNAL"
    return
}

# Only this process-owner-scoped opt-in is added to the already confined
# orchestrator. Never add a user-controlled route, tenant, budget or command.
$requestId = [guid]::NewGuid().ToString('D').ToLowerInvariant()
$workflowId = 'alegria-operation-dag-v2-' + $requestId
Write-Output "DIRECT_PURE_START_ATTEMPT request_id=$requestId parent_workflow_id=$workflowId"
$result = Invoke-BoundedSiteArchitectProcess -Executable $docker -TimeoutSeconds 160 `
    -Arguments @('--context','desktop-linux','exec','-i',
        '--env','ALEGRIA_ENABLE_SITE_ARCHITECT_DIRECT_PURE=true',
        '--env','SITE_ARCHITECT_DIRECT_PURE_TENANT_ID=site-architect-pilot',
        '--env',"SITE_ARCHITECT_DIRECT_PURE_REQUEST_ID=$requestId",
        'alegria_site_architect_orchestrator_pilot_v1',
        '/usr/local/bin/temporal_orchestrator','--run-pure-one') `
    -StandardInput $CommandJson
if ($result.timed_out -or $result.error_kind -or $result.exit_code -ne 0) {
    throw "DIRECT_PURE_START_OR_RESULT_UNKNOWN: inspect Temporal History for $workflowId; never replay an uncertain Start. exit=$($result.exit_code)"
}
if ([Text.Encoding]::UTF8.GetByteCount($result.stdout) -gt 262144) {
    throw "DIRECT_PURE_RESULT_TOO_LARGE: inspect Temporal History for $workflowId"
}
try { $response = ConvertFrom-Json -InputObject $result.stdout -ErrorAction Stop }
catch { throw "DIRECT_PURE_RESULT_UNREADABLE: inspect Temporal History for $workflowId" }
if ($response.status -cne 'completed_temporal_result_owner_receipt_unverified' -or
    $response.request_id -cne $requestId -or
    $response.parent_workflow_id -cne $workflowId -or
    [string]::IsNullOrWhiteSpace($response.parent_workflow_run_id) -or
    $null -eq $response.receipt) {
    throw "DIRECT_PURE_RESULT_MISMATCH: inspect Temporal History for $workflowId"
}
Write-Output $result.stdout.Trim()
