#requires -Version 7.0
<#
Windows staging for the existing Alegria Docker Desktop Hyper-V stack on B:.
Status: pwsh -File infra/local/windows_staging.ps1
Deploy or revert: pwsh -File infra/local/windows_staging.ps1 -Action Deploy -Commit <full SHA>
No parallel project, WSL, docker down, volume deletion, or automatic CMS approval.
#>
[CmdletBinding()]
param(
    [ValidateSet('Status', 'Deploy')][string]$Action = 'Status',
    [ValidatePattern('^[a-f0-9]{40}$')][string]$Commit,
    [ValidateSet('temporal-worker', 'outbox-worker')][string]$Service = 'temporal-worker',
    [string]$HomeOnB = 'B:\Alegria',
    [string]$EnvFile,
    [ValidatePattern('^[a-fA-F0-9]{64}$')][string]$ExpectedComposeSha,
    [ValidatePattern('^[a-fA-F0-9]{64}$')][string]$ExpectedEffectiveSha,
    [ValidatePattern('^[a-f0-9]{64}$')][string]$ExpectedContainerId
)
$ErrorActionPreference = 'Stop'
$docker = Join-Path $HomeOnB 'docker\app\resources\bin\docker.exe'
$runtime = Join-Path $HomeOnB 'runtime'
$downloads = Join-Path $HomeOnB 'downloads'
$repo = 'iamaman11/alegria-site'
. (Join-Path $PSScriptRoot 'windows_staging_reconcile.ps1')
. (Join-Path $PSScriptRoot 'windows_site_architect_process.ps1')
. (Join-Path $PSScriptRoot 'windows_staging_image.ps1')

