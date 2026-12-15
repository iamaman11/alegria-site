#requires -Version 7.0
# Download and load only an attested accepted-main GitHub Actions release.
# Verify and install the immutable signed native catalog beside the images.
# Never run docker build, cargo build, or modify existing application containers here.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$SourceSha,
    [Parameter(Mandatory)][long]$RunId
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'windows_site_architect_image_verify.ps1')
. (Join-Path $PSScriptRoot 'windows_site_architect_process.ps1')
. (Join-Path $PSScriptRoot 'windows_staging_image.ps1')

$repo = 'iamaman11/alegria-site'
$downloadRoot = 'B:\Alegria\runtime\site-architect-releases'
if ($SourceSha -cnotmatch '^[a-f0-9]{40}$' -or $RunId -le 0) {
    throw 'An exact source SHA and positive Actions run ID are required'
}
foreach ($command in @('gh', 'git')) {
    if (-not (Get-Command $command -ErrorAction SilentlyContinue)) {
        throw "Required native installer CLI is missing: $command"
    }
}
# Windows B exposes both docker.exe and a docker shim through PATH. Selecting
# Get-Command docker returns an Object[] and breaks the bounded process API.
# Pin the same exact native Docker Desktop CLI as CONTROL and both lifecycles.
$docker = 'B:\Alegria\docker\app\resources\bin\docker.exe'
if (-not (Test-Path -LiteralPath $docker -PathType Leaf)) {
    throw 'Required approved Windows B Docker Desktop CLI is missing'
}
$dockerContext = 'desktop-linux'

