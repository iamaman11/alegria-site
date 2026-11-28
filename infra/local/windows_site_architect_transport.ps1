#requires -Version 7.0
<#
Repeatable, transport-only Windows B siteArchitect pilot lifecycle:
  Status  - read exact two containers, with no changes
  Install - stage three NEW private volumes and bring up GitHub-built ingress/tunnel
  Update  - reconcile changed images/config only; leave unchanged containers alone
  Remove  - remove only these two containers; preserve every volume and backup

No Windows builds, SQL grants, Temporal Starts, Access policy changes or secret
values in process arguments. A nonempty intent directory blocks replacement.
Existing non-Compose v2 containers require an explicit one-time adoption switch.
#>
[CmdletBinding()]
param(
    [ValidateSet('Status', 'Install', 'Update', 'Remove')][string]$Action = 'Status',
    [ValidatePattern('^[a-f0-9]{40}$')][string]$Commit,
    [string]$HomeOnB = 'B:\Alegria',
    [ValidatePattern('^[a-zA-Z0-9][a-zA-Z0-9_.-]+$')][string]$SourceKeyVolume,
    [ValidatePattern('^[a-zA-Z0-9][a-zA-Z0-9_.-]+$')][string]$SourceConnectorVolume,
    [switch]$AdoptExistingTransport
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'windows_site_architect_process.ps1')
$docker = Join-Path $HomeOnB 'docker\app\resources\bin\docker.exe'
$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../..')).Path
$compose = Join-Path $root 'infra\site_architect\compose.transport-pilot.yml'
$project = 'alegria-site-architect-transport'
$ingress = 'alegria_site_architect_ingress_pilot_v2'
$connector = 'alegria_site_architect_cloudflared_pilot_v2'
$signedVolume = 'alegria_site_architect_signed_private_pilot_v2'
$connectorVolume = 'alegria_site_architect_connector_private_pilot_v2'
$intentVolume = 'alegria_site_architect_intents_pilot_v2'
$network = 'alegria_site_architect_private_pilot_v2'
$helper = 'temporalio/admin-tools:1.32.2'
$cloudflared = 'cloudflare/cloudflared:2026.11.2'
$composeArgs = @('compose', '-p', $project, '--project-directory', $root, '-f', $compose)