function Invoke-StagingDocker {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string[]]$Arguments,
        [Parameter(Mandatory)][string]$Stage,
        [ValidateRange(1,900)][int]$TimeoutSeconds = 15,
        [int[]]$AllowedExitCodes = @(0)
    )
    # Explicit Docker Desktop Linux context; never depend on the active shell context.
    $result = Invoke-BoundedSiteArchitectProcess -Executable $script:docker `
        -Arguments (@('--context','desktop-linux') + $Arguments) -TimeoutSeconds $TimeoutSeconds
    $elapsed = "elapsed_ms=$($result.elapsed_ms)"
    if ($result.timed_out -or $result.error_kind -in @('timeout','process_failed_unknown_effect')) {
        throw "TIMEOUT_UNKNOWN_EFFECT: $Stage ($elapsed); reconcile Docker state before retry"
    }
    if ($result.error_kind -or $result.exit_code -notin $AllowedExitCodes) {
        throw "DOCKER_NO_GO: $Stage ($elapsed); exit=$($result.exit_code) reason=$($result.error_kind)"
    }
    return $result.stdout.Trim()
}
function Assert-Exit([string]$Stage) {
    if ($LASTEXITCODE -ne 0) { throw "$Stage failed: exit $LASTEXITCODE" }
}
function Container-Label([string]$Name, [string]$Label) {
    $raw = Invoke-StagingDocker -Arguments @('inspect',$Name,'--format','{{json .Config.Labels}}') `
        -Stage "inspect $Name labels"
    $labels = $raw | ConvertFrom-Json
    return [string]$labels.PSObject.Properties[$Label].Value
}
function Container-State([string]$Name) {
    return Invoke-StagingDocker -Arguments @('inspect',$Name,'--format','{{.State.Status}}') `
        -Stage "inspect $Name state"
}
if (-not (Test-Path -LiteralPath $docker)) { throw "Docker CLI absent at $docker" }
if ($env:DOCKER_HOST -or ($env:DOCKER_CONTEXT -and $env:DOCKER_CONTEXT -cne 'desktop-linux')) {
    throw 'Unexpected Docker endpoint override; use the verified desktop-linux context'
}
$project = Container-Label 'alegria_postgres' 'com.docker.compose.project'
if (-not $project) { throw 'No existing Alegria Compose project: refuse a second database' }
if ((Container-State 'alegria_postgres') -ne 'running') { throw 'Business PostgreSQL is not running' }
if ($Action -eq 'Status') {
    Write-Output "PROJECT=$project"
    foreach ($name in @('alegria_postgres','alegria_postgres_temporal','alegria_pgbouncer',
        'alegria_temporal','alegria_neo4j','alegria_qdrant',
        'alegria_outbox_worker','alegria_temporal_worker')) {
        if ((Container-Label $name 'com.docker.compose.project') -ne $project) {
            throw "Different Compose project detected for $name"
        }
        $state = Container-State $name
        $workdir = Container-Label $name 'com.docker.compose.project.working_dir'
        $source = Split-Path $workdir -Leaf
        Write-Output "$name=$state SOURCE=$source"
    }
    exit 0
}
if (-not $Commit) { throw 'Deploy needs -Commit <40-character GitHub SHA>' }
if (-not (Get-Command gh -ErrorAction SilentlyContinue)) { throw 'GitHub CLI is required for exact-SHA CI gate' }
$remote = (& gh api "repos/$repo/commits/$Commit" --jq .sha | Out-String).Trim()
Assert-Exit 'GitHub commit lookup'
if ($remote -ne $Commit) { throw 'GitHub commit SHA does not match' }
$runJson = & gh run list -R $repo --commit $Commit --json databaseId,workflowName,conclusion,status,headSha --limit 100
Assert-Exit 'GitHub Actions lookup'
$runs = $runJson | ConvertFrom-Json
$acceptedRuns = @($runs | Where-Object {
    $_.workflowName -eq 'ci' -and $_.headSha -eq $Commit -and
    $_.status -eq 'completed' -and $_.conclusion -eq 'success'
} | Sort-Object databaseId -Descending)
if ($acceptedRuns.Count -lt 1) {
    throw "CI NO-GO: ci not SUCCESS at $Commit"
}
$verifiedRunId = [string]$acceptedRuns[0].databaseId
# A single CI workflow verifies source and packages both owners independently.
$packageJob = if ($Service -eq 'temporal-worker') { 'package' } else { 'package-outbox' }
$imageRunId = $null
foreach ($run in $acceptedRuns) {
    $jobsJson = & gh run view ([string]$run.databaseId) -R $repo --json jobs
    Assert-Exit 'GitHub CI package job lookup'
    $jobs = @((($jobsJson | ConvertFrom-Json).jobs) | Where-Object {
        $_.name -eq $packageJob -and $_.conclusion -eq 'success'
    })
    if ($jobs.Count -eq 1) {
        $imageRunId = [string]$run.databaseId
        break
    }
}
if (-not $imageRunId) {
    throw "Worker image NO-GO: no successful $packageJob job in ci for $Commit; dispatch ci / worker-image on main"
}
Write-Output "CI=PASS COMMIT=$Commit"
$target = if ($Service -eq 'temporal-worker') {'alegria_temporal_worker'} else {'alegria_outbox_worker'}
if ((Container-State $target) -ne 'running') { throw "$target not running" }
if ((Container-Label $target 'com.docker.compose.project') -ne $project) { throw 'Worker project mismatch' }
if ($Service -eq 'temporal-worker') {
    # Staging deliberately uses --no-deps for exact-SHA image promotion, so
    # Compose cannot enforce the ordinary service_healthy startup dependency.
    # Require a real Outbox PostgreSQL-poll heartbeat before replacing Temporal.
    $outboxHealth = Invoke-StagingDocker -Arguments @('inspect','alegria_outbox_worker','--format',
        '{{if .State.Health}}{{.State.Health.Status}}{{else}}unconfigured{{end}}') `
        -Stage 'Outbox delivery owner health inspection'
    if ($outboxHealth -ne 'healthy') {
        throw "Outbox delivery owner is $outboxHealth; deploy healthy outbox-worker before temporal-worker"
    }
}
$oldRoot = Container-Label $target 'com.docker.compose.project.working_dir'
$oldSha = (Split-Path $oldRoot -Leaf) -replace '^alegria-site-', ''
if ($oldSha -notmatch '^[a-f0-9]{40}$' -or -not (Test-Path (Join-Path $oldRoot 'docker-compose.yml'))) {
    throw 'Previous canonical checkout absent: cannot guarantee rollback'
}
# A repeated Deploy of the same SHA may carry new provider credentials.
# Compute and compare the effective environment before treating it as a no-op.
$env:WORKER_BUILD_ID = $Commit
if ($EnvFile) {
    $EnvFile = (Resolve-Path -LiteralPath $EnvFile).Path
    if ($EnvFile.StartsWith($runtime, [System.StringComparison]::OrdinalIgnoreCase)) {
        throw 'Provider secrets must live outside immutable Git checkouts'
    }
    # Docker Compose gives the inherited shell priority over --env-file.
    # Remove the PowerShell env item entirely: setting it to empty would still
    # shadow the explicit protected env file. Compose parses the actual values.
    foreach ($line in [System.IO.File]::ReadLines($EnvFile)) {
        if ($line -match '^\s*(?:export\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*=') {
            $key = $Matches[1]
            if ($key -ne 'WORKER_BUILD_ID') {
                Remove-Item -LiteralPath ('Env:' + $key) -ErrorAction SilentlyContinue
            }
        }
    }
} else {
    $existing = (Invoke-StagingDocker -Arguments @('inspect',$target,'--format','{{json .Config.Env}}') `
        -Stage 'existing secret-presence check') | ConvertFrom-Json
    foreach ($key in @('DATAFORSEO_PASSWORD','VOYAGE_API_KEY','OPENAI_API_KEY','ANTHROPIC_API_KEY',
        'GEMINI_API_KEY','GOOGLE_API_KEY','CLOUDFLARE_API_TOKEN')) {
        if (@($existing | Where-Object { $_ -match ('^' + $key + '=.+' ) }).Count) {
            throw 'Provider credentials already in use: specify a private -EnvFile'
        }
    }
}
New-Item -ItemType Directory -Path $runtime,$downloads -Force | Out-Null
$root = Join-Path $runtime "alegria-site-$Commit"
$compose = Join-Path $root 'docker-compose.yml'
if (-not (Test-Path -LiteralPath $compose)) {
    $archive = Join-Path $downloads "alegria-site-$Commit.zip"
    if (-not (Test-Path -LiteralPath $archive)) {
        & "$env:SystemRoot\System32\curl.exe" --fail --location --silent --show-error --connect-timeout 10 --max-time 120 --output $archive "https://codeload.github.com/$repo/zip/$Commit"
        Assert-Exit 'download canonical GitHub archive'
    }
    & "$env:SystemRoot\System32\tar.exe" -xf $archive -C $runtime
    Assert-Exit 'unpack canonical GitHub archive'
}
if (-not (Test-Path -LiteralPath $compose)) { throw 'Missing exact-source Compose file' }
if ($ExpectedComposeSha -and (Get-FileHash -LiteralPath $compose).Hash -cne $ExpectedComposeSha) {
    throw 'STALE_PLAN: release Compose changed before promotion'
}
function Compose-Args([string]$Checkout) {
    $list = @('compose')
    if ($EnvFile) { $list += @('--env-file',$EnvFile) }
    return $list + @('-p',$project,'--project-directory',$Checkout,'-f',(Join-Path $Checkout 'docker-compose.yml'))
}
$newArgs = Compose-Args $root
$previousArgs = Compose-Args $oldRoot
Invoke-StagingDocker -Arguments (@($newArgs) + @('config','--quiet')) `
    -Stage 'Compose config' -TimeoutSeconds 30 | Out-Null
$effectiveText = Invoke-StagingDocker -Arguments (@($newArgs) + @('config','--format','json')) `
    -Stage 'effective Compose config' -TimeoutSeconds 30
if ($ExpectedEffectiveSha) {
    $effectiveSha=[Convert]::ToHexString([Security.Cryptography.SHA256]::HashData(
        [Text.Encoding]::UTF8.GetBytes(($effectiveText -replace "`r`n", "`n"))))
    if ($effectiveSha -cne $ExpectedEffectiveSha) { throw 'STALE_PLAN: effective configuration changed before promotion' }
}
$config = $effectiveText | ConvertFrom-Json
foreach ($port in @($config.services.$Service.ports)) {
    if ($port -and $port.host_ip -ne '127.0.0.1') { throw "Unsafe host port on $Service" }
}
if ($Service -eq 'temporal-worker') {
    $nativeMount = @($config.services.$Service.volumes | Where-Object {
        $_.type -eq 'volume' -and $_.target -eq '/app/app/rust/dist'
    })
    if ($nativeMount.Count -ne 1) { throw 'Native persistent release volume is required' }
}
$oldImage = Invoke-StagingDocker -Arguments @('inspect',$target,'--format','{{.Image}}') `
    -Stage 'inspect previous image'
$oldEnv = (Invoke-StagingDocker -Arguments @('inspect',$target,'--format','{{json .Config.Env}}') `
    -Stage 'inspect previous build identity') | ConvertFrom-Json
