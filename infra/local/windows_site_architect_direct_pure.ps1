#requires -Version 7.0
<#
Private native siteArchitect single-step and recipe transport. No Access, approval, grant,
SQL issuer, provider client, public listener or per-task build.

Status:   inspect the exact installed native owner set; no Temporal Start.
Validate: validate the outer JSON envelope offline; no Docker access.
Run:      send operation + input to the installed orchestrator over Docker stdin.
RunRecipe: send typed steps and produced-port bindings to the same orchestrator.
Start:    return the accepted Temporal workflow identity without waiting for completion.
StartRecipe: async start of a typed DAG; later read with GetRun.
GetRun:   read the exact Temporal parent History by a stable request UUID.

The operator must already be authorized to use Windows B and its Docker engine.
This process does NOT confer remote/public authorization. Every Run gets a
fresh, printed correlation UUID before Docker exec, allowing History lookup
after a timeout. Unknown Starts are NEVER automatically replayed.
#>
[CmdletBinding()]
param(
    [ValidateSet('Status', 'Validate', 'Run', 'Start', 'ValidateRecipe', 'RunRecipe', 'StartRecipe', 'GetRun')][string]$Action = 'Status',
    [string]$CommandJson,
    [string]$RequestId,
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

function Assert-PureRecipe([string]$Json) {
    if ([string]::IsNullOrWhiteSpace($Json) -or
        [Text.Encoding]::UTF8.GetByteCount($Json) -gt 65536) {
        throw 'INVALID_PURE_RECIPE: recipe exceeds fixed input budget'
    }
    try { $recipe = ConvertFrom-Json -InputObject $Json -AsHashtable -Depth 40 -ErrorAction Stop }
    catch { throw 'INVALID_PURE_RECIPE: invalid JSON' }
    if ($recipe -isnot [System.Collections.IDictionary] -or
        @($recipe.Keys).Count -ne 1 -or -not $recipe.Contains('steps') -or
        $recipe.steps -isnot [array] -or $recipe.steps.Count -lt 1 -or
        $recipe.steps.Count -gt 64) {
        throw 'INVALID_PURE_RECIPE: expected steps array with 1..64 operations'
    }
    $seenIds = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    foreach ($step in $recipe.steps) {
        if ($step -isnot [System.Collections.IDictionary] -or
            @($step.Keys | Where-Object { $_ -cnotin @('id','operation','inputs','after') }).Count -ne 0 -or
            $step.id -isnot [string] -or $step.id -cnotmatch '^[A-Za-z0-9_-]{1,64}$' -or
            $step.operation -isnot [System.Collections.IDictionary] -or
            @($step.operation.Keys).Count -ne 2 -or
            -not $step.operation.Contains('id') -or -not $step.operation.Contains('revision') -or
            $step.operation.id -isnot [string] -or
            $step.operation.id -cnotmatch '^[a-z][a-z0-9._-]{0,127}$' -or
            ($step.operation.revision -isnot [long] -and
                $step.operation.revision -isnot [int]) -or
            $step.operation.revision -lt 1 -or
            $step.operation.revision -gt 65535 -or
            $step.inputs -isnot [System.Collections.IDictionary]) {
            throw 'INVALID_PURE_RECIPE: invalid step identity, operation or port map'
        }
        if (-not $seenIds.Add($step.id)) {
            throw 'INVALID_PURE_RECIPE: duplicate step identity'
        }
        if ($step.Contains('after') -and
            ($step.after -isnot [array] -or
             @($step.after | Where-Object { $_ -isnot [string] -or $_ -cnotmatch '^[A-Za-z0-9_-]{1,64}$' }).Count -ne 0)) {
            throw 'INVALID_PURE_RECIPE: invalid after dependencies'
        }
        foreach ($port in $step.inputs.Keys) {
            if ($port -isnot [string] -or $port -cnotmatch '^[a-z][a-z0-9_-]{0,63}$') {
                throw 'INVALID_PURE_RECIPE: invalid input port'
            }
            $source = $step.inputs[$port]
            if ($source -isnot [System.Collections.IDictionary] -or
                -not $source.Contains('kind') -or
                $source.kind -cnotin @('literal','produced')) {
                throw 'INVALID_PURE_RECIPE: invalid input source'
            }
            if ($source.kind -ceq 'literal' -and
                (@($source.Keys).Count -ne 2 -or
                 -not $source.Contains('value') -or
                 $source.value -isnot [System.Collections.IDictionary])) {
                throw 'INVALID_PURE_RECIPE: literal source must be a JSON object'
            }
            if ($source.kind -ceq 'produced' -and
                (@($source.Keys).Count -ne 3 -or
                 $source.step -isnot [string] -or
                 $source.step -cnotmatch '^[A-Za-z0-9_-]{1,64}$' -or
                 $source.port -isnot [string] -or
                 $source.port -cnotmatch '^[a-z][a-z0-9_-]{0,63}$')) {
                throw 'INVALID_PURE_RECIPE: produced source must name step and port'
            }
        }
    }
    return $recipe
}

function Assert-PureRequestId([string]$Id) {
    [guid]$parsed = [guid]::Empty
    if ($Id -cnotmatch '^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$' -or
        -not [guid]::TryParse($Id, [ref]$parsed) -or
        $parsed.ToString('D') -cne $Id) {
        throw 'INVALID_PURE_REQUEST_ID: expected canonical UUIDv4'
    }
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

if ($Action -in @('Run','Start','Validate')) { $pureCommand = Assert-PureCommand $CommandJson }
if ($Action -in @('RunRecipe','StartRecipe','ValidateRecipe')) { $pureRecipe = Assert-PureRecipe $CommandJson }
if ($Action -eq 'GetRun') { Assert-PureRequestId $RequestId }
if ($Action -in @('Start','StartRecipe') -and $RequestId) { Assert-PureRequestId $RequestId }
if ($Action -eq 'Validate') {
    Write-Output 'PURE_COMMAND=STRUCTURALLY_VALID_NOT_STARTED OWNER_DTO=NOT_VALIDATED'
    return
}
if ($Action -eq 'ValidateRecipe') {
    Write-Output 'PURE_RECIPE=STRUCTURALLY_VALID_NOT_STARTED OWNER_DTO=NOT_VALIDATED'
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
$requestId = if ($Action -eq 'GetRun' -or ($Action -in @('Start','StartRecipe') -and $RequestId)) { $RequestId } else {
    [guid]::NewGuid().ToString('D').ToLowerInvariant()
}
$workflowId = 'alegria-operation-dag-v2-' + $requestId
if ($Action -ne 'GetRun') {
    Write-Output "DIRECT_PURE_START_ATTEMPT request_id=$requestId parent_workflow_id=$workflowId"
}
$nativeAction = if ($Action -eq 'GetRun') { '--read-pure-run' }
    elseif ($Action -eq 'StartRecipe') { '--start-pure-recipe' }
    elseif ($Action -eq 'Start') { '--start-pure-one' }
    elseif ($Action -eq 'RunRecipe') { '--run-pure-recipe' }
    else { '--run-pure-one' }
$argsForDocker = @('--context','desktop-linux','exec',
        '--env','ALEGRIA_ENABLE_SITE_ARCHITECT_DIRECT_PURE=true',
        '--env','SITE_ARCHITECT_DIRECT_PURE_TENANT_ID=site-architect-pilot',
        '--env',"SITE_ARCHITECT_DIRECT_PURE_REQUEST_ID=$requestId",
        'alegria_site_architect_orchestrator_pilot_v1',
        '/usr/local/bin/temporal_orchestrator',$nativeAction)
if ($Action -eq 'GetRun') {
    $result = Invoke-BoundedSiteArchitectProcess -Executable $docker -TimeoutSeconds 35 `
        -Arguments $argsForDocker
} else {
    $timeoutSeconds = if ($Action -in @('Start','StartRecipe')) { 45 } else { 160 }
    $result = Invoke-BoundedSiteArchitectProcess -Executable $docker -TimeoutSeconds $timeoutSeconds `
        -Arguments (@('--context','desktop-linux','exec','-i') + $argsForDocker[3..($argsForDocker.Count-1)]) `
        -StandardInput $CommandJson
}
if ($result.timed_out -or $result.error_kind -or $result.exit_code -ne 0) {
    if ($Action -eq 'GetRun') {
        throw "DIRECT_PURE_HISTORY_UNAVAILABLE: inspect native Temporal History for $workflowId"
    }
    throw "DIRECT_PURE_START_OR_RESULT_UNKNOWN: inspect Temporal History for $workflowId; never replay an uncertain Start. exit=$($result.exit_code)"
}
if ([Text.Encoding]::UTF8.GetByteCount($result.stdout) -gt 262144) {
    throw "DIRECT_PURE_RESULT_TOO_LARGE: inspect Temporal History for $workflowId"
}
try { $response = ConvertFrom-Json -InputObject $result.stdout -ErrorAction Stop }
catch { throw "DIRECT_PURE_RESULT_UNREADABLE: inspect Temporal History for $workflowId" }
if ($Action -eq 'GetRun') {
    if ($response.request_id -cne $requestId -or
        $response.parent_workflow_id -cne $workflowId -or
        $response.status -cnotin @('temporal_running','temporal_failed','temporal_canceled',
            'temporal_terminated','temporal_timed_out',
            'completed_history_observed_owner_unverified') -or
        $response.history_event_count -lt 1) {
        throw 'DIRECT_PURE_HISTORY_MISMATCH: unexpected native readback identity'
    }
    Write-Output $result.stdout.Trim()
    return
}
if ($Action -in @('Start','StartRecipe')) {
    if ($response.status -cne 'accepted' -or
        $response.request_id -cne $requestId -or
        $response.parent_workflow_id -cne $workflowId -or
        [string]::IsNullOrWhiteSpace($response.parent_workflow_run_id) -or
        $response.step_count -lt 1 -or
        ($Action -eq 'StartRecipe' -and $response.step_count -ne $pureRecipe.steps.Count) -or
        ($Action -eq 'Start' -and $response.step_count -ne 1)) {
        throw "DIRECT_PURE_START_UNVERIFIED: inspect Temporal History for $workflowId"
    }
    Write-Output $result.stdout.Trim()
    return
}
if ($response.status -cne 'completed_temporal_result_owner_receipt_unverified' -or
    $response.request_id -cne $requestId -or
    $response.parent_workflow_id -cne $workflowId -or
    [string]::IsNullOrWhiteSpace($response.parent_workflow_run_id) -or
    $null -eq $response.receipt) {
    throw "DIRECT_PURE_RESULT_MISMATCH: inspect Temporal History for $workflowId"
}
if ($Action -eq 'RunRecipe' -and $response.step_count -ne $pureRecipe.steps.Count) {
    throw "DIRECT_PURE_RECIPE_COUNT_MISMATCH: inspect Temporal History for $workflowId"
}
Write-Output $result.stdout.Trim()