function Assert-Exit([string]$Stage) {
    # Only git/gh use this legacy native exit check. Docker is always bounded.
    if ($LASTEXITCODE -ne 0) { throw "$Stage failed (exit $LASTEXITCODE)" }
}
function Invoke-GuardedDocker {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$Stage,
        [Parameter(Mandatory)][string[]]$Arguments,
        [ValidateRange(1, 120)][int]$TimeoutSeconds = 12,
        [switch]$Mutating,
        [switch]$AllowMissing
    )
    $result = Invoke-BoundedSiteArchitectProcess -Executable $docker `
        -Arguments $Arguments -TimeoutSeconds $TimeoutSeconds
    if ($result.timed_out -or $result.error_kind -eq 'process_failed_unknown_effect') {
        $classification = if ($Mutating) { 'TIMEOUT_UNKNOWN_EFFECT' } else { 'DOCKER_READ_TIMEOUT' }
        throw "$classification STAGE=$Stage. Inspect exact Docker state; do not replay the operation."
    }
    if ($result.exit_code -ne 0) {
        # Absence is not the same as daemon failure or a permissions error.
        if ($AllowMissing -and $result.exit_code -eq 1 -and
            $result.stderr -match 'No such (object|container)') { return $null }
        $classification = if ($Mutating) { 'MUTATION_RESULT_UNVERIFIED' } else { 'DOCKER_NO_GO' }
        throw "$classification STAGE=$Stage EXIT_CODE=$($result.exit_code). Inspect state; do not replay."
    }
    return $result.stdout.TrimEnd()
}
function Invoke-Compose([string[]]$Arguments) {
    $mutating = $Arguments[0] -ne 'config'
    $deadline = if ($mutating) { 90 } else { 12 }
    Invoke-GuardedDocker -Stage "compose_$($Arguments[0])" `
        -Arguments @($script:composeArgs + $Arguments) -TimeoutSeconds $deadline -Mutating:$mutating | Out-Null
}
function Assert-ExpectedDockerDesktop {
    # Physical Windows B USER readback: 29.11.2026. Never let a configured
    # DOCKER_HOST/CONTEXT redirect privileged writes to a different daemon.
    foreach ($variable in @('DOCKER_HOST','DOCKER_CONTEXT','DOCKER_CONFIG',
            'DOCKER_TLS_VERIFY','DOCKER_CERT_PATH')) {
        if ([Environment]::GetEnvironmentVariable($variable)) {
            throw "DOCKER_TARGET_NO_GO: unexpected $variable override; no mutation"
        }
    }
    $context = Invoke-GuardedDocker -Stage 'docker_context_show' `
        -Arguments @('context','show')
    $endpoint = Invoke-GuardedDocker -Stage 'docker_context_endpoint' `
        -Arguments @('context','inspect','--format','{{.Endpoints.docker.Host}}')
    $identity = Invoke-GuardedDocker -Stage 'docker_engine_identity' `
        -Arguments @('info','--format','{{.Name}}|{{.OSType}}|{{.OperatingSystem}}')
    if ($context -cne 'desktop-linux' -or
        $endpoint -cne 'npipe:////./pipe/dockerDesktopLinuxEngine' -or
        $identity -cne 'docker-desktop|linux|Docker Desktop') {
        throw 'DOCKER_TARGET_NO_GO: expected exact Windows B Docker Desktop Linux Engine; no mutation'
    }
}
function Volumes {
    $names = Invoke-GuardedDocker -Stage 'volume_inventory' -Arguments @('volume','ls','--format','{{.Name}}')
    return @($names -split '\r?\n' | Where-Object { $_ -ne '' })
}
function Assert-Preserved([string[]]$Before) {
    $after = @(Volumes)
    foreach ($name in $Before) {
        if ($name -notin $after) { throw "An existing volume disappeared: $name" }
    }
}
function Container([string]$Name) {
    $raw = Invoke-GuardedDocker -Stage "inspect_container_$Name" `
        -Arguments @('container','inspect',$Name,'--format','{{json .}}') -AllowMissing
    if (-not $raw) { return $null }
    return ($raw | ConvertFrom-Json)
}
function Test-ExactManagedTransport([object]$Data, [string]$Name) {
    $service = if ($Name -ceq $script:ingress) { 'signed-ingress' }
        elseif ($Name -ceq $script:connector) { 'cloudflared' }
        else { throw "Unknown transport container: $Name" }
    return $Data.Config.Labels.'com.docker.compose.project' -ceq $script:project -and
        $Data.Config.Labels.'com.docker.compose.service' -ceq $service -and
        $Data.Config.Labels.'com.docker.compose.oneoff' -ieq 'false'
}
function Assert-CloudflaredIngressIdentity([object]$IngressData, [object]$ConnectorData) {
    if (-not $IngressData -or -not $ConnectorData -or
        $ConnectorData.HostConfig.NetworkMode -cne ('container:' + $IngressData.Id)) {
        throw 'CLOUDFLARED_STALE_INGRESS_NAMESPACE: tunnel is not attached to the current ingress identity'
    }
}
function Enter-TransportLifecycleMutex {
    $mutex = [System.Threading.Mutex]::new($false, 'Global\AlegriaSiteArchitectTransportLifecycle')
    try {
        if (-not $mutex.WaitOne(0)) { throw 'LIFECYCLE_BUSY: transport Install/Update/Remove already running' }
    } catch [System.Threading.AbandonedMutexException] {
        # The last owner may have been killed during a write. Do not assume
        # the previous lifecycle had no effect or auto-repeat it.
        try { $mutex.ReleaseMutex() } catch {}
        $mutex.Dispose()
        throw 'LIFECYCLE_UNKNOWN_PREVIOUS_EFFECT: inspect exact transport state before retry'
    } catch {
        $mutex.Dispose()
        throw
    }
    return $mutex
}
function Assert-Isolated([object]$Data, [string]$Name) {
    if ($Data.HostConfig.Privileged -or -not $Data.HostConfig.ReadonlyRootfs -or
        @($Data.HostConfig.CapDrop) -notcontains 'ALL' -or
        @($Data.HostConfig.PortBindings.PSObject.Properties).Count -gt 0) {
        throw "Unsafe container confinement: $Name"
    }
    if ($Name -ceq $script:ingress -and
        $Data.HostConfig.NetworkMode -cne $script:network) {
        throw "Ingress is not on the dedicated private network: $Name"
    }
    if ($Name -ceq $script:connector) {
        $ingressData = Container $script:ingress
        if (-not $ingressData -or
            $Data.HostConfig.NetworkMode -cne ('container:' + $ingressData.Id)) {
            throw 'cloudflared must share the exact ingress network namespace'
        }
    }
}
function Assert-Empty-Intents {
    $all = @(Volumes)
    if ($script:intentVolume -notin $all) { throw 'Private intent volume not installed' }
    $result = Invoke-GuardedDocker -Stage 'private_intent_preflight' -Mutating -TimeoutSeconds 35 `
        -Arguments @('run','--rm','--user','65532:65532','--network','none',
            '--mount',"type=volume,src=$script:intentVolume,dst=/intents,readonly",
            '--entrypoint','/bin/sh',$script:helper,'-c',
            'test "$(find /intents -mindepth 1 -maxdepth 1 | wc -l)" -eq 0 && echo EMPTY')
    if ($result.Trim() -cne 'EMPTY') {
        throw 'Private intent directory contains grants; refuse automatic cutover'
    }
}
function Assert-Pilot-Images([string]$SourceSha) {
    foreach ($image in @(('alegria-site-architect-pg:' + $SourceSha), $script:cloudflared, $script:helper)) {
        Invoke-GuardedDocker -Stage 'preinstalled_image' -Arguments @('image','inspect',$image,'--format','{{.Id}}') | Out-Null
    }
    $image = 'alegria-site-architect-pg:' + $SourceSha
    $revision = Invoke-GuardedDocker -Stage 'image_provenance' `
        -Arguments @('image','inspect',$image,'--format','{{index .Config.Labels "by.alegria.source-head-sha"}}')
    if ($revision -cne $SourceSha) { throw 'Native owner image source SHA mismatch' }
    $healthContract = Invoke-GuardedDocker -Stage 'image_health_contract' `
        -Arguments @('image','inspect',$image,'--format','{{index .Config.Labels "by.alegria.site-architect-healthcheck-v1"}}')
    if ($healthContract -cne 'true') {
        throw 'NO_GO: imported ingress image lacks native healthcheck-v1; use a new GitHub-built release'
    }
    $entry = Invoke-GuardedDocker -Stage 'image_entrypoint' `
        -Arguments @('image','inspect',$image,'--format','{{json .Config.Entrypoint}}')
    if ($entry -cne '["/usr/local/bin/temporal_pg_effects"]') {
        throw 'Unexpected native ingress owner entrypoint'
    }
}
function Assert-Canonical-Source([string]$SourceSha) {
    foreach ($cli in @('git', 'gh')) {
        if (-not (Get-Command $cli -ErrorAction SilentlyContinue)) { throw "$cli not installed" }
    }
    $head = (& git -C $root rev-parse HEAD | Out-String).Trim()
    Assert-Exit 'read installer source revision'
    $dirty = & git -C $root status --porcelain -- `
        'infra/local/windows_site_architect_transport.ps1' `
        'infra/local/windows_site_architect_process.ps1' `
        'infra/site_architect/compose.transport-pilot.yml'
    Assert-Exit 'verify installer source integrity'
    if (($dirty | Out-String).Trim()) { throw 'Transport installer is locally modified' }
    $remote = (& gh api 'repos/iamaman11/alegria-site/commits/main' --jq .sha | Out-String).Trim()
    Assert-Exit 'read canonical GitHub main'
    if ($head -cne $remote) { throw 'Use the exact current canonical main checkout' }
    & git -C $root merge-base --is-ancestor $SourceSha $head
    Assert-Exit 'native owner image source must be an ancestor of main'
}
function Install-Private-Volumes {
    $old = @(Volumes)
    $needSigned = $script:signedVolume -notin $old
    $needConnector = $script:connectorVolume -notin $old
    $needIntent = $script:intentVolume -notin $old
    if (($needSigned -or $needConnector) -and
        (-not $SourceKeyVolume -or -not $SourceConnectorVolume)) {
        throw 'Fresh secret volumes require BOTH explicit source-volume names'
    }
    if ($needSigned -and $SourceKeyVolume -notin $old) { throw 'Key source volume does not exist' }
    if ($needConnector -and $SourceConnectorVolume -notin $old) { throw 'Token source volume does not exist' }
    foreach ($item in @(@($script:signedVolume, $needSigned),
            @($script:connectorVolume, $needConnector), @($script:intentVolume, $needIntent))) {
        if ($item[1]) {
            Invoke-GuardedDocker -Stage 'create_private_volume' -Mutating -TimeoutSeconds 25 `
                -Arguments @('volume','create','--name',$item[0]) | Out-Null
        }
    }
    if ($needSigned -or $needConnector -or $needIntent) {
        # A one-shot root helper copies only operator-provided secret files into
        # separate new Linux volumes. The bytes never enter PowerShell or logs.
        $mounts = @('--mount', "type=volume,src=$script:signedVolume,dst=/new/signed",
            '--mount', "type=volume,src=$script:connectorVolume,dst=/new/connector",
            '--mount', "type=volume,src=$script:intentVolume,dst=/new/intents")
        $copy = 'set -eu; '
        if ($needSigned) {
            $mounts += @('--mount', "type=volume,src=$SourceKeyVolume,dst=/old/signed,readonly")
            $copy += 'test -s /old/signed/admission.key; cp -p /old/signed/admission.key /new/signed/admission.key; '
        }
        if ($needConnector) {
            $mounts += @('--mount', "type=volume,src=$SourceConnectorVolume,dst=/old/connector,readonly")
            $copy += 'test -s /old/connector/token; cp -p /old/connector/token /new/connector/token; '
        }
        $copy += 'chown 65532:65532 /new/signed /new/connector /new/intents /new/signed/admission.key /new/connector/token; '
        $copy += 'chmod 700 /new/signed /new/connector /new/intents; chmod 600 /new/signed/admission.key /new/connector/token; echo VOLUMES_READY'
        Invoke-GuardedDocker -Stage 'stage_private_secret_volumes' -Mutating -TimeoutSeconds 40 `
            -Arguments @(@('run','--rm','--user','0:0','--network','none') + $mounts +
                @('--entrypoint','/bin/sh',$script:helper,'-c',$copy)) | Out-Null
    }
    # Read-only preflight; no file content leaves the container.
    Invoke-GuardedDocker -Stage 'verify_private_file_modes' -Mutating -TimeoutSeconds 35 `
        -Arguments @('run','--rm','--user','65532:65532','--network','none',
            '--mount',"type=volume,src=$script:signedVolume,dst=/signed,readonly",
            '--mount',"type=volume,src=$script:connectorVolume,dst=/connector,readonly",
            '--entrypoint','/bin/sh',$script:helper,'-c',
            'test -s /signed/admission.key && test -s /connector/token && test "$(stat -c %a /signed/admission.key)" = 600 && test "$(stat -c %a /connector/token)" = 600') | Out-Null
    Assert-Empty-Intents
}

