#requires -Version 7.0
# Strict PR-only native MCP *image import*. This NEVER creates/replaces a
# container, starts a Workflow, changes a Worker or touches stable tags.
[CmdletBinding()]
param(
    [ValidateSet('Plan', 'Import')][string]$Action = 'Plan',
    [Parameter(Mandatory)][string]$SourceSha,
    [Parameter(Mandatory)][long]$RunId
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'windows_site_architect_canary_image_verify.ps1')
. (Join-Path $PSScriptRoot 'windows_site_architect_process.ps1')

$repo = 'iamaman11/alegria-site'
$branch = 'feat/cloudflare-full-mcp-async'
$ref = 'refs/heads/' + $branch
$downloadRoot = 'B:\Alegria\runtime\site-architect-native-canary-releases'
$docker = 'B:\Alegria\docker\app\resources\bin\docker.exe'
$dockerContext = 'desktop-linux'

if ($SourceSha -cnotmatch '^[a-f0-9]{40}$' -or $RunId -le 0) {
    throw 'Canary installer requires an exact source SHA and a positive workflow run ID'
}
foreach ($command in @('git', 'gh')) {
    if (-not (Get-Command $command -ErrorAction SilentlyContinue)) {
        throw "Missing required native canary provenance tool: $command"
    }
}
if (-not (Test-Path -LiteralPath $docker -PathType Leaf)) {
    throw 'Approved Windows B Docker Desktop CLI is unavailable'
}

function Invoke-CanaryDocker([string[]]$Arguments, [int]$TimeoutSeconds = 15) {
    return Invoke-BoundedSiteArchitectProcess -Executable $script:docker `
        -Arguments (@('--context', $script:dockerContext) + $Arguments) -TimeoutSeconds $TimeoutSeconds
}
function Assert-CanaryDocker([object]$Result, [string]$Phase) {
    if ($Result.timed_out) {
        throw "UNKNOWN_NO_RETRY: Docker $Phase timed out; inspect image inventory before any further action"
    }
    if ($Result.exit_code -ne 0) { throw "Docker $Phase failed; no automatic retry" }
}
function Assert-CanaryLocalEngine {
    foreach ($override in @('DOCKER_HOST', 'DOCKER_CONTEXT', 'DOCKER_CONFIG')) {
        if (-not [string]::IsNullOrWhiteSpace([Environment]::GetEnvironmentVariable($override))) {
            throw "Refuse canary import with Docker override: $override"
        }
    }
    $current = Invoke-BoundedSiteArchitectProcess -Executable $script:docker `
        -Arguments @('context', 'show') -TimeoutSeconds 15
    Assert-CanaryDocker $current 'context identity'
    if ($current.stdout.Trim() -cne $script:dockerContext) {
        throw 'Canary import requires local desktop-linux Docker context'
    }
    $endpoint = Invoke-BoundedSiteArchitectProcess -Executable $script:docker `
        -Arguments @('context', 'inspect', $script:dockerContext, '--format', '{{.Endpoints.docker.Host}}') `
        -TimeoutSeconds 15
    Assert-CanaryDocker $endpoint 'engine endpoint'
    if ($endpoint.stdout.Trim() -cne 'npipe:////./pipe/dockerDesktopLinuxEngine') {
        throw 'Canary Docker endpoint is not approved Windows B local Linux Engine'
    }
    $engine = Invoke-CanaryDocker -Arguments @('info', '--format', '{{.Name}}|{{.OSType}}|{{.OperatingSystem}}')
    Assert-CanaryDocker $engine 'engine identity'
    if ($engine.stdout.Trim() -cne 'docker-desktop|linux|Docker Desktop') {
        throw 'Canary Docker Engine is not the approved Docker Desktop Linux Engine'
    }
}
function Assert-CanaryInstalledImage([object]$Image) {
    $tags = Invoke-CanaryDocker -Arguments @('image', 'ls', '--format', '{{.Repository}}:{{.Tag}}')
    Assert-CanaryDocker $tags 'image tag inventory'
    if ($Image.tag -notin @($tags.stdout -split '\r?\n' | Where-Object { $_ -ne '' })) {
        return $false
    }
    $readback = Invoke-CanaryDocker -Arguments @('image', 'inspect', $Image.tag,
        '--format', '{{.Id}}|{{index .Config.Labels "by.alegria.source-head-sha"}}|{{index .Config.Labels "by.alegria.site-architect-native-canary"}}|{{json .Config.Entrypoint}}')
    Assert-CanaryDocker $readback 'image attestation readback'
    $parts = $readback.stdout.Trim() -split '\|', 4
    if ($parts.Count -ne 4 -or $parts[0] -cne $Image.image_id -or
        $parts[1] -cne $script:SourceSha -or $parts[2] -cne 'true' -or
        $parts[3] -cne '["/usr/local/bin/temporal_orchestrator"]') {
        throw 'Existing native canary tag conflicts with immutable attested image identity'
    }
    return $true
}

