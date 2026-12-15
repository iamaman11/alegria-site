#requires -Version 7.0
<#
One entry point for the GitHub-built Alegria Docker Desktop stack on B:.

  Status  : inspect the project without mutation
  Doctor : check bounded Docker Engine reachability
  Plan   : read the current Worker identities and bind an update to them
  Install : create a fresh, isolated Compose project with new named volumes
  Update  : promote both certified GitHub Workers on the existing project
  Remove  : remove known project containers, preserving networks and volumes

Only the initial Install may remove other Alegria containers, with the explicit
-ReplaceOldContainers switch and an operator-provided backup directory.
No action compiles an image on Windows or uses `docker compose down -v`.
#>
[CmdletBinding()]
param(
    [ValidateSet('Status', 'Doctor', 'Plan', 'Install', 'Update', 'Remove')][string]$Action = 'Status',
    [ValidatePattern('^[a-f0-9]{40}$')][string]$Commit,
    [ValidatePattern('^[a-z][a-z0-9-]+$')][string]$Project = 'alegria-site-clean',
    [string]$HomeOnB = 'B:\Alegria',
    [string]$EnvFile = 'B:\Alegria\secrets\staging.env',
    [ValidatePattern('^[a-f0-9]{64}$')][string]$PlanId,
    [switch]$ConfirmReconciled,
    [switch]$ReplaceOldContainers,
    [string]$BackupDirectory
)

$ErrorActionPreference = 'Stop'
$docker = Join-Path $HomeOnB 'docker\app\resources\bin\docker.exe'
$repo = 'iamaman11/alegria-site'
$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../..')).Path
$compose = Join-Path $root 'docker-compose.yml'
. (Join-Path $PSScriptRoot 'windows_site_architect_process.ps1')
$targetPipe = 'npipe:////./pipe/dockerDesktopLinuxEngine'
$journalPath = Join-Path $HomeOnB "runtime/stack-control-$Project.json"
$services = @('postgres', 'postgres-temporal', 'pgbouncer', 'neo4j', 'qdrant',
    'temporal-schema', 'temporal-server', 'temporal-namespace', 'outbox-worker', 'temporal-worker')
$running = @('alegria_postgres', 'alegria_postgres_temporal', 'alegria_pgbouncer',
    'alegria_neo4j', 'alegria_qdrant', 'alegria_temporal', 'alegria_outbox_worker',
    'alegria_temporal_worker')
$volumes = @('postgres18_data', 'postgres_temporal18_data', 'neo4j_data',
    'qdrant20_data', 'static_site_releases')