if (-not (Test-Path -LiteralPath $docker -PathType Leaf)) { throw 'Docker CLI missing from B:' }
Invoke-GuardedDocker -Stage 'docker_engine_info' -Arguments @('info','--format','{{.ServerVersion}}') | Out-Null

if ($Action -eq 'Status') {
    Assert-ExpectedDockerDesktop
    foreach ($name in @($ingress, $connector)) {
        $data = Container $name
        if (-not $data) { Write-Output "CONTAINER=$name STATUS=absent"; continue }
        Assert-Isolated $data $name
        $managed = Test-ExactManagedTransport $data $name
        Write-Output "CONTAINER=$name STATUS=$($data.State.Status) MANAGED=$managed IMAGE=$($data.Config.Image)"
    }
    Write-Output "VOLUMES_PRESENT=$(@((Volumes) | Where-Object { $_ -in @($signedVolume,$connectorVolume,$intentVolume) }).Count)/3"
    Write-Output 'SQL_GRANTS=NOT_PROVISIONED_BY_TRANSPORT'
    exit 0
}
if ($AdoptExistingTransport -and $Action -ne 'Install') {
    throw '-AdoptExistingTransport is only permitted for Install'
}
$lifecycleMutex = Enter-TransportLifecycleMutex
try {
Assert-ExpectedDockerDesktop
$before = @(Volumes)
if ($Action -eq 'Remove') {
    $installedCount = 0
    foreach ($name in @($ingress, $connector)) {
        $data = Container $name
        if ($data -and -not (Test-ExactManagedTransport $data $name)) {
            throw "Refuse to remove unmanaged container: $name"
        }
        if ($data) { $installedCount++ }
    }
    if ($installedCount -eq 0) {
        Write-Output "REMOVE=ALREADY_ABSENT PROJECT=$project VOLUMES_PRESERVED=$($before.Count)"
        exit 0
    }
    # Refuse to retire an ingress with live private authorization intents.
    Assert-Empty-Intents
    # Never delete unlisted same-project orphans as an implicit side effect.
    Invoke-Compose @('down')
    Assert-Preserved $before
    Write-Output "REMOVE=PASS PROJECT=$project VOLUMES_PRESERVED=$($before.Count)"
    exit 0
}

if (-not $Commit) { throw "$Action requires a 40-character GitHub owner image SHA" }
Assert-Canonical-Source $Commit
Assert-Pilot-Images $Commit
$env:SITE_ARCHITECT_PG_IMAGE_SHA = $Commit
Invoke-Compose @('config', '--quiet')

if ($Action -eq 'Update') {
    foreach ($name in @($ingress, $connector)) {
        $data = Container $name
        if (-not $data -or -not (Test-ExactManagedTransport $data $name)) {
            throw "Update requires an installed Compose-managed transport: $name"
        }
    }
    Assert-Empty-Intents
} elseif ($Action -eq 'Install') {
    $unmanaged = @()
    foreach ($name in @($ingress, $connector)) {
        $data = Container $name
        if ($data -and -not (Test-ExactManagedTransport $data $name)) {
            Assert-Isolated $data $name
            $unmanaged += $name
        }
    }
    if ($unmanaged.Count -and -not $AdoptExistingTransport) {
        throw 'Unmanaged v2 pilot exists; explicit -AdoptExistingTransport required'
    }
    Install-Private-Volumes
    $networkResult = Invoke-GuardedDocker -Stage 'network_inventory' `
        -Arguments @('network','ls','--format','{{.Name}}')
    $nets = @($networkResult -split '\r?\n' | Where-Object { $_ -ne '' })
    if ($network -notin $nets) {
        Invoke-GuardedDocker -Stage 'create_private_network' -Mutating -TimeoutSeconds 25 `
            -Arguments @('network','create','--driver','bridge',$network) | Out-Null
    }
} else {
    throw 'Unknown transport action'
}