$oldBuildId = [string]($oldEnv | Where-Object { $_ -match '^WORKER_BUILD_ID=' } |
    Select-Object -First 1)
$oldBuildId = $oldBuildId -replace '^WORKER_BUILD_ID=', ''
$oldEnvironment = ConvertTo-Staging-EnvironmentMap -Environment $oldEnv
$expectedEnvironment = $config.services.$Service.environment
if ($oldSha -eq $Commit) {
    if (Test-Staging-EnvironmentMatches -Expected $expectedEnvironment -Actual $oldEnv) {
        Write-Output "NOOP: $Service already at $Commit with matching environment"
        exit 0
    }
}
$rollbackTag = $project + '-' + $Service + ':rollback-' + $oldSha.Substring(0,12)
# Preserve the previous immutable image before selecting the candidate :latest.
# A missing rollback image is a NO-GO: Windows must never compile a replacement.
# Restore the original GitHub-built image before retrying.
$oldImageProof = Invoke-StagingDocker -Arguments @('image','inspect',$oldImage,'--format','{{.Id}}') `
    -Stage 'verify previous immutable image' -AllowedExitCodes @(0,1)
if ($oldImageProof -cne $oldImage) {
    throw "ROLLBACK_IMAGE_MISSING: $oldImage for $Service. Restore the signed GitHub image; local Windows builds are prohibited."
}
Invoke-StagingDocker -Arguments @('image','tag',$oldImage,$rollbackTag) `
    -Stage 'preserve previous image' -TimeoutSeconds 30 | Out-Null