function Invoke-StackNative {
    param(
        [string]$Executable, [string[]]$Arguments, [string]$Stage,
        [int]$TimeoutSeconds = 15, [int[]]$AllowedExitCodes = @(0)
    )
    $result = Invoke-BoundedSiteArchitectProcess -Executable $Executable `
        -Arguments $Arguments -TimeoutSeconds $TimeoutSeconds
    $elapsed = "elapsed_ms=$($result.elapsed_ms)"
    if ($result.error_kind) { throw "${Stage}: $($result.error_kind) ($elapsed)" }
    if ($null -eq $result.exit_code -or $result.exit_code -notin $AllowedExitCodes) {
        throw "${Stage}: exit $($result.exit_code) ($elapsed)"
    }
    return $result
}
function Invoke-StackDocker([string[]]$Arguments, [int]$TimeoutSeconds = 15, [string]$Stage) {
    if (-not $Stage) { $Stage = "Docker $($Arguments[0])" }
    $result = Invoke-StackNative -Executable $docker -Stage $Stage `
        -Arguments (@('--context', 'desktop-linux') + $Arguments) -TimeoutSeconds $TimeoutSeconds
    return $result.stdout.Trim()
}
function Get-StackWorkerState([string]$Service) {
    $name = 'alegria_' + $Service.Replace('-', '_')
    # Engine omits State.Health entirely when there is no healthcheck.
    $format = '{{.Id}}|{{.Image}}|{{index .Config.Labels "com.docker.compose.project"}}|{{index .Config.Labels "com.docker.compose.service"}}|{{.State.Status}}|{{with (index .State "Health")}}{{.Status}}{{else}}not_configured{{end}}'
    $id,$image,$owner,$actualService,$state,$health = (Invoke-StackDocker @('inspect','--format',$format,$name)) -split '\|'
    if ($owner -cne $Project -or $actualService -cne $Service -or $id -cnotmatch '^[a-f0-9]{64}$') {
        throw "WORKER_OWNERSHIP_MISMATCH: $Service"
    }
    $source = Invoke-StackDocker @('image','inspect','--format','{{index .Config.Labels "by.alegria.source-head-sha"}}',$image)
    if ($source -cnotmatch '^[a-f0-9]{40}$') { throw "WORKER_SOURCE_UNKNOWN: $Service" }
    return [ordered]@{ service=$Service; id=$id; image=$image; source=$source; state=$state; health=$health }
}
function Wait-StackWorkerReady([string]$Service, [string]$Release, [int]$TimeoutSeconds = 30) {
    $watch = [System.Diagnostics.Stopwatch]::StartNew()
    do {
        $observed = Get-StackWorkerState $Service
        if ($observed.source -cne $Release -or $observed.state -cne 'running') { break }
        if ($observed.health -ceq 'healthy' -or
            ($Service -ceq 'temporal-worker' -and $observed.health -ceq 'not_configured')) {
            return $observed
        }
        if ($observed.health -cne 'starting' -or $watch.Elapsed.TotalSeconds -ge $TimeoutSeconds) { break }
        Start-Sleep -Seconds 1
    } while ($watch.Elapsed.TotalSeconds -lt $TimeoutSeconds)
    throw "RECOVERY_REQUIRED: $Service readback source=$($observed.source) state=$($observed.state) health=$($observed.health) elapsed_ms=$($watch.ElapsedMilliseconds)"
}
function Get-StackUpdatePlan {
    $effective = Invoke-StackDocker (@($script:promotionComposeArgs) + @('config','--format','json'))
    $configurationSha=[Convert]::ToHexString([Security.Cryptography.SHA256]::HashData(
        [Text.Encoding]::UTF8.GetBytes(($effective -replace "`r`n", "`n"))))
    $basis = [ordered]@{
        schema_revision=1; endpoint=$targetPipe; project=$Project; source_sha=$installerSha
        release_sha=$Commit; compose_sha=(Get-FileHash -LiteralPath $promotionCompose).Hash
        env_sha=(Get-FileHash -LiteralPath $EnvFile).Hash
        configuration_sha=$configurationSha
        workers=@(Get-StackWorkerState 'outbox-worker'; Get-StackWorkerState 'temporal-worker')
    }
    $bytes=[Text.Encoding]::UTF8.GetBytes(($basis | ConvertTo-Json -Depth 6 -Compress))
    $token=[Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes)).ToLowerInvariant()
    return [ordered]@{ schema_revision=1; plan_id=$token; project=$Project; release_sha=$Commit
        compose_sha=$basis.compose_sha; workers=$basis.workers; effective_sha=$basis.configuration_sha }
}
function Save-StackJournal($Record) {
    $tmp=$journalPath + '.' + [guid]::NewGuid().ToString('n')
    [IO.File]::WriteAllText($tmp, ($Record | ConvertTo-Json -Depth 7 -Compress))
    [IO.File]::Move($tmp, $journalPath, $true)
}
function Invoke-Compose([string[]]$Arguments) {
    # Compose prints routine progress and warnings to stderr. Its exit code and
    # independent Docker readback—not text on stderr—decide the result.
    Invoke-StackDocker (@($script:composeArgs) + $Arguments) 180 | Out-Null
}
function Project-Containers {
    return (Invoke-StackDocker @('ps','-a','--filter',"label=com.docker.compose.project=$Project",'--format','{{.Names}}')) -split '\r?\n' | Where-Object { $_ }
}
function All-Volumes {
    return (Invoke-StackDocker @('volume','ls','--format','{{.Name}}')) -split '\r?\n' | Where-Object { $_ }
}
function Assert-Previous-Volumes([string[]]$Before) {
    $after = @(All-Volumes)
    foreach ($volume in $Before) {
        if ($volume -notin $after) { throw "Existing Docker volume was lost: $volume" }
    }
}
function Ensure-Pinned-Base-Images {
    # Only these versioned vendor images may be pulled; Workers come strictly
    # from GitHub attestations and never from a mutable registry fallback.
    $images = @('postgres:18.7-alpine', 'edoburu/pgbouncer:v1.26.1-p0',
        'neo4j:2026.10.2', 'qdrant/qdrant:v1.20.3',
        'temporalio/admin-tools:1.32.2', 'temporalio/server:1.32.2')
    foreach ($image in $images) {
        $present = Invoke-StackNative -Executable $docker -Stage "inspect pinned vendor image $image" `
            -Arguments @('--context','desktop-linux','image','inspect',$image,'--format','{{.Id}}') `
            -AllowedExitCodes @(0,1)
        if ($present.exit_code -eq 1) {
            Invoke-StackDocker @('image','pull',$image) 300 "pull pinned vendor image $image" | Out-Null
        }
        Invoke-StackDocker @('image','inspect',$image,'--format','{{.Id}}') 15 "verify pinned vendor image $image" | Out-Null
    }
    Write-Output "BASE_IMAGES=READY COUNT=$($images.Count)"
}
function Verify-Running-Stack {
    foreach ($name in $running) {
        $format='{{.State.Status}}|{{with (index .State "Health")}}{{.Status}}{{else}}not_configured{{end}}|{{index .Config.Labels "com.docker.compose.project"}}'
        $state,$health,$owner = (Invoke-StackDocker @('inspect',$name,'--format',$format)) -split '\|',3
        if ($state -cne 'running' -or $owner -cne $Project) {
            throw "$name is not a running container of $Project"
        }
        if ($health -cnotin @('healthy','not_configured')) {
            throw "$name health=$health"
        }
        Write-Output "SERVICE=PASS NAME=$name"
    }
    foreach ($name in @('alegria_temporal_schema', 'alegria_temporal_namespace')) {
        $format='{{.State.Status}}|{{.State.ExitCode}}|{{index .Config.Labels "com.docker.compose.project"}}'
        $state,$exitCode,$owner = (Invoke-StackDocker @('inspect',$name,'--format',$format)) -split '\|',3
        if ($state -cne 'exited' -or $exitCode -cne '0' -or $owner -cne $Project) {
            throw "$name did not finish successfully"
        }
    }
}