# Check the intent boundary immediately before the next destructive cutover.
Assert-Empty-Intents
if ($unmanaged.Count) {
    # Explicit one-time cutover after all prerequisites are checked. Never -v.
    foreach ($name in @($connector, $ingress)) {
        if ($name -in $unmanaged) {
            Invoke-GuardedDocker -Stage 'retire_unmanaged_transport' -Mutating -TimeoutSeconds 35 `
                -Arguments @('rm','-f',$name) | Out-Null
        }
    }
}
# A dependent cloudflared with network_mode:service:signed-ingress cannot
# safely be reconciled together with an ingress whose container ID changes.
# Bring up the exact ingress service first; only then repair the dependent
# network namespace. On either failure, report UNKNOWN and require readback.
Invoke-Compose @('up','-d','--no-deps','--no-build','--pull','never',
    '--wait','--wait-timeout','60','signed-ingress')
$ingressData = Container $ingress
if (-not $ingressData -or $ingressData.State.Status -cne 'running' -or
    -not (Test-ExactManagedTransport $ingressData $ingress) -or
    $ingressData.State.Health.Status -cne 'healthy') {
    throw 'NO_GO: signed ingress native healthcheck is not healthy; no authorization conclusion'
}
Assert-Isolated $ingressData $ingress
# Guard the second, separately scoped phase against new private intents.
Assert-Empty-Intents
$connectorBefore = Container $connector
if ($connectorBefore -and -not (Test-ExactManagedTransport $connectorBefore $connector)) {
    throw 'Cloudflared ownership changed after ingress cutover; refuse replacement'
}
$upConnector = @('up','-d','--no-deps','--no-build','--pull','never',
    '--wait','--wait-timeout','60')
if ($connectorBefore -and
    $connectorBefore.HostConfig.NetworkMode -cne ('container:' + $ingressData.Id)) {
    # Old ingress namespace: this is the single justified scoped recreation.
    $upConnector += '--force-recreate'
}
$upConnector += 'cloudflared'
Invoke-Compose $upConnector
$connectorData = Container $connector
if (-not $connectorData -or $connectorData.State.Status -cne 'running' -or
    -not (Test-ExactManagedTransport $connectorData $connector)) {
    throw 'Cloudflared scoped Compose readback missing or not running'
}
Assert-CloudflaredIngressIdentity $ingressData $connectorData
$targets = @(
    [PSCustomObject]@{name=$ingress;data=$ingressData}
    [PSCustomObject]@{name=$connector;data=$connectorData}
)
foreach ($target in $targets) {
    Assert-Isolated $target.data $target.name
    if ($target.name -ceq $ingress) {
        Write-Output "SERVICE=HEALTHY NAME=$($target.name) ADMISSION=NOT_CHECKED"
    } else {
        Write-Output "SERVICE=RUNNING NAME=$($target.name) PROVIDER=NOT_VERIFIED"
    }
}
Assert-Preserved $before
Write-Output "$Action=PASS SOURCE_SHA=$Commit PROJECT=$project SQL_GRANTS=NONE"
} finally {
    try { $lifecycleMutex.ReleaseMutex() } finally { $lifecycleMutex.Dispose() }
}
