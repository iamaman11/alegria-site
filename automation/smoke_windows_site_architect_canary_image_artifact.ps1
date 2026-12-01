#requires -Version 7.0
# Data-only positive/negative fixtures. No GitHub, Docker or Windows B action.
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot '../infra/local/windows_site_architect_canary_image_verify.ps1')

$source = 'a' * 40
$tree = 'b' * 40
$root = Join-Path ([IO.Path]::GetTempPath()) ('site-architect-canary-fixture-' + [guid]::NewGuid().ToString('n'))
$null = New-Item -Path $root -ItemType Directory
try {
    # Negative Plan/cache fixture: resolving an absent exact cache must never
    # create either the cache root or destination. The importer may do so only
    # in the explicitly selected Import branch.
    $cacheRoot = Join-Path $root 'never-created-cache'
    $cacheDestination = Join-Path $cacheRoot ($source + '-1234567')
    $cacheState = Get-SiteArchitect-CanaryArtifactCacheState -DownloadRoot $cacheRoot `
        -ArtifactDirectory $cacheDestination
    if ($cacheState -cne 'MISSING_ROOT' -or
        (Test-Path -LiteralPath $cacheRoot) -or
        (Test-Path -LiteralPath $cacheDestination)) {
        throw 'PLAN_MUTATED_ABSENT_CACHE_ROOT'
    }
    $null = New-Item -Path $cacheRoot -ItemType Directory
    $cacheState = Get-SiteArchitect-CanaryArtifactCacheState -DownloadRoot $cacheRoot `
        -ArtifactDirectory $cacheDestination
    if ($cacheState -cne 'MISSING_ARTIFACT' -or (Test-Path -LiteralPath $cacheDestination)) {
        throw 'PLAN_MUTATED_ABSENT_ARTIFACT'
    }
    $null = New-Item -Path $cacheDestination -ItemType Directory
    if ((Get-SiteArchitect-CanaryArtifactCacheState -DownloadRoot $cacheRoot `
        -ArtifactDirectory $cacheDestination) -cne 'CACHED') {
        throw 'PLAN_REJECTED_PRESENT_CACHE_DIRECTORY'
    }
    $cacheCollision = Join-Path $root 'cache-collision'
    [IO.File]::WriteAllText($cacheCollision, 'not a directory')
    $rejectedCollision = $false
    try {
        $null = Get-SiteArchitect-CanaryArtifactCacheState -DownloadRoot $cacheCollision `
            -ArtifactDirectory (Join-Path $cacheCollision 'archive')
    } catch { $rejectedCollision = $true }
    if (-not $rejectedCollision) { throw 'PLAN_ACCEPTED_CACHE_ROOT_COLLISION' }
    $artifactCollision = Join-Path $cacheRoot 'artifact-collision'
    [IO.File]::WriteAllText($artifactCollision, 'not a directory')
    $rejectedCollision = $false
    try {
        $null = Get-SiteArchitect-CanaryArtifactCacheState -DownloadRoot $cacheRoot `
            -ArtifactDirectory $artifactCollision
    } catch { $rejectedCollision = $true }
    if (-not $rejectedCollision) { throw 'PLAN_ACCEPTED_ARTIFACT_COLLISION' }

    $archive = Join-Path $root 'site-architect-native-canary.tar.gz'
    [IO.File]::WriteAllBytes($archive, [byte[]](3, 5, 7, 11))
    $sha = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash.ToLowerInvariant()
    [IO.File]::WriteAllText((Join-Path $root 'site-architect-native-canary.tar.gz.sha256'),
        "$sha  site-architect-native-canary.tar.gz`n")
    $manifest = [ordered]@{
        schema_revision = 1
        channel = 'pr_native_canary'
        source_sha = $source
        source_tree_sha = $tree
        source_ref = 'refs/heads/feat/cloudflare-full-mcp-async'
        pr_number = 152
        tested_pr_ci_run_id = 1234567
        archive_sha256 = $sha
        image = [ordered]@{
            owner = 'orchestrator'
            tag = "alegria-site-architect-native-canary:$source"
            image_id = 'sha256:' + ('c' * 64)
        }
    }
    $manifestPath = Join-Path $root 'manifest.json'
    function Write-Fixture {
        [IO.File]::WriteAllText($manifestPath, ($manifest | ConvertTo-Json -Depth 8))
    }
    function Assert-Rejected([scriptblock]$Mutation, [string]$Label) {
        & $Mutation
        Write-Fixture
        try {
            $null = Read-SiteArchitect-Verified-CanaryImageArchive -ArtifactDirectory $root `
                -ExpectedSha $source -ExpectedTreeSha $tree
            throw "BAD_FIXTURE_ACCEPTED:$Label"
        } catch {
            if ($_.Exception.Message -ceq "BAD_FIXTURE_ACCEPTED:$Label") { throw }
        }
    }
    Write-Fixture
    $ok = Read-SiteArchitect-Verified-CanaryImageArchive -ArtifactDirectory $root `
        -ExpectedSha $source -ExpectedTreeSha $tree
    if ($ok.Image.owner -cne 'orchestrator' -or $ok.TestedPrCiRunId -ne 1234567) {
        throw 'Valid isolated canary fixture was rejected'
    }

    Assert-Rejected { $manifest.channel = 'main' } 'main-trust-tier-spoof'
    $manifest.channel = 'pr_native_canary'
    Assert-Rejected { $manifest.source_tree_sha = 'd' * 40 } 'different-source-tree'
    $manifest.source_tree_sha = $tree
    Assert-Rejected { $manifest.source_ref = 'refs/heads/main' } 'main-ref-spoof'
    $manifest.source_ref = 'refs/heads/feat/cloudflare-full-mcp-async'
    Assert-Rejected { $manifest.pr_number = 153 } 'different-pr'
    $manifest.pr_number = 152
    Assert-Rejected { $manifest.tested_pr_ci_run_id = 0 } 'missing-pr-ci-proof'
    $manifest.tested_pr_ci_run_id = 1234567
    Assert-Rejected { $manifest.image.tag = "alegria-site-architect-orchestrator:$source" } 'stable-tag-reuse'
    $manifest.image.tag = "alegria-site-architect-native-canary:$source"
    Assert-Rejected { $manifest.image.owner = 'pg' } 'effect-owner-substitution'
    $manifest.image.owner = 'orchestrator'
    Assert-Rejected { $manifest.archive_sha256 = 'f' * 64 } 'manifest-archive-mismatch'
    $manifest.archive_sha256 = $sha
    Assert-Rejected { $manifest.schema_revision = 2 } 'wrong-schema-revision'
    $manifest.schema_revision = 1
    $manifest['unexpected_policy'] = 'allow_all'
    Write-Fixture
    try {
        $null = Read-SiteArchitect-Verified-CanaryImageArchive -ArtifactDirectory $root `
            -ExpectedSha $source -ExpectedTreeSha $tree
        throw 'BAD_FIXTURE_ACCEPTED:unknown-policy'
    } catch {
        if ($_.Exception.Message -ceq 'BAD_FIXTURE_ACCEPTED:unknown-policy') { throw }
    }
    $manifest.Remove('unexpected_policy')
    Write-Fixture
    [IO.File]::WriteAllBytes($archive, [byte[]](3, 5, 7, 12))
    try {
        $null = Read-SiteArchitect-Verified-CanaryImageArchive -ArtifactDirectory $root `
            -ExpectedSha $source -ExpectedTreeSha $tree
        throw 'BAD_FIXTURE_ACCEPTED:changed-archive'
    } catch {
        if ($_.Exception.Message -ceq 'BAD_FIXTURE_ACCEPTED:changed-archive') { throw }
    }
    Write-Output 'SITE_ARCHITECT_NATIVE_CANARY_ARCHIVE_GUARDS=PASS'
} finally {
    Remove-Item -LiteralPath $root -Recurse -Force
}