# The rollback tag is now immutable across the candidate :latest selection.
$rollbackImage = Invoke-StagingDocker -Arguments @('image','inspect',$rollbackTag,'--format','{{.Id}}') `
    -Stage 'rollback guard: verified image absent'
if (-not $rollbackImage) { throw 'Rollback guard returned empty immutable image ID' }
Write-Output "ROLLBACK_IMAGE=$rollbackTag PREVIOUS_SHA=$oldSha"
$latestTag = $project + '-' + $Service + ':latest'
# Neither Worker may compile on Windows: both require independently signed
# source-specific GitHub Actions images from the accepted main workflow.
    $artifactName = $Service + '-image-' + $Commit
    $artifactDir = Join-Path $downloads ($artifactName + '-' + [guid]::NewGuid().ToString('n'))
    New-Item -ItemType Directory -Path $artifactDir -Force | Out-Null
    try {
        & gh run download $imageRunId -R $repo -n $artifactName -D $artifactDir
        Assert-Exit 'download source-verified Worker release image'
        $artifact = Read-Staging-Verified-Worker-Image -ArtifactDirectory $artifactDir -ExpectedSha $Commit -Service $Service
        # A checksum shipped beside the archive only detects corruption. This
        # Sigstore check additionally ties those bytes to GitHub's own signed
        # build provenance for the precise canonical workflow identity.
        $attestJson = & gh attestation verify $artifact.Archive -R $repo `
            --signer-workflow "$repo/.github/workflows/ci.yml" --deny-self-hosted-runners --format json
        Assert-Exit 'verify signed GitHub Worker provenance'
        if (@(($attestJson | Out-String | ConvertFrom-Json)).Count -lt 1) {
            throw 'GitHub Worker archive has no valid signed provenance'
        }
        Invoke-StagingDocker -Arguments @('image','load','--input',$artifact.Archive) `
            -Stage 'load verified CI Worker image' -TimeoutSeconds 300 | Out-Null
        $imageTag = if ($Service -eq 'temporal-worker') { 'alegria-seo-temporal:ci' } else { 'alegria-outbox:ci' }
        $loadedId = Invoke-StagingDocker -Arguments @('image','inspect',$imageTag,'--format','{{.Id}}') `
            -Stage 'inspect loaded CI Worker image'
        if ($loadedId -cne $artifact.ImageId) {
            $ids = Read-AlegriaImageConfigIds -Archive $artifact.Archive -ManifestIds $artifact.ImageId
            if ($loadedId -and $loadedId -ceq $ids[$artifact.ImageId]) { $artifact.ImageId = $loadedId }
        }
        if ($loadedId -cne $artifact.ImageId) {
            throw 'CI Worker image ID differs after Docker load'
        }
        $labelsJson = Invoke-StagingDocker -Arguments @('image','inspect',$imageTag,'--format','{{json .Config.Labels}}') `
            -Stage 'inspect loaded CI Worker labels'
        $labels = $labelsJson | ConvertFrom-Json
        foreach ($name in @('org.opencontainers.image.revision','by.alegria.source-head-sha')) {
            if ([string]$labels.PSObject.Properties[$name].Value -cne $Commit) {
                throw "CI Worker image $name does not match exact source SHA"
            }
        }
        # Compose --no-build uses the canonical project-scoped image alias.
        # Previous image has already been secured under its rollback tag.
        Invoke-StagingDocker -Arguments @('image','tag',$artifact.ImageId,$latestTag) `
            -Stage 'tag exact CI Worker image for existing Compose project' -TimeoutSeconds 30 | Out-Null
        Write-Output "WORKER_IMAGE=RELEASE_ARTIFACT SERVICE=$Service SOURCE_SHA=$Commit RUN_ID=$imageRunId IMAGE=$artifact.ImageId"
    } finally {
        # Only the unique, newly-created download staging directory is removed.
        Remove-Item -LiteralPath $artifactDir -Force -Recurse
    }