function Invoke-BoundedImageDocker([string[]]$Arguments, [int]$TimeoutSeconds = 15, [string]$StandardInput) {
    $parameters = @{
        Executable = $docker
        Arguments = @('--context', $script:dockerContext) + $Arguments
        TimeoutSeconds = $TimeoutSeconds
    }
    if ($PSBoundParameters.ContainsKey('StandardInput')) { $parameters.StandardInput = $StandardInput }
    return Invoke-BoundedSiteArchitectProcess @parameters
}
function Assert-ImageDocker([object]$Probe, [string]$Stage) {
    if ($Probe.timed_out) {
        throw "TIMEOUT_UNKNOWN_EFFECT: Docker $Stage did not finish; reconcile image identities before retrying"
    }
    if ($Probe.exit_code -ne 0) { throw "Docker $Stage failed; no automatic retry" }
}
function Assert-ExpectedDockerDesktop {
    foreach ($override in @('DOCKER_HOST', 'DOCKER_CONTEXT', 'DOCKER_CONFIG')) {
        if (-not [string]::IsNullOrWhiteSpace([Environment]::GetEnvironmentVariable($override))) {
            throw "Refuse Docker image import with environment override: $override"
        }
    }
    # Observed physical Windows B invariant: Docker Desktop Hyper-V Linux
    # engine is accessible through this exact local named pipe. Never switch
    # context automatically and never load an attested archive into a remote.
    $current = Invoke-BoundedSiteArchitectProcess -Executable $docker `
        -Arguments @('context', 'show') -TimeoutSeconds 15
    Assert-ImageDocker $current 'active Docker context'
    if ($current.stdout.Trim() -cne $script:dockerContext) {
        throw 'Docker context is not the approved Windows B desktop-linux context'
    }
    $endpoint = Invoke-BoundedSiteArchitectProcess -Executable $docker `
        -Arguments @('context', 'inspect', $script:dockerContext, '--format', '{{.Endpoints.docker.Host}}') `
        -TimeoutSeconds 15
    Assert-ImageDocker $endpoint 'Docker context endpoint'
    if ($endpoint.stdout.Trim() -cne 'npipe:////./pipe/dockerDesktopLinuxEngine') {
        throw 'Docker context does not target the approved local Docker Desktop Linux Engine pipe'
    }
    $engine = Invoke-BoundedImageDocker -Arguments @('info', '--format',
        '{{.Name}}|{{.OSType}}|{{.OperatingSystem}}')
    Assert-ImageDocker $engine 'approved Docker Engine identity'
    if ($engine.stdout.Trim() -cne 'docker-desktop|linux|Docker Desktop') {
        throw 'Docker Engine is not the observed Windows B Docker Desktop Linux engine'
    }
}
function Read-InstalledTags {
    $inventory = Invoke-BoundedImageDocker -Arguments @('image', 'ls',
        '--format', '{{.Repository}}:{{.Tag}}')
    Assert-ImageDocker $inventory 'image tag inventory'
    return @($inventory.stdout -split '\r?\n' | Where-Object { $_ -ne '' })
}

$entrypoints = @{
    pg = 'temporal_pg_effects'
    orchestrator = 'temporal_orchestrator'
    acquisition = 'temporal_acquisition_pure'
    semantic = 'temporal_semantic_pure'
    'request-issuer' = 'one_step_request_issuer'
    'source-issuer' = 'acquisition_source_issuer'
    'seo-steps' = 'temporal_seo_steps_pure'
    'truth' = 'temporal_truth_pure'
    'dataforseo' = 'temporal_dataforseo'
    'web' = 'temporal_web_fetch'
    'knowledge-vector' = 'temporal_knowledge_vector'
    'graph' = 'temporal_graph_owner'
    'editorial-provider' = 'temporal_editorial_provider'
    'google' = 'gsc_sync'
    'access-approver' = 'one_step_access_approver'
}
$healthcheckOwners = @('pg', 'orchestrator', 'acquisition', 'semantic')
$healthcheckCapable = @{}
$installedIds = @{}
$configIds = $null
function Read-InstalledImage([object]$ExpectedImage, [string]$ExpectedSha) {
    # One bounded native inspect per tag: image ID, provenance and entrypoint
    # are checked together. Do not expose labels or image environment in logs.
    if ($ExpectedImage.tag -notin $script:installedTags) { return $false }
    $inspection = Invoke-BoundedImageDocker -Arguments @('image', 'inspect', $ExpectedImage.tag,
        '--format', '{{.Id}}|{{index .Config.Labels "by.alegria.source-head-sha"}}|{{json .Config.Entrypoint}}|{{index .Config.Labels "by.alegria.site-architect-healthcheck-v1"}}')
    Assert-ImageDocker $inspection "inspect $($ExpectedImage.owner)"
    $parts = $inspection.stdout.Trim() -split '\|', 4
    if ($parts.Count -ne 4) { throw "Invalid installed image identity: $($ExpectedImage.owner)" }
    $entrypoint = @(ConvertFrom-Json -InputObject $parts[2])
    $expectedId = $ExpectedImage.image_id
    if ($parts[0] -cne $expectedId) {
        if ($null -eq $script:configIds) {
            $script:configIds = Read-AlegriaImageConfigIds -Archive $receipt.Archive -ManifestIds $receipt.Images.image_id
        }
        $expectedId = $script:configIds[$expectedId]
    }
    if (-not $expectedId -or $parts[0] -cne $expectedId -or $parts[1] -cne $ExpectedSha -or
        $entrypoint.Count -ne 1 -or
        $entrypoint[0] -cne ('/usr/local/bin/' + $script:entrypoints[$ExpectedImage.owner])) {
        throw "Existing immutable tag conflicts with attested release: $($ExpectedImage.owner)"
    }
    $script:installedIds[$ExpectedImage.owner] = $parts[0]
    if ($ExpectedImage.owner -in $script:healthcheckOwners) {
        $script:healthcheckCapable[$ExpectedImage.owner] = $parts[3] -ceq 'true'
    }
    return $true
}
function Get-HealthcheckCapability {
    if (@($script:healthcheckOwners | Where-Object { $script:healthcheckCapable[$_] -ne $true }).Count) {
        return 'LEGACY_NO_GO'
    }
    return 'HEALTHCHECK_V1'
}

# Install scripts themselves must come from this exact accepted source, not
# from an arbitrary local checkout or an edited Windows copy.
$repoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../..')).Path
$checkoutSha = (& git -C $repoRoot rev-parse HEAD | Out-String).Trim()
if ($LASTEXITCODE -ne 0 -or $checkoutSha -cnotmatch '^[a-f0-9]{40}$') {
    throw 'Cannot identify Windows installer source checkout'
}
$installerFiles = @('infra/local/windows_site_architect_images.ps1',
    'infra/local/windows_site_architect_image_verify.ps1',
    'infra/local/windows_site_architect_process.ps1',
    'infra/local/windows_staging_image.ps1')
$modified = & git -C $repoRoot status --porcelain -- @installerFiles
if ($LASTEXITCODE -ne 0 -or ($modified | Out-String).Trim().Length -ne 0) {
    throw 'Windows installer source files are modified or untracked'
}
$remoteMain = (& gh api 'repos/iamaman11/alegria-site/commits/main' --jq .sha | Out-String).Trim()
if ($LASTEXITCODE -ne 0 -or $checkoutSha -cne $remoteMain) {
    throw 'Windows installer must be the exact canonical GitHub main checkout'
}
& git -C $repoRoot merge-base --is-ancestor $SourceSha $checkoutSha
if ($LASTEXITCODE -ne 0) {
    throw 'GitHub image source SHA must be an accepted ancestor of canonical main'
}

$rawRun = & gh run view $RunId -R $repo --json 'databaseId,headSha,headBranch,event,conclusion,workflowName,jobs'
if ($LASTEXITCODE -ne 0) { throw 'Cannot verify canonical GitHub Actions run' }
$run = ($rawRun | Out-String) | ConvertFrom-Json
$packageJob = @($run.jobs | Where-Object {
    $_.name -ceq 'package' -and $_.conclusion -ceq 'success' -and
    @($_.steps | Where-Object {
        $_.name -ceq 'Upload attested siteArchitect runtime images' -and $_.conclusion -ceq 'success'
    }).Count -eq 1 -and
    @($_.steps | Where-Object {
        $_.name -ceq 'Upload signed current release catalog and native audit' -and $_.conclusion -ceq 'success'
    }).Count -eq 1
})
if ($run.databaseId -ne $RunId -or $run.headSha -cne $SourceSha -or $run.headBranch -cne 'main' -or
    $run.workflowName -cne 'ci' -or
    $run.event -cnotin @('push', 'workflow_dispatch') -or $run.conclusion -cne 'success' -or
    $packageJob.Count -ne 1) {
    throw 'siteArchitect image release is not a successful accepted-main packaging run'
}

if (-not (Test-Path -LiteralPath 'B:\Alegria\runtime' -PathType Container)) {
    throw 'Required Alegria B: runtime directory is unavailable'
}
Assert-ExpectedDockerDesktop
$importMutex = $null
$importLockHeld = $false
try {
    # One native cross-session writer for the Windows B image store. The
    # Global mutex creates no lock files or temporary Docker containers.
    $importMutex = [System.Threading.Mutex]::new($false, 'Global\AlegriaSiteArchitectImageImport')
    try {
        $importLockHeld = $importMutex.WaitOne(0)
    } catch [System.Threading.AbandonedMutexException] {
        # .NET grants ownership to the observer, but the previous docker load
        # could have had unknown daemon-side effects. Do not replay it.
        $importLockHeld = $true
        throw 'UNKNOWN_NO_RETRY: previous GitHub image import abandoned the Windows B mutex; reconcile installed IDs first'
    }
    if (-not $importLockHeld) {
        throw 'LIFECYCLE_BUSY: another Windows B image import owns the global mutex'
    }

if (-not (Test-Path -LiteralPath $downloadRoot -PathType Container)) {
    $null = New-Item -ItemType Directory -Path $downloadRoot -ErrorAction Stop
}
# Fixed-key cache is scoped to the fully qualified accepted GitHub release.
# A retry must not silently create yet another multi-gigabyte tar.gz. Existing
# cache bytes are untrusted until re-hashed and re-attested on EVERY invocation; incomplete or
# modified cache is NO_GO until an operator inspects it (never auto-delete).
$destination = Join-Path $downloadRoot ($SourceSha + '-' + $RunId)
$cached = Test-Path -LiteralPath $destination -PathType Container
if (-not $cached) {
    if (Test-Path -LiteralPath $destination) {
        throw 'GitHub release cache path exists but is not a directory'
    }
    $null = New-Item -ItemType Directory -Path $destination -ErrorAction Stop
    $artifactName = 'site-architect-images-' + $SourceSha
    & gh run download $RunId -R $repo -n $artifactName -D $destination
    if ($LASTEXITCODE -ne 0) {
        throw 'Cannot download exact GitHub siteArchitect image artifact; inspect incomplete release cache before retry'
    }
}

$receipt = Read-SiteArchitect-Verified-ImageArchive -ArtifactDirectory $destination -ExpectedSha $SourceSha
$attestation = & gh attestation verify $receipt.Archive -R $repo `
    --signer-workflow "$repo/.github/workflows/ci.yml" `
    --source-digest $SourceSha --source-ref 'refs/heads/main' `
    --deny-self-hosted-runners --format json
if ($LASTEXITCODE -ne 0) { throw 'GitHub image archive provenance attestation failed' }
if (-not @((($attestation | Out-String) | ConvertFrom-Json)).Count) {
    throw 'GitHub image archive has no verified workflow attestation'
}
$manifestPath = Join-Path $destination 'manifest.json'
$manifestAttestation = & gh attestation verify $manifestPath -R $repo `
    --signer-workflow "$repo/.github/workflows/ci.yml" `
    --source-digest $SourceSha --source-ref 'refs/heads/main' `
    --deny-self-hosted-runners --format json
if ($LASTEXITCODE -ne 0) {
    throw 'SiteArchitect image identity manifest has no signed GitHub workflow provenance; repackage accepted main'
}
if (-not @((($manifestAttestation | Out-String) | ConvertFrom-Json)).Count) {
    throw 'SiteArchitect image identity manifest attestation is empty; refuse image import'
}

# Verify the catalog's own accepted-main attestation before changing Docker
# state, including the cached / already-imported path. Keep the verified bytes
# in memory; do not reconstruct JSON or trust an unsigned audit sidecar.
# Compare with the actual public inventory at the *release* source SHA,
# not a hardcoded count or today's possibly newer checkout. Native assembly
# independently verifies the full set including internal routes.
$matrixPath = 'app/rust/crates/seo_application/src/site_architect/site_architect_action_matrix_v1.json'
$matrixText = & git -C $repoRoot show "${SourceSha}:$matrixPath"
if ($LASTEXITCODE -ne 0) { throw 'Canonical release source matrix unavailable' }
$releaseMatrix = ($matrixText | Out-String) | ConvertFrom-Json -AsHashtable
if ($releaseMatrix.declared_rust_contracts -isnot [System.Collections.IDictionary]) {
    throw 'Canonical release source declarations unavailable'
}
$expectedPublicOperations = @($releaseMatrix.declared_rust_contracts.Keys)
$catalog = Read-SiteArchitect-ReleaseCatalog -ArtifactDirectory $destination -ExpectedSha $SourceSha `
    -ExpectedPublicOperations $expectedPublicOperations
$catalogAttestation = & gh attestation verify $catalog.Path -R $repo `
    --signer-workflow "$repo/.github/workflows/ci.yml" `
    --source-digest $SourceSha --source-ref 'refs/heads/main' `
    --deny-self-hosted-runners --format json
if ($LASTEXITCODE -ne 0 -or -not @((($catalogAttestation | Out-String) | ConvertFrom-Json)).Count) {
    throw 'Complete native owner catalog provenance attestation failed'
}
if ((Get-FileHash -LiteralPath $catalog.Path -Algorithm SHA256).Hash.ToLowerInvariant() -cne $catalog.Sha256) {
    throw 'Release catalog changed during attestation'
}

# Never replace an existing exact-source image tag with a different image ID.
$installedTags = @(Read-InstalledTags)
$alreadyImported = 0
foreach ($image in $receipt.Images) {
    if (Read-InstalledImage -ExpectedImage $image -ExpectedSha $SourceSha) { $alreadyImported++ }
}
if ($alreadyImported -eq $receipt.Images.Count) {
    # Reapplying an exact accepted GitHub release is a strict container-safe
    # no-op after verifying all fourteen local IDs, labels and entrypoints.
    $capability = Get-HealthcheckCapability
    $imageState = 'UNCHANGED'
} else {
    # docker load is deliberately bounded; a timeout means unknown image-store
    # effect, so this installer refuses an automatic replay.
    $load = Invoke-BoundedImageDocker -Arguments @('image', 'load', '--input', $receipt.Archive) -TimeoutSeconds 120
    Assert-ImageDocker $load 'attested image import'

    $installedTags = @(Read-InstalledTags)
    foreach ($image in $receipt.Images) {
        if (-not (Read-InstalledImage -ExpectedImage $image -ExpectedSha $SourceSha)) {
            throw "Imported siteArchitect image failed immutable ID/source verification: $($image.owner)"
        }
    }
    $capability = Get-HealthcheckCapability
    # Archival import of pre-healthcheck images is allowed, but those artifacts
    # MUST be rejected by pilot Plan/Install/Update before new Compose activation.
    $imageState = 'PASS'
}

# Full release catalog is separate from the limited pilot trust root.
# Reuse an already verified native image as an offline, temporary file writer;
# no new runtime, external provider, role grant or workflow is started.
$catalogVolume = 'alegria_site_architect_catalog_release_' + $SourceSha
$pgImage = $installedIds['pg']
$volumes = Invoke-BoundedImageDocker -Arguments @('volume','ls','--format','{{.Name}}')
Assert-ImageDocker $volumes 'catalog volume inventory'
$existingVolume = $catalogVolume -cin ($volumes.stdout -split '\r?\n')
if (-not $existingVolume) {
    $created = Invoke-BoundedImageDocker -Arguments @('volume','create','--driver','local',
        '--label',"by.alegria.source-head-sha=$SourceSha",'--name',$catalogVolume)
    Assert-ImageDocker $created 'create immutable release catalog volume'
    if ($created.stdout.Trim() -cne $catalogVolume) { throw 'Unexpected release catalog volume identity' }
}
$volumeProof = Invoke-BoundedImageDocker -Arguments @('volume','inspect','--format',
    '{{.Driver}}|{{index .Labels "by.alegria.source-head-sha"}}|{{json .Options}}',$catalogVolume)
Assert-ImageDocker $volumeProof 'catalog volume identity'
if ($volumeProof.stdout.Trim() -cnotin @("local|$SourceSha|null","local|$SourceSha|{}")) {
    throw 'Release catalog volume is not the expected local immutable source identity'
}
$helper = @('run','--rm','--pull','never','--network','none','--read-only',
    '--cap-drop','ALL','--security-opt','no-new-privileges','--user','0:0')
if (-not $existingVolume) {
    $written = Invoke-BoundedImageDocker -Arguments ($helper + @('-i',
        '--mount',"type=volume,src=$catalogVolume,dst=/etc/alegria,volume-nocopy",
        '--entrypoint','/bin/sh',$pgImage,'-ec',
        'umask 077; test ! -L /etc/alegria; test ! -e /etc/alegria/trusted-owner-catalog.json; test ! -L /etc/alegria/trusted-owner-catalog.json; cat > /etc/alegria/trusted-owner-catalog.json; chmod 755 /etc/alegria; chmod 444 /etc/alegria/trusted-owner-catalog.json')) `
        -StandardInput $catalog.Text -TimeoutSeconds 40
    Assert-ImageDocker $written 'install signed release catalog'
}
# An incomplete or different existing volume is NO_GO, never overwritten.
$readback = Invoke-BoundedImageDocker -Arguments ($helper + @(
    '--mount',"type=volume,src=$catalogVolume,dst=/etc/alegria,readonly,volume-nocopy",
    '--entrypoint','/bin/sh',$pgImage,'-ec',
    'test ! -L /etc/alegria; test -f /etc/alegria/trusted-owner-catalog.json; test ! -L /etc/alegria/trusted-owner-catalog.json; test "$(stat -c "%a|%u:%g" /etc/alegria)" = "755|0:0"; test "$(stat -c "%a|%u:%g" /etc/alegria/trusted-owner-catalog.json)" = "444|0:0"; sha256sum /etc/alegria/trusted-owner-catalog.json | cut -d " " -f1'))
Assert-ImageDocker $readback 'immutable release catalog readback'
if ($readback.stdout.Trim() -cne $catalog.Sha256) {
    throw 'Installed release catalog differs from the attested bytes; reconcile before retry'
}
$catalogState = if ($existingVolume) { 'UNCHANGED' } else { 'PASS' }
Write-Output "SITE_ARCHITECT_IMAGE_INSTALL=$imageState SOURCE_SHA=$SourceSha RUN_ID=$RunId IMAGES=$($receipt.Images.Count) HEALTHCHECK_CAPABILITY=$capability PILOT_ADMISSION=NOT_CHECKED CACHE_REUSED=$cached PATH=$destination"
Write-Output "SITE_ARCHITECT_CATALOG_INSTALL=$catalogState SOURCE_SHA=$SourceSha ROUTES=$($catalog.RouteCount) SHA256=$($catalog.Sha256) VOLUME=$catalogVolume OWNER_ACTIVATION=NOT_CHECKED"
} finally {
    if ($null -ne $importMutex) {
        if ($importLockHeld) { $importMutex.ReleaseMutex() }
        $importMutex.Dispose()
    }
}
