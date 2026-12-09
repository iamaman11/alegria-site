#requires -Version 7.0
# Data-only validation; safe to dot-source in CI without Docker or gh.
function Read-SiteArchitect-Verified-ImageArchive {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$ArtifactDirectory,
        [Parameter(Mandatory)][string]$ExpectedSha
    )

    if ($ExpectedSha -cnotmatch '^[a-f0-9]{40}$') {
        throw 'siteArchitect image installation requires a full lowercase source SHA'
    }
    $archive = Join-Path $ArtifactDirectory 'site-architect-images.tar.gz'
    $checksumPath = Join-Path $ArtifactDirectory 'site-architect-images.tar.gz.sha256'
    $manifestPath = Join-Path $ArtifactDirectory 'manifest.json'
    foreach ($file in @($archive, $checksumPath, $manifestPath)) {
        if (-not (Test-Path -LiteralPath $file -PathType Leaf)) {
            throw "siteArchitect release archive missing $([IO.Path]::GetFileName($file))"
        }
    }

    $line = [IO.File]::ReadAllText($checksumPath).Trim()
    if ($line -cnotmatch '^([a-f0-9]{64})  site-architect-images\.tar\.gz$') {
        throw 'siteArchitect release checksum format is invalid'
    }
    $expectedDigest = $Matches[1]
    $actualDigest = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actualDigest -cne $expectedDigest) {
        throw 'siteArchitect release archive SHA256 mismatch'
    }

    $manifest = [IO.File]::ReadAllText($manifestPath) | ConvertFrom-Json
    $owners = @('pg', 'orchestrator', 'acquisition', 'semantic', 'request-issuer', 'source-issuer', 'seo-steps', 'truth', 'dataforseo', 'web', 'knowledge-vector', 'graph', 'editorial-provider', 'google', 'access-approver')
    $revisionNumeric = $manifest.schema_revision -is [int] -or $manifest.schema_revision -is [long]
    if (-not $revisionNumeric -or $manifest.schema_revision -ne 3 -or
        $manifest.source_sha -cne $ExpectedSha -or $manifest.images -isnot [array] -or
        @($manifest.images).Count -ne $owners.Count -or
        $manifest.archive_sha256 -cne $actualDigest -or
        (@($manifest.PSObject.Properties.Name | Sort-Object) -join ',') -cne 'archive_sha256,images,schema_revision,source_sha') {
        throw 'siteArchitect image manifest schema, source or owner count mismatch'
    }
    for ($i = 0; $i -lt $owners.Count; $i++) {
        $owner = $owners[$i]
        $image = $manifest.images[$i]
        $requiredTag = 'alegria-site-architect-' + $owner + ':' + $ExpectedSha
        if ((@($image.PSObject.Properties.Name | Sort-Object) -join ',') -cne 'image_id,owner,tag' -or
            $image.owner -cne $owner -or $image.tag -cne $requiredTag -or
            $image.image_id -cnotmatch '^sha256:[a-f0-9]{64}$') {
            throw "siteArchitect release image identity mismatch for $owner"
        }
    }
    if (@($manifest.images | ForEach-Object { $_.image_id } | Sort-Object -Unique).Count -ne $owners.Count) {
        throw 'siteArchitect owners must have fourteen distinct native image IDs'
    }
    return [pscustomobject]@{
        Archive = $archive
        SourceSha = $ExpectedSha
        Images = @($manifest.images)
    }
}

# The signed native assembler owns the exact operation IDs and complete DTO
# validation. This is only a bounded, data-only Windows release envelope check;
# the caller must independently verify the GitHub attestation over these bytes.
function Read-SiteArchitect-ReleaseCatalog {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$ArtifactDirectory,
        [Parameter(Mandatory)][string]$ExpectedSha,
        [Parameter(Mandatory)][string[]]$ExpectedPublicOperations
    )
    if ($ExpectedSha -cnotmatch '^[a-f0-9]{40}$') {
        throw 'Invalid release catalog source SHA'
    }
    $path = Join-Path $ArtifactDirectory 'trusted-owner-catalog.json'
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) {
        throw 'Complete attested native owner catalog is missing'
    }
    $length = (Get-Item -LiteralPath $path).Length
    # Same deployment-file bound as trusted_owner_catalog::MAX_CATALOG_BYTES.
    if ($length -lt 1 -or $length -gt 4MB) {
        throw 'Release catalog file size outside native trust-root budget'
    }
    $bytes = [IO.File]::ReadAllBytes($path)
    if ($bytes.Length -ne $length) { throw 'Release catalog changed while reading' }
    $text = [Text.UTF8Encoding]::new($false, $true).GetString($bytes)
    $document = $text | ConvertFrom-Json -AsHashtable
    if ($document.schema_revision -ne 3 -or $document.entries -isnot [array] -or
        @($document.entries).Count -eq 0 -or
        ($document.Contains('schema_entries') -and @($document.schema_entries).Count -ne 0)) {
        throw 'Complete V3 release requires nonempty pinned routes'
    }
    $expected = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    foreach ($operation in $ExpectedPublicOperations) {
        if ($operation -cnotmatch '^[a-z0-9_]+(?:\.[a-z0-9_]+)+@[1-9][0-9]*
    $ids = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    foreach ($entry in $document.entries) {
        $reference = $entry.contract.reference
        if ($reference.id -cnotmatch '^[a-z0-9_]+(?:\.[a-z0-9_]+)+$' -or
            ($reference.revision -isnot [int] -and $reference.revision -isnot [long]) -or
            $reference.revision -lt 1 -or $reference.revision -gt [uint32]::MaxValue -or
            $entry.route.operation.id -cne $reference.id -or
            $entry.route.operation.revision -ne $reference.revision -or
            $entry.route.owner -cne $entry.contract.owner -or
            [string]::IsNullOrWhiteSpace($entry.contract.owner) -or
            $entry.route.build_id -cne $ExpectedSha -or
            $null -eq $entry.owner_schema -or
            -not $ids.Add($reference.id + '@' + $reference.revision)) {
            throw 'Release catalog contains a duplicate, incomplete or mismatched native route'
        }
    }
    foreach ($operation in $expected) {
        if (-not $ids.Contains($operation)) {
            throw "Release catalog missing canonical public operation: $operation"
        }
    }
    return [pscustomobject]@{
        Path = $path
        Text = $text
        Sha256 = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes)).ToLowerInvariant()
        RouteCount = $ids.Count
    }
}
 -or
            -not $expected.Add($operation)) {
            throw 'Invalid or duplicate canonical public operation'
        }
    }
    if ($expected.Count -eq 0) { throw 'Canonical public inventory is empty' }
    $ids = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    foreach ($entry in $document.entries) {
        $reference = $entry.contract.reference
        if ($reference.id -cnotmatch '^[a-z0-9_]+(?:\.[a-z0-9_]+)+$' -or
            $reference.revision -ne 1 -or
            $entry.route.operation.id -cne $reference.id -or
            $entry.route.operation.revision -ne $reference.revision -or
            $entry.route.owner -cne $entry.contract.owner -or
            [string]::IsNullOrWhiteSpace($entry.contract.owner) -or
            $entry.route.build_id -cne $ExpectedSha -or
            $null -eq $entry.owner_schema -or
            -not $ids.Add($reference.id + '@' + $reference.revision)) {
            throw 'Release catalog contains a duplicate, incomplete or mismatched native route'
        }
    }
    return [pscustomobject]@{
        Path = $path
        Text = $text
        Sha256 = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes)).ToLowerInvariant()
        RouteCount = $ids.Count
    }
}
