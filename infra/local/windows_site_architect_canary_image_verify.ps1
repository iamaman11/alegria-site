#requires -Version 7.0
# Pure, read-only verifier for an isolated PR canary artifact. This validates
# bytes and schema; separate GitHub attestations are mandatory for authority.
function Get-SiteArchitect-CanaryArtifactCacheState {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$DownloadRoot,
        [Parameter(Mandatory)][string]$ArtifactDirectory
    )

    # Read-only by contract: Plan must never create a cache or fetch an artifact.
    if (-not (Test-Path -LiteralPath $DownloadRoot)) { return 'MISSING_ROOT' }
    if (-not (Test-Path -LiteralPath $DownloadRoot -PathType Container)) {
        throw 'Canary cache root is not a directory'
    }
    if (-not (Test-Path -LiteralPath $ArtifactDirectory)) { return 'MISSING_ARTIFACT' }
    if (-not (Test-Path -LiteralPath $ArtifactDirectory -PathType Container)) {
        throw 'Canary cache path is not a directory'
    }
    return 'CACHED'
}

function Read-SiteArchitect-Verified-CanaryImageArchive {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$ArtifactDirectory,
        [Parameter(Mandatory)][string]$ExpectedSha,
        [Parameter(Mandatory)][string]$ExpectedTreeSha
    )

    if ($ExpectedSha -cnotmatch '^[a-f0-9]{40}$' -or
        $ExpectedTreeSha -cnotmatch '^[a-f0-9]{40}$') {
        throw 'Canary requires exact lower-case Git commit and tree identities'
    }
    $archive = Join-Path $ArtifactDirectory 'site-architect-native-canary.tar.gz'
    $checksumPath = Join-Path $ArtifactDirectory 'site-architect-native-canary.tar.gz.sha256'
    $manifestPath = Join-Path $ArtifactDirectory 'manifest.json'
    foreach ($path in @($archive, $checksumPath, $manifestPath)) {
        if (-not (Test-Path -LiteralPath $path -PathType Leaf)) {
            throw 'Isolated native canary archive is incomplete'
        }
    }
    $checksum = [IO.File]::ReadAllText($checksumPath).Trim()
    if ($checksum -cnotmatch '^([a-f0-9]{64})  site-architect-native-canary\.tar\.gz$') {
        throw 'Invalid canary archive checksum declaration'
    }
    $declaredHash = $Matches[1]
    $actualHash = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actualHash -cne $declaredHash) {
        throw 'Canary archive checksum differs from actual bytes'
    }
    $manifest = [IO.File]::ReadAllText($manifestPath) | ConvertFrom-Json
    $requiredFields = 'archive_sha256,channel,image,pr_number,schema_revision,source_ref,source_sha,source_tree_sha,tested_pr_ci_run_id'
    $requiredImageFields = 'image_id,owner,tag'
    $numericRevision = $manifest.schema_revision -is [int] -or $manifest.schema_revision -is [long]
    $numericPr = $manifest.pr_number -is [int] -or $manifest.pr_number -is [long]
    $numericCi = $manifest.tested_pr_ci_run_id -is [int] -or $manifest.tested_pr_ci_run_id -is [long]
    if ((@($manifest.PSObject.Properties.Name | Sort-Object) -join ',') -cne $requiredFields -or
        -not $numericRevision -or $manifest.schema_revision -ne 1 -or
        $manifest.channel -cne 'pr_native_canary' -or
        $manifest.source_sha -cne $ExpectedSha -or
        $manifest.source_tree_sha -cne $ExpectedTreeSha -or
        $manifest.source_ref -cne 'refs/heads/feat/cloudflare-full-mcp-async' -or
        -not $numericPr -or $manifest.pr_number -ne 152 -or
        -not $numericCi -or $manifest.tested_pr_ci_run_id -le 0 -or
        $manifest.archive_sha256 -cne $actualHash -or
        $null -eq $manifest.image) {
        throw 'Invalid source identity or schema of native canary manifest'
    }
    $image = $manifest.image
    if ((@($image.PSObject.Properties.Name | Sort-Object) -join ',') -cne $requiredImageFields -or
        $image.owner -cne 'orchestrator' -or
        $image.tag -cne ('alegria-site-architect-native-canary:' + $ExpectedSha) -or
        $image.image_id -cnotmatch '^sha256:[a-f0-9]{64}$') {
        throw 'Native canary image identity is invalid'
    }
    return [pscustomobject]@{
        Archive = $archive
        Image = $image
        SourceSha = $ExpectedSha
        SourceTreeSha = $ExpectedTreeSha
        TestedPrCiRunId = $manifest.tested_pr_ci_run_id
    }
}