# The script itself is *not* an unreviewed host-side build tool. It must come
# from the very PR head selected for canary, with no changed source files.
$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../..')).Path
$checkout = (& git -C $root rev-parse HEAD | Out-String).Trim()
$tree = (& git -C $root rev-parse 'HEAD^{tree}' | Out-String).Trim()
if ($LASTEXITCODE -ne 0 -or $checkout -cne $SourceSha -or $tree -cnotmatch '^[a-f0-9]{40}$') {
    throw 'Canary installer checkout is not the exact selected PR source'
}
$files = @(
    '.github/workflows/ci.yml',
    'infra/site_architect/Dockerfile.images',
    'infra/local/windows_site_architect_canary_images.ps1',
    'infra/local/windows_site_architect_canary_image_verify.ps1',
    'infra/local/windows_site_architect_process.ps1'
)
$dirty = & git -C $root status --porcelain -- @files
if ($LASTEXITCODE -ne 0 -or ($dirty | Out-String).Trim().Length -ne 0) {
    throw 'Canary source or installer files are dirty or untracked'
}
$pr = (& gh api "repos/$repo/pulls/152" | Out-String) | ConvertFrom-Json
if ($LASTEXITCODE -ne 0 -or $pr.state -cne 'open' -or $pr.head.sha -cne $SourceSha -or
    $pr.head.ref -cne $branch -or $pr.base.ref -cne 'main' -or
    $pr.head.repo.full_name -cne $repo) {
    throw 'Canary source is not the exact current canonical PR #152 head'
}
$rawRun = & gh run view $RunId -R $repo --json 'databaseId,headSha,headBranch,event,conclusion,workflowName,jobs'
if ($LASTEXITCODE -ne 0) { throw 'Cannot verify native canary packaging workflow run' }
$run = ($rawRun | Out-String) | ConvertFrom-Json
$jobs = @($run.jobs | Where-Object {
    $_.name -eq 'package-site-architect-canary' -and $_.conclusion -eq 'success'
})
if ($run.databaseId -ne $RunId -or $run.headSha -cne $SourceSha -or
    $run.headBranch -cne $branch -or $run.event -cne 'workflow_dispatch' -or
    $run.conclusion -cne 'success' -or $run.workflowName -cne 'ci' -or $jobs.Count -ne 1) {
    throw 'Native canary was not built by the exact completed PR-bound packaging operation'
}