function Apply-Fresh-Business-Migrations {
    # The initdb schema contains an inclusive set of historical migrations.
    # Replaying those SQL files would duplicate tenant constraints. This is
    # the same baseline selection as automation/bootstrap_local_runtime_baseline.py.
    $schemaPath = Join-Path $root 'app\db\schema.sql'
    $matches = [regex]::Matches([IO.File]::ReadAllText($schemaPath),
        '(?m)^-- ALEGRIA_SCHEMA_BASELINE_MIGRATION: ([0-9]{8}_[0-9]{4}_[a-z0-9_]+\.sql)$')
    if ($matches.Count -ne 1) { throw 'No unique fresh schema migration baseline marker' }
    $baseline = $matches[0].Groups[1].Value
    $all = @(Get-ChildItem (Join-Path $root 'app\db\migrations') -Filter '*.sql' -File |
        Sort-Object Name)
    if ($baseline -notin @($all | ForEach-Object Name)) { throw 'Schema baseline migration is missing' }
    $delta = @($all | Where-Object { $_.Name -cgt $baseline })
    if (-not $delta.Count) { Write-Output 'POST_BASELINE_MIGRATIONS=NONE'; return }

    $folder = '/tmp/alegria-migrations-' + [guid]::NewGuid().ToString('n')
    Invoke-StackDocker @('exec','alegria_postgres','mkdir','-p',$folder) 15 'create temporary migration folder' | Out-Null
    Invoke-StackDocker @('cp',(Join-Path $root 'app\db\migrations'),("alegria_postgres:$folder/migrations")) `
        60 'copy canonical SQL migrations' | Out-Null
    $paths = @($delta | ForEach-Object { $folder + '/migrations/' + $_.Name })
    $shell = 'set -eu; for f in ' + ($paths -join ' ') +
        '; do echo "MIGRATION=${f##*/}"; psql -X -q -v ON_ERROR_STOP=1 ' +
        '-U postgres -d alegria -f "$f" >/dev/null 2>' + $folder +
        '/last-error.log; done; echo POST_BASELINE_MIGRATIONS=PASS'
    # Preserve the staging folder on failure, especially if server-side SQL may still be running.
    Invoke-StackDocker @('exec','alegria_postgres','sh','-ec',$shell) 300 "apply migrations ($folder)"
    Invoke-StackDocker @('exec','alegria_postgres','rm','-r',$folder) 15 'remove exact temporary migration files' | Out-Null
    Write-Output "POST_BASELINE_COUNT=$($delta.Count)"
}

if (($PlanId -or $ConfirmReconciled) -and $Action -ne 'Update') { throw 'Apply flags require Update' }
try {
    if (-not (Test-Path -LiteralPath $docker -PathType Leaf)) { throw 'B: Docker CLI missing' }
    $endpoint=Invoke-StackDocker @('context','inspect','desktop-linux','--format','{{(index .Endpoints "docker").Host}}')
    if ($endpoint -cne $targetPipe) { throw 'Unexpected Docker Desktop Linux endpoint' }
    $env:DOCKER_CONTEXT='desktop-linux'
    $engine=Invoke-StackDocker @('info','--format','{{.OSType}}|{{.ServerVersion}}')
    if ($engine -cnotmatch '^linux\|') { throw 'Unexpected Docker server OS' }
} catch {
    if ($Action -ne 'Doctor') { throw }
    [ordered]@{ schema_revision=1; status='no_go'; project=$Project; reason=$_.Exception.Message
        container_start='not_checked' } | ConvertTo-Json -Compress
    exit 2
}
if ($Action -eq 'Doctor') {
    [ordered]@{ schema_revision=1; status='engine_responding'; endpoint=$endpoint; engine=$engine; project=$Project
        container_start='not_checked'; container_count=@(Project-Containers).Count
        journal_present=(Test-Path -LiteralPath $journalPath) } | ConvertTo-Json -Compress
    exit 0
}
$script:composeArgs = @('compose', '--env-file', $EnvFile, '-p', $Project,
    '--project-directory', $root, '-f', $compose)

if ($Action -eq 'Status') {
    Write-Output "PROJECT=$Project"
    Invoke-StackDocker @('ps','-a','--filter',"label=com.docker.compose.project=$Project",
        '--format','{{.Names}} | {{.Status}} | {{.Image}}')
    Write-Output "PROJECT_VOLUMES=$(@((All-Volumes) | Where-Object { $_ -like ($Project + '_*') }).Count)"
    exit 0
}
if ($Action -eq 'Remove') {
    if ($ReplaceOldContainers -or $BackupDirectory) {
        throw 'Remove is project-scoped; it does not accept old-container flags'
    }
    $before = @(All-Volumes)
    Invoke-Compose (@('stop') + $services)
    Invoke-Compose (@('rm','--force') + $services)
    if (@(Project-Containers).Count) { throw 'Project containers remain after Remove' }
    Assert-Previous-Volumes $before
    Write-Output "REMOVE=PASS PROJECT=$Project VOLUMES_PRESERVED=$($before.Count)"
    exit 0
}
if (-not $Commit) { throw "$Action requires -Commit <full GitHub SHA>" }
if (-not (Test-Path -LiteralPath $EnvFile -PathType Leaf)) { throw 'Private EnvFile missing' }
$EnvFile = (Resolve-Path -LiteralPath $EnvFile).Path
$gh = (Get-Command gh -CommandType Application -ErrorAction Stop).Source | Select-Object -First 1
$git = (Get-Command git -CommandType Application -ErrorAction Stop).Source | Select-Object -First 1
$installerSha = (Invoke-StackNative $git @('-C',$root,'rev-parse','HEAD') 'source checkout SHA').stdout.Trim()
$installerFiles = @('infra/local/windows_stack.ps1','infra/local/windows_staging.ps1',
    'infra/local/windows_staging_image.ps1','infra/local/windows_staging_reconcile.ps1',
    'infra/local/windows_site_architect_process.ps1','docker-compose.yml')
$modified = (Invoke-StackNative $git (@('-C',$root,'status','--porcelain','--') + $installerFiles) 'installer source status').stdout
if ($modified.Trim()) { throw 'Installer sources have local modifications' }
$remoteSha = (Invoke-StackNative $gh @('api',"repos/$repo/commits/main",'--jq','.sha') 'canonical main SHA' 30).stdout.Trim()
if ($remoteSha -cne $installerSha) { throw 'Installer must run from current canonical main' }
# Operator-only merges must not require a fresh Rust image build. A previously
# packaged Worker release is valid while it remains in main's ancestry. The
# release artifact is still verified against its own exact source SHA.
$ancestor = Invoke-StackNative $git @('-C',$root,'merge-base','--is-ancestor',$Commit,$installerSha) 'check Worker release ancestry' -AllowedExitCodes @(0,1)
if ($ancestor.exit_code -eq 1) { throw 'Worker release SHA is not an ancestor of canonical main' }

# File variables take precedence only when no same-named process environment
# variable is set. Remove inherited shadows; keep the exact deployment ID.
$env:WORKER_BUILD_ID = $Commit
foreach ($line in [System.IO.File]::ReadLines($EnvFile)) {
    if ($line -match '^\s*(?:export\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*=') {
        if ($Matches[1] -ne 'WORKER_BUILD_ID') {
            Remove-Item -LiteralPath ('Env:' + $Matches[1]) -ErrorAction SilentlyContinue
        }
    }
}
Invoke-Compose @('config', '--quiet')
$configurationText = Invoke-StackDocker (@($script:composeArgs) + @('config','--format','json'))
$configuration = $configurationText | ConvertFrom-Json
foreach ($service in $services) {
    if (-not $configuration.services.PSObject.Properties[$service]) { throw "Missing service: $service" }
    foreach ($port in @($configuration.services.$service.ports)) {
        if ($port -and $port.host_ip -ne '127.0.0.1') { throw "Unsafe host port: $service" }
    }
}

if ($Action -in @('Plan','Update')) {
    $promotionRoot=Join-Path $HomeOnB "runtime/alegria-site-$Commit"
    $promotionCompose=Join-Path $promotionRoot 'docker-compose.yml'
    if (-not (Test-Path -LiteralPath $promotionCompose -PathType Leaf)) {
        throw 'Prepare the exact GitHub release checkout in B:\Alegria\runtime before planning'
    }
    $expectedBlob=(Invoke-StackNative $git @('-C',$root,'rev-parse',"${Commit}:docker-compose.yml") 'resolve committed release Compose').stdout.Trim()
    $actualBlob=(Invoke-StackNative $git @('-C',$root,'hash-object','--path=docker-compose.yml',$promotionCompose) 'verify prepared release Compose').stdout.Trim()
    if ($actualBlob -cne $expectedBlob) { throw 'Release Compose file differs from GitHub commit' }
    $script:promotionComposeArgs=@('compose','--env-file',$EnvFile,'-p',$Project,
        '--project-directory',$promotionRoot,'-f',$promotionCompose)
}

if ($Action -eq 'Plan') {
    if ($ReplaceOldContainers -or $BackupDirectory -or $PlanId) { throw 'Plan accepts no apply flags' }
    $plan=Get-StackUpdatePlan
    $plan.Remove('effective_sha')
    $plan['previous_operation']=if (Test-Path -LiteralPath $journalPath) { Get-Content -LiteralPath $journalPath -Raw | ConvertFrom-Json } else { $null }
    $plan | ConvertTo-Json -Depth 8 -Compress
    exit 0
}
if ($Action -eq 'Update') {
    if ($ReplaceOldContainers -or $BackupDirectory) { throw 'Update never performs a clean install' }
    if (-not @(Project-Containers).Count) { throw 'No installed stack: use Install first' }
    $actualProject = Invoke-StackDocker @('inspect','alegria_postgres','--format',
        '{{index .Config.Labels "com.docker.compose.project"}}')
    if ($actualProject -cne $Project) { throw 'Target project mismatch' }
    if (-not $PlanId) { throw 'Update requires -PlanId from Plan' }
    $mutex=[Threading.Mutex]::new($false, "Global\AlegriaStackUpdate-$Project")
    $held=$false
    try {
        try { $held=$mutex.WaitOne(0) } catch [Threading.AbandonedMutexException] {
            $held=$true
            throw 'RECOVERY_REQUIRED: abandoned stack update lock; inspect Plan before retry'
        }
        if (-not $held) { throw 'UPDATE_IN_PROGRESS' }
        if (Test-Path -LiteralPath $journalPath) {
            $previous=Get-Content -LiteralPath $journalPath -Raw | ConvertFrom-Json
            if ($previous.status -ne 'verified' -and -not $ConfirmReconciled) {
                throw 'RECOVERY_REQUIRED: previous operation has an unresolved outcome; inspect Plan'
            }
        }
        $plan=Get-StackUpdatePlan
        if ($PlanId -cne $plan.plan_id) { throw 'STALE_PLAN: observed state or configuration changed' }
        $journal=[ordered]@{ schema_revision=1; plan_id=$PlanId; release_sha=$Commit; status='in_progress'
            confirmed_reconciliation=[bool]$ConfirmReconciled; completed=@(); stage='preflight' }
        Save-StackJournal $journal
        try {
            foreach ($service in @('outbox-worker','temporal-worker')) {
                $planned=@($plan.workers | Where-Object service -CEQ $service)[0]
                $current=Get-StackWorkerState $service
                if ($current.id -cne $planned.id -or $current.image -cne $planned.image) { throw 'STALE_PLAN: worker changed before apply' }
                $journal.stage=$service
                Save-StackJournal $journal
                $promotion=Invoke-BoundedSiteArchitectProcess -Executable (Get-Command pwsh).Source -TimeoutSeconds 600 `
                    -Arguments @('-NoProfile','-NonInteractive','-File',(Join-Path $PSScriptRoot 'windows_staging.ps1'),
                        '-Action','Deploy','-Commit',$Commit,'-Service',$service,'-HomeOnB',$HomeOnB,'-EnvFile',$EnvFile,
                        '-ExpectedComposeSha',$plan.compose_sha,'-ExpectedEffectiveSha',$plan.effective_sha,
                        '-ExpectedContainerId',$planned.id)
                if ($promotion.timed_out -or $promotion.exit_code -ne 0) { throw "RECOVERY_REQUIRED: promotion outcome unverified for $service" }
                $observed=Wait-StackWorkerReady $service $Commit
                $journal.completed+=@($observed)
                Save-StackJournal $journal
            }
            Verify-Running-Stack
            $metrics=Invoke-WebRequest 'http://127.0.0.1:9464/metrics' -TimeoutSec 8
            if ($metrics.StatusCode -ne 200) { throw 'RECOVERY_REQUIRED: Temporal metrics endpoint unavailable' }
            $journal.status='verified'
            Save-StackJournal $journal
        } catch {
            $journal.status='recovery_required'
            Save-StackJournal $journal
            throw
        }
    } finally {
        if ($held) { $mutex.ReleaseMutex() }
        $mutex.Dispose()
    }
    Write-Output "UPDATE=PASS SOURCE_SHA=$Commit PROJECT=$Project"
    exit 0
}

