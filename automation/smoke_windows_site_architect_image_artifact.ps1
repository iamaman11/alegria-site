#requires -Version 7.0
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot '../infra/local/windows_site_architect_image_verify.ps1')

. (Join-Path $PSScriptRoot '../infra/local/windows_staging_image.ps1')

$source = 'a' * 40
$root = Join-Path ([IO.Path]::GetTempPath()) ('site-architect-artifact-test-' + [guid]::NewGuid().ToString('n'))
$null = New-Item -ItemType Directory -Path $root
try {
    $archive = Join-Path $root 'site-architect-images.tar.gz'
    [IO.File]::WriteAllBytes($archive, [byte[]](1, 2, 3, 4, 5))
    $checksum = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash.ToLowerInvariant()
    [IO.File]::WriteAllText((Join-Path $root 'site-architect-images.tar.gz.sha256'), "$checksum  site-architect-images.tar.gz`n")
    $owners = @('pg', 'orchestrator', 'acquisition', 'semantic', 'request-issuer', 'source-issuer', 'seo-steps', 'truth', 'dataforseo', 'web', 'knowledge-vector', 'graph', 'editorial-provider', 'google', 'access-approver')
    $images = @(for ($i = 0; $i -lt $owners.Count; $i++) {
        $owner = $owners[$i]
        [ordered]@{owner=$owner;tag=('alegria-site-architect-' + $owner + ':' + $source);image_id=('sha256:' + (($i + 1).ToString('x64')))}
    })
    $manifest = [ordered]@{
        schema_revision = 3
        source_sha = $source
        archive_sha256 = $checksum
        images = $images
    }
    $path = Join-Path $root 'manifest.json'
    [IO.File]::WriteAllText($path, ($manifest | ConvertTo-Json -Depth 7))

    $ok = Read-SiteArchitect-Verified-ImageArchive -ArtifactDirectory $root -ExpectedSha $source
    if ($ok.Images.Count -ne 15) { throw 'Positive fixture did not pass' }

    $manifest.schema_revision = 1
    [IO.File]::WriteAllText($path, ($manifest | ConvertTo-Json -Depth 7))
    try {
        $null = Read-SiteArchitect-Verified-ImageArchive -ArtifactDirectory $root -ExpectedSha $source
        throw 'Legacy unsigned manifest schema was accepted'
    } catch {
        if ($_.Exception.Message -eq 'Legacy unsigned manifest schema was accepted') { throw }
    }
    # A formerly signed six-owner archive is not a complete new release.
    $manifest.schema_revision = 2
    $manifest.images = @($images[0..5])
    [IO.File]::WriteAllText($path, ($manifest | ConvertTo-Json -Depth 7))
    try {
        $null = Read-SiteArchitect-Verified-ImageArchive -ArtifactDirectory $root -ExpectedSha $source
        throw 'Incomplete former six-owner manifest was accepted'
    } catch {
        if ($_.Exception.Message -eq 'Incomplete former six-owner manifest was accepted') { throw }
    }
    $manifest.schema_revision = 3
    $manifest.images = @($images[0..13])
    [IO.File]::WriteAllText($path, ($manifest | ConvertTo-Json -Depth 7))
    try {
        $null = Read-SiteArchitect-Verified-ImageArchive -ArtifactDirectory $root -ExpectedSha $source
        throw 'Missing native owner was accepted'
    } catch {
        if ($_.Exception.Message -eq 'Missing native owner was accepted') { throw }
    }
    $manifest.images = $images
    $manifest.images[14].image_id = $manifest.images[13].image_id
    [IO.File]::WriteAllText($path, ($manifest | ConvertTo-Json -Depth 7))
    try {
        $null = Read-SiteArchitect-Verified-ImageArchive -ArtifactDirectory $root -ExpectedSha $source
        throw 'Duplicate native owner image ID was accepted'
    } catch {
        if ($_.Exception.Message -eq 'Duplicate native owner image ID was accepted') { throw }
    }
    $manifest.images[14].image_id = 'sha256:' + (15).ToString('x64')

    # Even if the detached SHA256 receipt remains valid, the sidecar must
    # cryptographically identify these exact gzip archive bytes.
    $manifest.archive_sha256 = 'f' * 64
    [IO.File]::WriteAllText($path, ($manifest | ConvertTo-Json -Depth 7))
    try {
        $null = Read-SiteArchitect-Verified-ImageArchive -ArtifactDirectory $root -ExpectedSha $source
        throw 'Different archive digest in identity manifest was accepted'
    } catch {
        if ($_.Exception.Message -eq 'Different archive digest in identity manifest was accepted') { throw }
    }
    $manifest.archive_sha256 = $checksum

    $manifest.images[1].image_id = 'sha256:' + ('9' * 64)
    [IO.File]::WriteAllText($path, ($manifest | ConvertTo-Json -Depth 7))
    $modifiedSidecar = Read-SiteArchitect-Verified-ImageArchive -ArtifactDirectory $root -ExpectedSha $source
    # Pure schema/hash parsing has no signature authority: this modified
    # but structurally valid sidecar MUST be checked by independent signed
    # manifest attestation in the installer even on the no-op path.
    if ($modifiedSidecar.Images[1].image_id -cne ('sha256:' + ('9' * 64))) {
        throw 'Adversarial sidecar image identity fixture was not exercised'
    }
    $manifest.images[1].image_id = 'sha256:' + (2).ToString('x64')

    $manifest.images[2].tag = 'wrong:tag'
    [IO.File]::WriteAllText($path, ($manifest | ConvertTo-Json -Depth 7))
    try {
        $null = Read-SiteArchitect-Verified-ImageArchive -ArtifactDirectory $root -ExpectedSha $source
        throw 'Malformed tag was accepted'
    } catch {
        if ($_.Exception.Message -eq 'Malformed tag was accepted') { throw }
    }

    $manifest.images[2].tag = 'alegria-site-architect-acquisition:' + $source
    [IO.File]::WriteAllText($path, ($manifest | ConvertTo-Json -Depth 7))
    [IO.File]::WriteAllBytes($archive, [byte[]](1, 2, 3, 4, 6))
    try {
        $null = Read-SiteArchitect-Verified-ImageArchive -ArtifactDirectory $root -ExpectedSha $source
        throw 'Tampered archive was accepted'
    } catch {
        if ($_.Exception.Message -eq 'Tampered archive was accepted') { throw }
    }
    # Only the native signed assembler authenticates the real DTOs. This
    # synthetic envelope tests the installer guards, not native readiness.
    $catalogPath = Join-Path $root 'trusted-owner-catalog.json'
    $catalogEntries = @(for ($i = 1; $i -le 4; $i++) {
        $reference = [ordered]@{ id = "test.operation_$i"; revision = $i }
        [ordered]@{
            contract = [ordered]@{ reference = $reference; owner = 'test_owner' }
            route = [ordered]@{ operation = $reference; owner = 'test_owner'; build_id = $source }
            owner_schema = [ordered]@{ fixture = $true }
        }
    })
    $catalogDocument = [ordered]@{ schema_revision = 3; entries = $catalogEntries }
    $publicOperations = @(for ($i = 1; $i -le 4; $i++) { "test.operation_$i@$i" })
    function Write-CatalogFixture {
        [IO.File]::WriteAllText($catalogPath, ($catalogDocument | ConvertTo-Json -Depth 10))
    }
    function Assert-CatalogRejected([string]$Message) {
        try {
            $null = Read-SiteArchitect-ReleaseCatalog -ArtifactDirectory $root -ExpectedSha $source -ExpectedPublicOperations $publicOperations
            throw $Message
        } catch {
            if ($_.Exception.Message -eq $Message) { throw }
        }
    }
    Assert-CatalogRejected 'Missing release catalog was accepted'
    Write-CatalogFixture
    $catalog = Read-SiteArchitect-ReleaseCatalog -ArtifactDirectory $root -ExpectedSha $source -ExpectedPublicOperations $publicOperations
    if ($catalog.RouteCount -ne $publicOperations.Count -or
        $catalog.Sha256 -cne (Get-FileHash -LiteralPath $catalogPath -Algorithm SHA256).Hash.ToLowerInvariant()) {
        throw 'Exact release catalog bytes were not preserved'
    }
    # Accept a complete valid document above the old 4 MiB limit, including
    # at the exact new bound; reject one extra byte before JSON parsing.
    $fixtureLength = (Get-Item -LiteralPath $catalogPath).Length
    [IO.File]::AppendAllText($catalogPath, (' ' * (4MB + 1 - $fixtureLength)))
    $null = Read-SiteArchitect-ReleaseCatalog -ArtifactDirectory $root -ExpectedSha $source -ExpectedPublicOperations $publicOperations
    [IO.File]::AppendAllText($catalogPath, (' ' * (8MB - 4MB - 1)))
    $null = Read-SiteArchitect-ReleaseCatalog -ArtifactDirectory $root -ExpectedSha $source -ExpectedPublicOperations $publicOperations
    [IO.File]::AppendAllText($catalogPath, ' ')
    try {
        $null = Read-SiteArchitect-ReleaseCatalog -ArtifactDirectory $root -ExpectedSha $source -ExpectedPublicOperations $publicOperations
        throw 'Over-budget catalog was accepted'
    } catch {
        if ($_.Exception.Message -cne 'Release catalog file size outside native trust-root budget') { throw }
    }
    Write-CatalogFixture
    # Revisions are positive integers; the inventory must contain unique IDs.
    $validPublicOperations = $publicOperations
    $publicOperations = @('test.operation_1@0')
    Assert-CatalogRejected 'Zero public operation revision was accepted'
    $publicOperations = @('test.operation_1@1', 'test.operation_1@1')
    Assert-CatalogRejected 'Duplicate public operation was accepted'
    $publicOperations = $validPublicOperations
    $catalogEntries[3].contract.reference.revision = 0
    Write-CatalogFixture
    Assert-CatalogRejected 'Zero native route revision was accepted'
    $catalogEntries[3].contract.reference.revision = 4
    Write-CatalogFixture
    $catalogDocument.entries = @($catalogEntries[0..2])
    Write-CatalogFixture
    Assert-CatalogRejected 'Incomplete release catalog was accepted'
    $catalogDocument.entries = $catalogEntries
    $catalogEntries[3].route.build_id = 'b' * 40
    Write-CatalogFixture
    Assert-CatalogRejected 'Wrong catalog build SHA was accepted'
    $catalogEntries[3].route.build_id = $source
    $catalogEntries[3] = $catalogEntries[2]
    Write-CatalogFixture
    Assert-CatalogRejected 'Duplicate release catalog route was accepted'
    # Classic Docker returns the config ID after loading a containerd release.
    $config = 'sha256:' + 'b' * 64
    $manifestBytes = [Text.Encoding]::UTF8.GetBytes((@{
        schemaVersion = 2
        mediaType = 'application/vnd.oci.image.manifest.v1+json'
        config = @{ mediaType = 'application/vnd.oci.image.config.v1+json'; digest = $config }
    } | ConvertTo-Json -Compress))
    $digest = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($manifestBytes)).ToLowerInvariant()
    $fixture = Join-Path $root 'oci.tar.gz'
    $file = [IO.File]::Create($fixture)
    $stream = [IO.Compression.GZipStream]::new($file, [IO.Compression.CompressionMode]::Compress)
    $writer = [System.Formats.Tar.TarWriter]::new($stream)
    try {
        foreach ($name in @($digest, ('c' * 64))) {
            $entry = [System.Formats.Tar.PaxTarEntry]::new(
                [System.Formats.Tar.TarEntryType]::RegularFile, "blobs/sha256/$name")
            $entry.DataStream = [IO.MemoryStream]::new($manifestBytes)
            $writer.WriteEntry($entry)
        }
    } finally { $writer.Dispose() }
    $ids = Read-AlegriaImageConfigIds $fixture @("sha256:$digest", ('sha256:' + 'd' * 64))
    if ($ids.Count -ne 1 -or $ids["sha256:$digest"] -cne $config) { throw 'Incorrect OCI config lookup' }
    try {
        $null = Read-AlegriaImageConfigIds $fixture ('sha256:' + 'c' * 64)
        throw 'Incorrect OCI digest was accepted'
    } catch {
        if ($_.Exception.Message -cne 'OCI manifest digest mismatch') { throw }
    }
    Write-Output 'SITE_ARCHITECT_IMAGE_ARCHIVE_GUARDS=PASS'
    Write-Output 'SITE_ARCHITECT_RELEASE_CATALOG_GUARDS=PASS'
} finally {
    Remove-Item -LiteralPath $root -Recurse -Force
}
