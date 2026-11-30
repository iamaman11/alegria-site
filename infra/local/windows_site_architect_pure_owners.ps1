#requires -Version 7.0
<#
GitHub-only, fail-closed lifecycle for the three independent native Temporal V2
siteArchitect pilot owners. Status/Install/Update/Remove; no Windows build,
provider access, SQL credential, grant issuance, or Workflow Start.
Every owner release gets an immutable, root-owned catalog volume. Remove
preserves volumes, Temporal namespace, History and database backups.
#>
[CmdletBinding()]
param(
    [ValidateSet('Status', 'Install', 'Update', 'Remove')][string]$Action = 'Status',
    [ValidatePattern('^[a-f0-9]{40}$')][string]$Commit,
    [string]$HomeOnB = 'B:\Alegria',
    [switch]$AdoptExistingOwners
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'windows_site_architect_process.ps1')
$docker = Join-Path $HomeOnB 'docker\app\resources\bin\docker.exe'
$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../..')).Path
$compose = Join-Path $root 'infra\site_architect\compose.pure-owners-pilot.yml'
$project = 'alegria-site-architect-owners'
$network = $null
$namespace = 'site-architect-pilot'
$helper = 'temporalio/admin-tools:1.32.2'
$acquisition = 'alegria_site_architect_acquisition_pilot_v1'
$orchestrator = 'alegria_site_architect_orchestrator_pilot_v1'
$semantic = 'alegria_site_architect_semantic_pilot_v1'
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
        [switch]$AllowMissing,
        [string]$StandardInput
    )
    $invocation = @{
        Executable = $docker; Arguments = $Arguments; TimeoutSeconds = $TimeoutSeconds
    }
    if ($PSBoundParameters.ContainsKey('StandardInput')) { $invocation.StandardInput = $StandardInput }
    $result = Invoke-BoundedSiteArchitectProcess @invocation
    if ($result.timed_out -or $result.error_kind -eq 'process_failed_unknown_effect') {
        $classification = if ($Mutating) { 'TIMEOUT_UNKNOWN_EFFECT' } else { 'DOCKER_READ_TIMEOUT' }
        throw "$classification STAGE=$Stage. Inspect exact Docker state; do not replay the operation."
    }
    if ($result.exit_code -ne 0) {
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
    Invoke-GuardedDocker -Stage "compose_$($Arguments[0])" -Mutating:$mutating `
        -Arguments @($script:composeArgs + $Arguments) -TimeoutSeconds $deadline | Out-Null
}
function Assert-ExpectedDockerDesktop {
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
function Container([string]$Name) {
    $json = Invoke-GuardedDocker -Stage "inspect_container_$Name" `
        -Arguments @('container','inspect',$Name,'--format','{{json .}}') -AllowMissing
    if (-not $json) { return $null }
    return ($json | ConvertFrom-Json)
}
function Volumes {
    $all = Invoke-GuardedDocker -Stage 'volume_inventory' `
        -Arguments @('volume','ls','--format','{{.Name}}')
    return @($all -split '\r?\n' | Where-Object { $_ -ne '' })
}
function Test-ExactManagedOwner([object]$Data, [string]$Name) {
    $service = if ($Name -ceq $script:acquisition) { 'acquisition' }
        elseif ($Name -ceq $script:orchestrator) { 'orchestrator' }
        elseif ($Name -ceq $script:semantic) { 'semantic' }
        else { throw "Unknown native owner: $Name" }
    return $Data.Config.Labels.'com.docker.compose.project' -ceq $script:project -and
        $Data.Config.Labels.'com.docker.compose.service' -ceq $service -and
        $Data.Config.Labels.'com.docker.compose.oneoff' -ieq 'false'
}
function Enter-OwnerLifecycleMutex {
    $mutex = [System.Threading.Mutex]::new($false, 'Global\AlegriaSiteArchitectOwnersLifecycle')
    try {
        if (-not $mutex.WaitOne(0)) { throw 'LIFECYCLE_BUSY: owner Install/Update/Remove already running' }
    } catch [System.Threading.AbandonedMutexException] {
        try { $mutex.ReleaseMutex() } catch {}
        $mutex.Dispose()
        throw 'LIFECYCLE_UNKNOWN_PREVIOUS_EFFECT: inspect exact owner state before retry'
    } catch {
        $mutex.Dispose()
        throw
    }
    return $mutex
}
function Assert-Preserved([string[]]$Before) {
    $current = @(Volumes)
    foreach ($volume in $Before) {
        if ($volume -notin $current) { throw "Existing volume disappeared: $volume" }
    }
}
function Assert-Confined([object]$Data, [string]$Name) {
    if ($Data.HostConfig.NetworkMode -cne $script:network -or
        $Data.HostConfig.Privileged -or -not $Data.HostConfig.ReadonlyRootfs -or
        @($Data.HostConfig.CapDrop) -notcontains 'ALL' -or
        @($Data.HostConfig.PortBindings.PSObject.Properties).Count -gt 0) {
        throw "Unexpected native owner confinement: $Name"
    }
}
function Assert-Pilot-Namespace {
    $raw = Invoke-GuardedDocker -Stage 'temporal_namespace_preflight' -Mutating -TimeoutSeconds 40 `
        -Arguments @('run','--rm','--network',$script:network,'--entrypoint','temporal',
            $script:helper,'operator','namespace','describe','--address','temporal-server:7233',
            '--namespace',$script:namespace,'--output','json')
    $response = ($raw | ConvertFrom-Json)
    if ($response.namespaceInfo.name -cne $script:namespace -or
        $response.namespaceInfo.state -cne 'NAMESPACE_STATE_REGISTERED' -or
        $response.config.workflowExecutionRetentionTtl -cne '86400s') {
        throw 'Dedicated pilot Temporal namespace is missing or changed'
    }
}
function Assert-No-Open-Workflows {
    $raw = Invoke-GuardedDocker -Stage 'temporal_running_workflow_preflight' -Mutating -TimeoutSeconds 40 `
        -Arguments @('run','--rm','--network',$script:network,'--entrypoint','temporal',
            $script:helper,'workflow','list','--address','temporal-server:7233',
            '--namespace',$script:namespace,'--query','ExecutionStatus="Running"',
            '--output','json','--limit','100')
    $found = @(($raw | ConvertFrom-Json))
    if ($found.Count) { throw 'Pilot Temporal has running Workflows; refuse cutover' }
}
function Assert-Canonical-Source([string]$SourceSha) {
    foreach ($tool in @('git','gh')) {
        if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) {
            throw "$tool must be installed for GitHub-only promotion"
        }
    }
    $head = (& git -C $root rev-parse HEAD | Out-String).Trim()
    Assert-Exit 'local installer revision'
    $dirty = & git -C $root status --porcelain -- `
        'infra/local/windows_site_architect_pure_owners.ps1' `
        'infra/local/windows_site_architect_process.ps1' `
        'infra/site_architect/compose.pure-owners-pilot.yml'
    Assert-Exit 'installer source status'
    if (($dirty | Out-String).Trim()) { throw 'Owner installer has uncommitted edits' }
    $remote = (& gh api 'repos/iamaman11/alegria-site/commits/main' --jq .sha | Out-String).Trim()
    Assert-Exit 'canonical main revision'
    if ($head -cne $remote) { throw 'Install/Update require the current exact GitHub main' }
    & git -C $root merge-base --is-ancestor $SourceSha $head
    Assert-Exit 'native owner release must be in accepted main history'
}
function Assert-Owner-Images([string]$SourceSha) {
    foreach ($owner in @('acquisition','orchestrator','semantic')) {
        $image = 'alegria-site-architect-' + $owner + ':' + $SourceSha
        $label = Invoke-GuardedDocker -Stage "image_provenance_$owner" `
            -Arguments @('image','inspect',$image,'--format',
                '{{index .Config.Labels "by.alegria.source-head-sha"}}')
        if ($label -cne $SourceSha) { throw "Wrong attested source for $owner" }
        $healthContract = Invoke-GuardedDocker -Stage "image_health_contract_$owner" `
            -Arguments @('image','inspect',$image,'--format',
                '{{index .Config.Labels "by.alegria.site-architect-healthcheck-v1"}}')
        if ($healthContract -cne 'true') {
            throw "NO_GO: $owner image lacks native healthcheck-v1; use a new GitHub-built release"
        }
        $entry = Invoke-GuardedDocker -Stage "image_entrypoint_$owner" `
            -Arguments @('image','inspect',$image,'--format','{{json .Config.Entrypoint}}')
        $expected = switch ($owner) {
            acquisition { '["/usr/local/bin/temporal_acquisition_pure"]' }
            orchestrator { '["/usr/local/bin/temporal_orchestrator"]' }
            semantic { '["/usr/local/bin/temporal_semantic_pure"]' }
        }
        if ($entry -cne $expected) { throw "Unexpected owner binary $owner" }
    }
    Invoke-GuardedDocker -Stage 'temporal_admin_helper_image' `
        -Arguments @('image','inspect',$script:helper,'--format','{{.Id}}') | Out-Null
}
function Assert-Trusted-Catalog([string]$SourceSha) {
    $script:catalogVolume = 'alegria_site_architect_catalog_pilot_' + $SourceSha
    $acquisitionImage = 'alegria-site-architect-acquisition:' + $SourceSha
    $acquisitionJson = Invoke-GuardedDocker -Stage 'export_acquisition_catalog' -Mutating -TimeoutSeconds 40 `
        -Arguments @('run','--rm','--network','none','--read-only','--cap-drop','ALL',
            '--security-opt','no-new-privileges','--env',('WORKER_BUILD_ID=' + $SourceSha),
            $acquisitionImage,'--export-trusted-catalog-v3')
    $semanticImage = 'alegria-site-architect-semantic:' + $SourceSha
    $semanticJson = Invoke-GuardedDocker -Stage 'export_semantic_catalog' -Mutating -TimeoutSeconds 40 `
        -Arguments @('run','--rm','--network','none','--read-only','--cap-drop','ALL',
            '--security-opt','no-new-privileges','--env',('WORKER_BUILD_ID=' + $SourceSha),
            '--env','ALEGRIA_SEMANTIC_PURE_WORKER_KIND=semantic',
            $semanticImage,'--export-trusted-catalog-v3')
    $document = $acquisitionJson | ConvertFrom-Json
    $semanticDocument = $semanticJson | ConvertFrom-Json
    $expectedIds = @('acquisition.classify_source_page', 'acquisition.evaluate_dom_blocks',
        'acquisition.prepare_entity_span_input')
    $expandedIds = $expectedIds + @('acquisition.html.section')
    $ids = @($document.entries | ForEach-Object { $_.contract.reference.id } | Sort-Object)
    $approvedSets = @(
        (($expectedIds | Sort-Object) -join ',')
        (($expandedIds | Sort-Object) -join ',')
    )
    if ($document.schema_revision -ne 3 -or ($ids -join ',') -cnotin $approvedSets) {
        throw 'Owner catalog differs from the approved Acquisition contract sets'
    }
    foreach ($entry in $document.entries) {
        if ($entry.route.build_id -cne $SourceSha -or
            $entry.route.task_queue -cne 'alegria-acquisition-pure-owner-v1' -or
            $entry.contract.reference.revision -ne 1) {
            throw 'Owner route is not pinned to the exact GitHub binary'
        }
    }
    $semanticIds = @('semantic.canonicalize_mentions', 'semantic.editorial_topics',
        'semantic.entity_spans', 'semantic.layer_route', 'semantic.operational_entities')
    $exportedSemanticIds = @($semanticDocument.entries | ForEach-Object { $_.contract.reference.id } | Sort-Object)
    if ($semanticDocument.schema_revision -ne 3 -or
        ($exportedSemanticIds -join ',') -cne (($semanticIds | Sort-Object) -join ',')) {
        throw 'Owner catalog differs from the approved semantic extraction contract set'
    }
    foreach ($entry in $semanticDocument.entries) {
        if ($entry.route.build_id -cne $SourceSha -or
            $entry.route.task_queue -cne 'alegria-semantic-pure-owner-v1' -or
            $entry.contract.owner -cne 'semantic_extraction' -or
            $entry.route.owner -cne 'semantic_extraction' -or
            $entry.contract.reference.revision -ne 1) {
            throw 'Semantic route is not pinned to the exact GitHub binary and owner queue'
        }
    }
    $combinedEntries = @($document.entries) + @($semanticDocument.entries)
    $combinedIds = @($combinedEntries | ForEach-Object { $_.contract.reference.id } | Sort-Object -Unique)
    if ($combinedEntries.Count -ne $combinedIds.Count) {
        throw 'Duplicate owner route in combined trusted catalog'
    }
    # The installed immutable trust root must contain both independently
    # exported, exact-SHA route sets; never accept an operator-edited catalog.
    $json = ([ordered]@{ schema_revision = 3; entries = $combinedEntries } |
        ConvertTo-Json -Depth 100 -Compress)
    $expectedHash = [Convert]::ToHexString(
        [Security.Cryptography.SHA256]::HashData(
            [Text.Encoding]::UTF8.GetBytes($json.Trim()))).ToLowerInvariant()
    $existing = @(Volumes)
    if ($script:catalogVolume -notin $existing) {
        Invoke-GuardedDocker -Stage 'create_catalog_volume' -Mutating -TimeoutSeconds 25 `
            -Arguments @('volume','create','--name',$script:catalogVolume) | Out-Null
        Invoke-GuardedDocker -Stage 'write_immutable_catalog' -Mutating -TimeoutSeconds 40 `
            -Arguments @('run','--rm','-i','--user','0:0','--network','none',
                '--mount',"type=volume,src=$script:catalogVolume,dst=/etc/alegria",
                '--entrypoint','/bin/sh',$script:helper,'-c',
                'set -eu; umask 077; test ! -e /etc/alegria/acquisition-catalog.json; cat > /etc/alegria/acquisition-catalog.json; chown 0:0 /etc/alegria /etc/alegria/acquisition-catalog.json; chmod 755 /etc/alegria; chmod 444 /etc/alegria/acquisition-catalog.json') `
            -StandardInput ($json + [Environment]::NewLine) | Out-Null
    }
    $onDisk = Invoke-GuardedDocker -Stage 'verify_catalog_sha256' -Mutating -TimeoutSeconds 35 `
        -Arguments @('run','--rm','--user','0:0','--network','none',
            '--mount',"type=volume,src=$script:catalogVolume,dst=/etc/alegria,readonly",
            '--entrypoint','/bin/sh',$script:helper,'-c',
            'set -eu; test "$(stat -c "%a|%u:%g" /etc/alegria)" = "755|0:0"; test "$(stat -c "%a|%u:%g" /etc/alegria/acquisition-catalog.json)" = "444|0:0"; tr -d "\r\n" < /etc/alegria/acquisition-catalog.json | sha256sum | cut -d " " -f1')
    if ($onDisk -cne $expectedHash) { throw 'Installed trusted catalog differs from GitHub native export' }
    Write-Output "CATALOG=PASS SOURCE_SHA=$SourceSha ENTRIES=$($combinedEntries.Count)"
}

if (-not (Test-Path -LiteralPath $docker -PathType Leaf)) { throw 'Docker CLI absent from B:' }
Invoke-GuardedDocker -Stage 'docker_engine_info' -Arguments @('info','--format','{{.ServerVersion}}') | Out-Null

if ($Action -eq 'Status') {
    Assert-ExpectedDockerDesktop
    $network = Resolve-SiteArchitectPilotNetwork $docker
    foreach ($name in @($acquisition, $orchestrator, $semantic)) {
        $data = Container $name
        if (-not $data) { Write-Output "CONTAINER=$name STATUS=absent"; continue }
        Assert-Confined $data $name
        $managed = Test-ExactManagedOwner $data $name
        Write-Output "CONTAINER=$name STATUS=$($data.State.Status) MANAGED=$managed IMAGE=$($data.Config.Image)"
    }
    Write-Output 'SQL_GRANTS=NOT_PROVISIONED_BY_PURE_OWNERS'
    exit 0
}
if ($AdoptExistingOwners -and $Action -ne 'Install') {
    throw '-AdoptExistingOwners applies only to Install'
}
$lifecycleMutex = Enter-OwnerLifecycleMutex
try {
Assert-ExpectedDockerDesktop
$network = Resolve-SiteArchitectPilotNetwork $docker
$env:SITE_ARCHITECT_PILOT_NETWORK = $network
$before = @(Volumes)
if ($Action -eq 'Remove') {
    $installed = $null
    foreach ($name in @($acquisition, $orchestrator, $semantic)) {
        $data = Container $name
        if ($data -and -not (Test-ExactManagedOwner $data $name)) {
            throw "Refuse to remove an unmanaged native owner: $name"
        }
        if ($data) { $installed = $data }
    }
    if (-not $installed) {
        Write-Output "REMOVE=ALREADY_ABSENT PROJECT=$project VOLUMES_PRESERVED=$($before.Count)"
        exit 0
    }
    if ($installed.Config.Image -cnotmatch '^alegria-site-architect-(?:acquisition|orchestrator|semantic):([a-f0-9]{40})$') {
        throw 'Installed managed owner image is not an exact GitHub revision'
    }
    $env:SITE_ARCHITECT_OWNER_IMAGE_SHA = $Matches[1]
    $env:SITE_ARCHITECT_OWNER_CATALOG_VOLUME = 'alegria_site_architect_catalog_pilot_' + $Matches[1]
    Assert-Pilot-Namespace
    Assert-No-Open-Workflows
    # Preserve unrelated orphans even if they share this Compose project label.
    Invoke-Compose @('down')
    Assert-Preserved $before
    Write-Output "REMOVE=PASS PROJECT=$project VOLUMES_PRESERVED=$($before.Count)"
    exit 0
}

if (-not $Commit) { throw "$Action requires an attested 40-character image source SHA" }
Assert-Canonical-Source $Commit
Assert-Owner-Images $Commit
$env:SITE_ARCHITECT_OWNER_IMAGE_SHA = $Commit
$env:SITE_ARCHITECT_OWNER_CATALOG_VOLUME = 'alegria_site_architect_catalog_pilot_' + $Commit
Invoke-Compose @('config', '--quiet')

Assert-Pilot-Namespace
$net = Invoke-GuardedDocker -Stage 'isolated_temporal_network' `
    -Arguments @('network','inspect',$network,'--format','{{.Internal}}')
if ($net -cne 'true') { throw 'Owner network must be internal and not exposed to providers' }

$unmanaged = @()
foreach ($name in @($acquisition, $orchestrator, $semantic)) {
    $data = Container $name
    if ($Action -eq 'Update' -and
        (($name -cne $semantic -and -not $data) -or
         ($data -and -not (Test-ExactManagedOwner $data $name)))) {
        throw "Update requires a fully Compose-managed native owner: $name"
    }
    if ($data -and -not (Test-ExactManagedOwner $data $name)) {
        Assert-Confined $data $name
        $unmanaged += $name
    }
}
if ($unmanaged.Count -and -not $AdoptExistingOwners) {
    throw 'Existing unmanaged native owners require explicit -AdoptExistingOwners'
}
if ($Action -eq 'Update' -or $unmanaged.Count) { Assert-No-Open-Workflows }
Assert-Trusted-Catalog $Commit
# A native mutex prevents overlapping installer commands, not independent
# Temporal starters. Read live workflows again before any container removal.
Assert-No-Open-Workflows
foreach ($name in @($orchestrator, $acquisition, $semantic)) {
    if ($name -in $unmanaged) {
        Invoke-GuardedDocker -Stage 'retire_unmanaged_native_owner' -Mutating -TimeoutSeconds 35 `
            -Arguments @('rm','-f',$name) | Out-Null
    }
}
$up = @('up','-d','--no-build','--pull','never','--wait','--wait-timeout','60')
# No forced restart when the already attested image and config are unchanged.
Invoke-Compose $up
foreach ($name in @($acquisition, $orchestrator, $semantic)) {
    $data = Container $name
    if (-not $data -or $data.State.Status -cne 'running' -or
        -not (Test-ExactManagedOwner $data $name) -or
        $data.State.Health.Status -cne 'healthy') {
        throw "Native owner failed to start as managed Compose service: $name"
    }
    Assert-Confined $data $name
    Write-Output "SERVICE=HEALTHY NAME=$name ADMISSION=NOT_CHECKED"
}
Assert-Preserved $before
Write-Output "$Action=PASS PROJECT=$project SOURCE_SHA=$Commit SQL_GRANTS=NONE"
} finally {
    try { $lifecycleMutex.ReleaseMutex() } finally { $lifecycleMutex.Dispose() }
}