if (-not (Test-Path -LiteralPath 'B:\Alegria\runtime' -PathType Container)) {
    throw 'Approved B: runtime root does not exist'
}
Assert-CanaryLocalEngine
$mutex = $null
$held = $false
try {
    # Share the exact image-store writer mutex with the stable main importer.
    $mutex = [System.Threading.Mutex]::new($false, 'Global\AlegriaSiteArchitectImageImport')
    try { $held = $mutex.WaitOne(0) }
    catch [System.Threading.AbandonedMutexException] {
        $held = $true
        throw 'UNKNOWN_NO_RETRY: previous image importer abandoned mutex; reconcile Docker image identities'
    }
    if (-not $held) { throw 'LIFECYCLE_BUSY: another image importer is active' }

    $destination = Join-Path $downloadRoot ($SourceSha + '-' + $RunId)
    $cacheState = Get-SiteArchitect-CanaryArtifactCacheState -DownloadRoot $downloadRoot `
        -ArtifactDirectory $destination
    if ($Action -eq 'Plan' -and $cacheState -cne 'CACHED') {
        # A Plan without the bytes cannot establish their provenance. Only an
        # explicitly requested Import may create directories or download them.
        Write-Output "SITE_ARCHITECT_NATIVE_CANARY_PLAN=NEEDS_ARTIFACT READINESS=NO_GO REASON=$cacheState SOURCE_SHA=$SourceSha SOURCE_TREE=$tree RUN_ID=$RunId PILOT_E2E=NOT_CHECKED"
        return
    }
    if ($Action -eq 'Import' -and $cacheState -cne 'CACHED') {
        if ($cacheState -ceq 'MISSING_ROOT') {
            $null = New-Item -Path $downloadRoot -ItemType Directory -ErrorAction Stop
        }
        $null = New-Item -Path $destination -ItemType Directory -ErrorAction Stop
        & gh run download $RunId -R $repo -n ('site-architect-native-canary-' + $SourceSha) -D $destination
        if ($LASTEXITCODE -ne 0) {
            throw 'Canary download failed; inspect incomplete fixed-key cache before retry'
        }
    }
    $receipt = Read-SiteArchitect-Verified-CanaryImageArchive -ArtifactDirectory $destination `
        -ExpectedSha $SourceSha -ExpectedTreeSha $tree

    # Archive and identity sidecar must both have GitHub attestation from this
    # exact workflow, commit and PR branch. A local SHA file is not authority.
    $artifact = & gh attestation verify $receipt.Archive -R $repo `
        --signer-workflow "$repo/.github/workflows/ci.yml" `
        --source-digest $SourceSha --source-ref $ref `
        --deny-self-hosted-runners --format json
    if ($LASTEXITCODE -ne 0 -or -not @((($artifact | Out-String) | ConvertFrom-Json)).Count) {
        throw 'Canary archive GitHub exact-source attestation is missing or invalid'
    }
    $manifestPath = Join-Path $destination 'manifest.json'
    $sidecar = & gh attestation verify $manifestPath -R $repo `
        --signer-workflow "$repo/.github/workflows/ci.yml" `
        --source-digest $SourceSha --source-ref $ref `
        --deny-self-hosted-runners --format json
    if ($LASTEXITCODE -ne 0 -or -not @((($sidecar | Out-String) | ConvertFrom-Json)).Count) {
        throw 'Canary identity manifest GitHub exact-source attestation is missing or invalid'
    }
    $prRun = (& gh run view $receipt.TestedPrCiRunId -R $repo `
        --json 'headSha,event,conclusion,workflowName,jobs' | Out-String) | ConvertFrom-Json
    if ($LASTEXITCODE -ne 0 -or $prRun.headSha -cne $SourceSha -or
        $prRun.event -cne 'pull_request' -or $prRun.conclusion -cne 'success' -or
        $prRun.workflowName -cne 'ci' -or
        @($prRun.jobs | Where-Object { $_.name -eq 'CI' -and $_.conclusion -eq 'success' }).Count -ne 1) {
        throw 'Canary manifest does not reference a successful exact-source PR CI gate'
    }

    $alreadyInstalled = Assert-CanaryInstalledImage -Image $receipt.Image
    if ($Action -eq 'Plan') {
        $readiness = if ($alreadyInstalled) { 'ALREADY_IMPORTED' } else { 'READY_TO_IMPORT' }
        Write-Output "SITE_ARCHITECT_NATIVE_CANARY_PLAN=$readiness SOURCE_SHA=$SourceSha SOURCE_TREE=$tree RUN_ID=$RunId PILOT_E2E=NOT_CHECKED"
    } elseif ($alreadyInstalled) {
        Write-Output "SITE_ARCHITECT_NATIVE_CANARY_IMAGE=UNCHANGED SOURCE_SHA=$SourceSha SOURCE_TREE=$tree RUN_ID=$RunId PILOT_E2E=NOT_CHECKED"
    } else {
        $load = Invoke-CanaryDocker -Arguments @('image', 'load', '--input', $receipt.Archive) -TimeoutSeconds 120
        Assert-CanaryDocker $load 'single-image canary import'
        if (-not (Assert-CanaryInstalledImage -Image $receipt.Image)) {
            throw 'Canary import returned without an exact matching image ID'
        }
        Write-Output "SITE_ARCHITECT_NATIVE_CANARY_IMAGE=IMPORTED SOURCE_SHA=$SourceSha SOURCE_TREE=$tree RUN_ID=$RunId PILOT_E2E=NOT_CHECKED"
    }
} finally {
    if ($null -ne $mutex) {
        if ($held) { $mutex.ReleaseMutex() }
        $mutex.Dispose()
    }
}