# Clean Install. Load both signed image archives BEFORE removing any container.
if ($Action -ne 'Install') { throw 'Unknown operation' }
$existing = @(Project-Containers)
if ($existing.Count) { throw 'Project already installed: use Update or Status' }
foreach ($volume in $volumes) {
    if ((($Project + '_' + $volume)) -in @(All-Volumes)) {
        throw "Project volume already exists: $volume; choose a new project name for a fresh install"
    }
}
function Get-StackContainerInventory {
    (Invoke-StackDocker @('ps','-a','--no-trunc','--format','{{.ID}}|{{.Names}}')) -split '\r?\n' |
        Where-Object { $_ }
}
$oldContainers = @(Get-StackContainerInventory)
$otherNames = @($oldContainers | ForEach-Object { ($_ -split '\|', 2)[1] })
if ($otherNames.Count -and -not $ReplaceOldContainers) {
    throw 'Other containers exist; explicit -ReplaceOldContainers and backups are required'
}
if ($ReplaceOldContainers) {
    if (-not $BackupDirectory -or -not (Test-Path -LiteralPath $BackupDirectory -PathType Container)) {
        throw 'Existing-container replacement requires a verified backup directory'
    }
    $dumps = @(Get-ChildItem (Join-Path $BackupDirectory 'pg_dumps') -File -Filter '*.dump')
    if ($dumps.Count -ne 3) { throw 'Expected all three PostgreSQL backup dumps' }
    if (@($otherNames | Where-Object { $_ -cnotmatch '^alegria_' }).Count) {
        throw 'Unrelated Docker container exists: refuse engine-wide cleanup'
    }
}

