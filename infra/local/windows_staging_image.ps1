#requires -Version 7.0
# Validate the exact-SHA, CI-produced Docker image before allowing a tag or
# container transition. This helper is deliberately testable without Docker.
function Read-Staging-Verified-Worker-Image {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$ArtifactDirectory,
        [Parameter(Mandatory)][string]$ExpectedSha,
        [ValidateSet('temporal-worker', 'outbox-worker')][string]$Service = 'temporal-worker'
    )
    if ($ExpectedSha -cnotmatch '^[a-f0-9]{40}$') {
        throw 'CI Worker artifact requires a full lowercase source SHA'
    }
    $archiveName = $Service + '.tar.gz'
    $files = @($archiveName, ($archiveName + '.sha256'),
        'image-id.txt', 'source-sha.txt')
    foreach ($file in $files) {
        if (-not (Test-Path -LiteralPath (Join-Path $ArtifactDirectory $file) -PathType Leaf)) {
            throw "CI Worker artifact missing $file"
        }
    }
    $sourceSha = [System.IO.File]::ReadAllText((Join-Path $ArtifactDirectory 'source-sha.txt')).Trim()
    if ($sourceSha -cne $ExpectedSha) { throw 'CI Worker artifact has a different source SHA' }
    $imageId = [System.IO.File]::ReadAllText((Join-Path $ArtifactDirectory 'image-id.txt')).Trim()
    if ($imageId -cnotmatch '^sha256:[a-f0-9]{64}$') {
        throw 'CI Worker artifact has no immutable Docker image ID'
    }
    $checksum = [System.IO.File]::ReadAllText((Join-Path $ArtifactDirectory ($archiveName + '.sha256'))).Trim()
    $checksumPattern = '^([a-f0-9]{64})  ' + [regex]::Escape($archiveName) + '$'
    if ($checksum -cnotmatch $checksumPattern) {
        throw 'CI Worker artifact checksum manifest is malformed'
    }
    $expectedDigest = $Matches[1]
    $archive = Join-Path $ArtifactDirectory $archiveName
    $actualDigest = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actualDigest -cne $expectedDigest) {
        throw 'CI Worker artifact SHA256 mismatch: refusing image load'
    }
    return [pscustomobject]@{ Archive = $archive; ImageId = $imageId; SourceSha = $sourceSha; Service = $Service }
}

# A containerd-backed builder can report the OCI manifest digest as .Id.
# Classic Docker reports the referenced configuration digest after load.
# Only call after archive attestation. Read metadata in memory, never extract layers.
function Read-AlegriaImageConfigIds {
    param([string]$Archive, [string[]]$ManifestIds)
    $wanted = @{}
    foreach ($id in $ManifestIds) {
        if ($id -cnotmatch '^sha256:[a-f0-9]{64}$') { throw 'Invalid OCI manifest digest' }
        $wanted['blobs/sha256/' + $id.Substring(7)] = $id
    }
    $ids = @{}
    $reader = $gzip = $null
    $file = [IO.File]::OpenRead($Archive)
    try {
        $gzip = [IO.Compression.GZipStream]::new($file, [IO.Compression.CompressionMode]::Decompress)
        $reader = [System.Formats.Tar.TarReader]::new($gzip)
        while ($null -ne ($entry = $reader.GetNextEntry())) {
            $id = $wanted[$entry.Name]
            if (-not $id) { continue }
            if ($entry.Length -lt 1 -or $entry.Length -gt 1MB -or $null -eq $entry.DataStream) {
                throw 'Invalid OCI manifest entry'
            }
            $bytes = [byte[]]::new($entry.Length)
            $entry.DataStream.ReadExactly($bytes, 0, $bytes.Length)
            $hash = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes)).ToLowerInvariant()
            if ("sha256:$hash" -cne $id) { throw 'OCI manifest digest mismatch' }
            $doc = [Text.Encoding]::UTF8.GetString($bytes) | ConvertFrom-Json -AsHashtable
            if ($doc.schemaVersion -ne 2 -or $doc.mediaType -cne 'application/vnd.oci.image.manifest.v1+json' -or
                $doc.config.mediaType -cne 'application/vnd.oci.image.config.v1+json' -or
                $doc.config.digest -isnot [string] -or $doc.config.digest -cnotmatch '^sha256:[a-f0-9]{64}$') {
                throw 'Expected an OCI image manifest with a configuration digest'
            }
            $ids[$id] = $doc.config.digest
            if ($ids.Count -eq $wanted.Count) { break }
        }
        return $ids
    } finally {
        if ($reader) { $reader.Dispose() }
        if ($gzip) { $gzip.Dispose() }
        $file.Dispose()
    }
}