$newImage = Invoke-StagingDocker -Arguments @('image','inspect',$latestTag,'--format','{{.Id}}') `
    -Stage 'inspect selected candidate image'
# An operator-only commit can legitimately rebuild to the SAME immutable image.
# Checkout + WORKER_BUILD_ID must still match the requested commit at readback.
if (-not $newImage) {
    throw 'Candidate image has no verifiable image ID'
}

# Reconcile terminal executions through the already-running canonical Rust
# worker, without creating/attaching a second Compose container on Windows.
# The accepted installed worker owns the same stable Temporal readback CLI.
Invoke-StagingDocker -Arguments @('exec','alegria_temporal_worker','/usr/local/bin/temporal_starter',
    '--temporal-url','http://alegria_temporal:7233','run-reconcile') `
    -Stage 'Temporal terminal-run reconciliation' -TimeoutSeconds 90 | Out-Null
# Only genuinely active or unrecognised runs may block replacement.
$activeCount = Invoke-StagingDocker -Arguments @('exec','alegria_postgres','psql','-U','postgres','-d','alegria',
    '-t','-A','-c',"SELECT count(*) FROM pipeline.execution_runs WHERE status NOT IN ('done','failed');") `
    -Stage 'active business-run safety check' -TimeoutSeconds 30
if ($activeCount -ne '0') { throw "Active business runs ($activeCount): require explicit drain plan" }

function Test-Docker-Engine-Ready {
    try {
        $version = Invoke-BoundedSiteArchitectProcess -Executable $docker -TimeoutSeconds 6 `
            -Arguments @('--context','desktop-linux','version','--format','{{.Server.Version}}')
        return ($version.exit_code -eq 0 -and -not [string]::IsNullOrWhiteSpace($version.stdout))
    } catch { return $false }
}
function Read-Worker-Observed {
    try {
        $observed = Invoke-BoundedSiteArchitectProcess -Executable $docker -TimeoutSeconds 6 `
            -Arguments @('--context','desktop-linux','inspect',$target,'--format','{{json .}}')
        if ($observed.exit_code -ne 0 -or -not $observed.stdout) { return $null }
        $info = $observed.stdout | ConvertFrom-Json
        $labels = $info.Config.Labels
        $buildEntry = @($info.Config.Env | Where-Object { $_ -match '^WORKER_BUILD_ID=' } |
            Select-Object -First 1)
        $buildId = if ($buildEntry.Count -gt 0) {
            ([string]$buildEntry[0]).Substring('WORKER_BUILD_ID='.Length)
        } else { '' }
        return @{
            State = [string]$info.State.Status
            Image = [string]$info.Image
            Project = [string]$labels.PSObject.Properties['com.docker.compose.project'].Value
            Checkout = [string]$labels.PSObject.Properties['com.docker.compose.project.working_dir'].Value
            BuildId = $buildId
            Environment = @($info.Config.Env)
        }
    } catch { return $null }
}
function Test-Worker-Metrics {
    if ($Service -ne 'temporal-worker') { return $true }
    try {
        $response = Invoke-WebRequest 'http://127.0.0.1:9464/metrics' -UseBasicParsing -TimeoutSec 8
        return ($response.StatusCode -eq 200)
    } catch { return $false }
}
function Wait-Worker-Reconciliation([int]$StartExit, [int]$Attempts = 90) {
    # Docker Desktop Hyper-V may restart while Compose is waiting. Command exit
    # -1 is not proof of a failed container start or a successful rollback.
    $lastReady = $false
    $budget = [Diagnostics.Stopwatch]::StartNew()
    for ($i = 0; $i -lt $Attempts -and $budget.Elapsed.TotalSeconds -lt 90; $i++) {
        $lastReady = Test-Docker-Engine-Ready
        if ($lastReady) {
            $observed = Read-Worker-Observed
            $metricsOk = $false
            if ($null -ne $observed -and $observed.State -eq 'running' -and
                ($observed.Image -eq $newImage -or $observed.Image -eq $rollbackImage)) {
                $metricsOk = Test-Worker-Metrics
            }
            $newVerified = Test-Staging-Readback -Observed $observed -ExpectedImage $newImage `
                -ExpectedProject $project -ExpectedCheckout $root `
                -ExpectedBuildId $(if ($Service -eq 'temporal-worker') { $Commit } else { '' }) `
                -MetricsRequired ($Service -eq 'temporal-worker') -MetricsOk $metricsOk `
                -ExpectedEnvironment $expectedEnvironment
            $oldVerified = Test-Staging-Readback -Observed $observed -ExpectedImage $rollbackImage `
                -ExpectedProject $project -ExpectedCheckout $oldRoot `
                -ExpectedBuildId ([string]$oldBuildId) `
                -MetricsRequired ($Service -eq 'temporal-worker') -MetricsOk $metricsOk `
                -ExpectedEnvironment $oldEnvironment
            $decision = Resolve-Staging-Decision -EngineReady $true -NewVerified $newVerified `
                -OldVerified $oldVerified -StartExit $StartExit
            if ($decision -ne 'UNVERIFIED') { return $decision }
            # Never clobber an unknown RUNNING image, even if the Docker CLI
            # returned a failure. It could be a concurrent or external deploy.
            if ($null -ne $observed -and $observed.State -eq 'running' -and
                $observed.Image -ne $newImage -and $observed.Image -ne $rollbackImage) {
                throw 'RECOVERY_REQUIRED: unexpected running image; refuse to overwrite'
            }
        }
        if ($i -lt ($Attempts - 1)) { Start-Sleep -Seconds 2 }
    }
    if (-not $lastReady) { return 'ENGINE_UNAVAILABLE' }
    return 'UNVERIFIED'
}