. (Join-Path $PSScriptRoot 'windows_staging_image.ps1')
$runsRaw = (Invoke-StackNative $gh @('run','list','-R',$repo,'--commit',$Commit,
    '--json','databaseId,workflowName,conclusion,status,headSha','--limit','100') 'list accepted release runs' 45).stdout
$accepted = @(($runsRaw | ConvertFrom-Json) | Where-Object {
    $_.workflowName -eq 'ci' -and $_.status -eq 'completed' -and
    $_.conclusion -eq 'success' -and $_.headSha -ceq $Commit
} | Sort-Object databaseId -Descending)
$releaseRun = $null
foreach ($run in $accepted) {
    $raw = (Invoke-StackNative $gh @('run','view',([string]$run.databaseId),'-R',$repo,
        '--json','jobs,headBranch') 'inspect release packaging jobs' 30).stdout
    $details = $raw | ConvertFrom-Json
    if ($details.headBranch -ne 'main') { continue }
    if (@($details.jobs | Where-Object { $_.name -eq 'package' -and $_.conclusion -eq 'success' }).Count -eq 1 -and
        @($details.jobs | Where-Object { $_.name -eq 'package-outbox' -and $_.conclusion -eq 'success' }).Count -eq 1) {
        $releaseRun = [string]$run.databaseId
        break
    }
}
if (-not $releaseRun) { throw 'No successful main CI run containing both certified Worker images' }
$downloadRoot = Join-Path $HomeOnB 'downloads'
New-Item -ItemType Directory -Path $downloadRoot -Force | Out-Null
foreach ($service in @('outbox-worker', 'temporal-worker')) {
    $folder = Join-Path $downloadRoot ($service + '-install-' + [guid]::NewGuid().ToString('n'))
    New-Item -ItemType Directory -Path $folder -Force | Out-Null
    try {
        Invoke-StackNative $gh @('run','download',$releaseRun,'-R',$repo,
            '-n',($service + '-image-' + $Commit),'-D',$folder) "download certified $service image" 300 | Out-Null
        $image = Read-Staging-Verified-Worker-Image -ArtifactDirectory $folder `
            -ExpectedSha $Commit -Service $service
        $attestation = (Invoke-StackNative $gh @('attestation','verify',$image.Archive,'-R',$repo,
            '--signer-workflow',"$repo/.github/workflows/ci.yml",'--deny-self-hosted-runners',
            '--format','json') "verify GitHub $service attestation" 90).stdout
        if (-not @($attestation | ConvertFrom-Json).Count) {
            throw "$service has no valid GitHub attestation"
        }
        Invoke-StackDocker @('image','load','--input',$image.Archive) 300 "load $service image" | Out-Null
        $nativeTag = if ($service -eq 'outbox-worker') { 'alegria-outbox:ci' } else { 'alegria-seo-temporal:ci' }
        $loadedId = Invoke-StackDocker @('image','inspect',$nativeTag,'--format','{{.Id}}')
        $label = Invoke-StackDocker @('image','inspect',$nativeTag,'--format','{{index .Config.Labels "by.alegria.source-head-sha"}}')
        if ($loadedId -cne $image.ImageId) {
            $ids = Read-AlegriaImageConfigIds -Archive $image.Archive -ManifestIds $image.ImageId
            if ($loadedId -and $loadedId -ceq $ids[$image.ImageId]) { $image.ImageId = $loadedId }
        }
        if ($loadedId -cne $image.ImageId -or $label -cne $Commit) {
            throw "$service image ID or canonical source label mismatch"
        }
        Invoke-StackDocker @('image','tag',$image.ImageId,($Project + '-' + $service + ':latest')) | Out-Null
    } finally {
        Remove-Item -LiteralPath $folder -Recurse -Force
    }
}

Ensure-Pinned-Base-Images

$before = @(All-Volumes)
if ($oldContainers.Count) {
    $observedContainers = @(Get-StackContainerInventory)
    if (-not $observedContainers.Count -or @(Compare-Object $oldContainers $observedContainers).Count) {
        throw 'Concurrent container change: refuse cleanup'
    }
    $ids = @($oldContainers | ForEach-Object { ($_ -split '\|', 2)[0] })
    if (@($ids | Where-Object { $_ -cnotmatch '^[a-f0-9]{64}$' }).Count) { throw 'Invalid old container identity' }
    Invoke-StackDocker (@('rm','-f') + $ids) 180 'remove previous Alegria containers' | Out-Null
    if (@(Get-StackContainerInventory).Count) { throw 'Container cleanup incomplete' }
    Assert-Previous-Volumes $before
    Write-Output "OLD_CONTAINERS_REMOVED=$($ids.Count) VOLUMES_PRESERVED=$($before.Count)"
}

Invoke-Compose (@('up', '--no-build', '--pull', 'never', '-d') +
    @('postgres', 'postgres-temporal', 'neo4j', 'qdrant'))
Invoke-Compose (@('up', '--no-build', '--pull', 'never', '-d') +
    @('pgbouncer', 'temporal-schema', 'temporal-server', 'temporal-namespace'))
Apply-Fresh-Business-Migrations
Invoke-Compose (@('up', '--no-build', '--pull', 'never', '-d') +
    @('outbox-worker', 'temporal-worker'))

# Wait a bounded interval for real Docker health/readback after Compose exits.
$verified = $false
for ($attempt = 1; $attempt -le 24; $attempt++) {
    try {
        Verify-Running-Stack
        $verified = $true
        break
    } catch {
        if ($attempt -eq 24) { throw }
        Start-Sleep -Seconds 5
    }
}
if (-not $verified) { throw 'Runtime health was not verified' }
Assert-Previous-Volumes $before
Write-Output "INSTALL=PASS PROJECT=$Project SOURCE_SHA=$Commit WORKERS=GITHUB_ONLY OLD_VOLUMES_PRESERVED=$($before.Count)"