# Native Docker Desktop can hang indefinitely while Compose waits for its
# own "Starting" progress. Let Compose own creation/configuration, and use
# Docker's standard container start for the actual transition to running.
# The same two-step lifecycle is used for both deploy and rollback.
function Invoke-Compose-Recreate-Start([string[]]$ComposeArgs) {
    $create = Invoke-BoundedSiteArchitectProcess -Executable $docker -TimeoutSeconds 60 `
        -Arguments (@('--context','desktop-linux') + $ComposeArgs +
            @('up','--no-start','--no-deps','--no-build','--pull','never',$Service))
    if ($create.timed_out -or $null -eq $create.exit_code) { return -2 }
    $createExit = [int]$create.exit_code
    if ($createExit -ne 0) {
        # Compose may return nonzero after it has already recreated the target.
        # Start only the exact candidate from this checkout and effective config;
        # never start an unowned/stale container as a side effect of recovery.
        $created = $null
        for ($probe = 0; $probe -lt 5; $probe++) {
            $created = Read-Worker-Observed
            if ($null -ne $created) { break }
            if ($probe -lt 4) { Start-Sleep -Seconds 2 }
        }
        $ownedCandidate = Test-Staging-Identity -Observed $created -ExpectedImage $newImage `
            -ExpectedProject $project -ExpectedCheckout $root `
            -ExpectedBuildId $(if ($Service -eq 'temporal-worker') { $Commit } else { '' }) `
            -ExpectedEnvironment $expectedEnvironment
        if (-not $ownedCandidate -or $created.State -notin @('created','exited','running')) {
            Write-Warning "Compose recreate exit $createExit; exact candidate not verified for safe start"
            return $createExit
        }
        Write-Warning "Compose recreate exit $createExit after exact candidate was created"
        if ($created.State -eq 'running') { return $createExit }
    }
    $start = Invoke-BoundedSiteArchitectProcess -Executable $docker -TimeoutSeconds 20 `
        -Arguments @('--context','desktop-linux','start',$target)
    if ($start.timed_out -or $null -eq $start.exit_code) { return -2 }
    if ($createExit -ne 0 -and $start.exit_code -eq 0) { return $createExit }
    return [int]$start.exit_code
}

if ($ExpectedContainerId) {
    $observedId=Invoke-BoundedSiteArchitectProcess -Executable $docker -TimeoutSeconds 10 `
        -Arguments @('--context','desktop-linux','inspect',$target,'--format','{{.Id}}')
    if ($observedId.exit_code -ne 0 -or $observedId.stdout.Trim() -cne $ExpectedContainerId) {
        throw 'STALE_PLAN: worker identity changed before Compose apply'
    }
}
$startExit = Invoke-Compose-Recreate-Start -ComposeArgs $newArgs
if ($startExit -ne 0) {
    Write-Warning "Worker create/start returned exit $startExit; checking Docker engine and exact deployed identity before rollback"
}
$decision = Wait-Worker-Reconciliation -StartExit $startExit
Write-Output "RECONCILIATION=$decision START_EXIT=$startExit"
if ($decision -eq 'DEPLOYED') {
    Write-Output "DEPLOYED=$Service COMMIT=$Commit PROJECT=$project IMAGE=$newImage"
    exit 0
}
if ($decision -eq 'DEPLOYED_AFTER_START_ERROR') {
    # This is NOT a clean Compose success: preserve the anomaly in the audit
    # and confirm exact image/build/source identity + real metrics first.
    Write-Warning "DEPLOYED_RECOVERED: Compose start failed but identical candidate is running and verified"
    Write-Output "DEPLOYED_RECOVERED=$Service COMMIT=$Commit PROJECT=$project IMAGE=$newImage COMPOSE_EXIT=$startExit"
    exit 0
}
if ($startExit -eq -2) {
    throw 'TIMEOUT_UNKNOWN_EFFECT: candidate not verified; inspect actual container before any further change'
}
if ($decision -eq 'ENGINE_UNAVAILABLE') {
    throw "RECOVERY_REQUIRED: Docker engine unreachable; preserved rollback image $rollbackTag. No destructive retry."
}
if ($decision -eq 'OLD_RUNNING') {
    # The old container is already healthy. Restore only its :latest alias,
    # not the container itself; a later --no-build must not pick the candidate.
    Invoke-StagingDocker -Arguments @('image','tag',$rollbackTag,$latestTag) `
        -Stage 'restore previous latest tag (no container recreate)' -TimeoutSeconds 30 | Out-Null
    throw "DEPLOY_REJECTED: previous worker $oldSha is running and verified; candidate not deployed"
}

# Docker is available, but the candidate is not verified. A recoverable
# stopped/created container may be restored only from the immutable old image.
$observed = Read-Worker-Observed
if ($null -ne $observed -and $observed.State -eq 'running') {
    throw 'RECOVERY_REQUIRED: unverified running container; refuse automatic destructive rollback'
}
Write-Warning "Candidate failed verification; restoring immutable old image $oldSha"
Invoke-StagingDocker -Arguments @('image','tag',$rollbackTag,$latestTag) `
    -Stage 'retag preserved image for rollback' -TimeoutSeconds 30 | Out-Null
$rollbackExit = -1
$previousBuildEnvironment = [Environment]::GetEnvironmentVariable('WORKER_BUILD_ID', 'Process')
# Retain previous provider configuration in memory for a true environment rollback.
# Process variables override -EnvFile; values are never written to the checkout.
$rollbackKeys = @(
    [regex]::Matches([System.IO.File]::ReadAllText((Join-Path $oldRoot 'docker-compose.yml')),
        '\$\{([A-Za-z_][A-Za-z0-9_]*)') |
        ForEach-Object { $_.Groups[1].Value } | Sort-Object -Unique
)
$rollbackProcessEnvironment = @{}
try {
    foreach ($key in $rollbackKeys) {
        if ($key -eq 'WORKER_BUILD_ID' -or -not $oldEnvironment.ContainsKey($key)) { continue }
        $rollbackProcessEnvironment[$key] = [Environment]::GetEnvironmentVariable($key, 'Process')
        [Environment]::SetEnvironmentVariable($key, [string]$oldEnvironment[$key], 'Process')
    }
    # Rollback must not use the NEW commit's WORKER_BUILD_ID from -EnvFile.
    # The original image and the worker identity must remain consistent.
    if ($oldBuildId) {
        $env:WORKER_BUILD_ID = $oldBuildId
    } else {
        Remove-Item Env:WORKER_BUILD_ID -ErrorAction SilentlyContinue
    }
    $rollbackConfig = (Invoke-StagingDocker -Arguments (@($previousArgs) + @('config','--format','json')) `
        -Stage 'rollback effective Compose config' -TimeoutSeconds 30) | ConvertFrom-Json
    if ($oldBuildId -and $rollbackConfig.services.$Service.environment.WORKER_BUILD_ID -ne $oldBuildId) {
        throw 'Rollback build identity does not match previous container; refuse recreate'
    }
    if (-not (Test-Staging-EnvironmentMatches -Expected $rollbackConfig.services.$Service.environment -Actual $oldEnv)) {
        throw 'Rollback environment differs from previous worker; refuse recreate'
    }
    $rollbackExit = Invoke-Compose-Recreate-Start -ComposeArgs $previousArgs
} finally {
    foreach ($key in $rollbackProcessEnvironment.Keys) {
        [Environment]::SetEnvironmentVariable($key, $rollbackProcessEnvironment[$key], 'Process')
    }
    if ($null -eq $previousBuildEnvironment) {
        Remove-Item Env:WORKER_BUILD_ID -ErrorAction SilentlyContinue
    } else {
        $env:WORKER_BUILD_ID = $previousBuildEnvironment
    }
}
$rollbackDecision = Wait-Worker-Reconciliation -StartExit $rollbackExit
if ($rollbackDecision -eq 'OLD_RUNNING') {
    throw "DEPLOY_REJECTED_ROLLED_BACK: old worker $oldSha is verified; candidate not deployed"
}
if ($rollbackDecision -eq 'ENGINE_UNAVAILABLE') {
    throw "RECOVERY_REQUIRED: Docker engine unavailable after rollback request; preserved $rollbackTag"
}
throw "RECOVERY_REQUIRED: rollback not verified ($rollbackDecision); preserve $rollbackTag and inspect container before retry"
