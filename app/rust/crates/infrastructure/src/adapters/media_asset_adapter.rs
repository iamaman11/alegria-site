//! Private content-addressed media I/O below the authenticated publication
//! owner. Never accepts a caller-selected path or grants publication rights.
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Cursor, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use operation_protocol::owner_content_hash;
use seo_steps::publishing_operations::media_asset::{
    MediaContentV1, MediaDimensionsV1, MediaFormatV1, MediaInspectionLevelV1, MediaInspectionV1,
    MediaManifestV1, MediaSourceV1,
};
use seo_steps::publishing_operations::PublishingFailureV1 as Failure;

fn storage_error(_: io::Error) -> Failure {
    Failure::StorageUnavailable
}

fn read_error(_: io::Error) -> Failure {
    Failure::ContentMismatch
}

fn checked_directory(path: &Path, private: bool) -> Result<(), Failure> {
    let meta = fs::symlink_metadata(path).map_err(storage_error)?;
    let forbidden = if private { 0o077 } else { 0o022 };
    if !meta.is_dir() || meta.file_type().is_symlink() || meta.permissions().mode() & forbidden != 0
    {
        return Err(Failure::InvalidPath);
    }
    Ok(())
}

fn private_directory(path: &Path, create: bool) -> Result<(), Failure> {
    if create {
        match DirBuilder::new().mode(0o700).create(path) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(storage_error(error)),
        }
    }
    checked_directory(path, true)
}

fn scope_directory(
    root: &Path,
    namespace: &str,
    tenant: &str,
    context: &str,
    create: bool,
) -> Result<PathBuf, Failure> {
    if !root.is_absolute() || tenant.is_empty() || context.is_empty() {
        return Err(Failure::InvalidPath);
    }
    checked_directory(root, false)?;
    let namespace = root.join(namespace);
    let tenant_dir = namespace.join(owner_content_hash(tenant.as_bytes()));
    let context_dir = tenant_dir.join(owner_content_hash(context.as_bytes()));
    for path in [&namespace, &tenant_dir, &context_dir] {
        private_directory(path, create)?;
    }
    Ok(context_dir)
}

fn open_private_file(path: &Path, expected_size: u64) -> Result<File, Failure> {
    let meta = fs::symlink_metadata(path).map_err(storage_error)?;
    if !meta.is_file() || meta.file_type().is_symlink() || meta.permissions().mode() & 0o077 != 0 {
        return Err(Failure::InvalidPath);
    }
    if meta.len() != expected_size {
        return Err(Failure::ContentMismatch);
    }
    File::open(path).map_err(storage_error)
}

fn source_reader<'a>(
    root: &Path,
    tenant: &str,
    context: &str,
    source: &'a MediaSourceV1,
) -> Result<Box<dyn Read + 'a>, Failure> {
    source.validate()?;
    match &source.content {
        MediaContentV1::Inline { bytes } => Ok(Box::new(Cursor::new(bytes.as_slice()))),
        MediaContentV1::Staged => {
            let directory = scope_directory(root, "media-inbox-v1", tenant, context, false)?;
            let path = directory.join(format!("{}.source", source.content_hash));
            Ok(Box::new(open_private_file(&path, source.byte_length)?))
        }
    }
}

struct DigestReader<R> {
    inner: R,
    hash: blake3::Hasher,
    length: u64,
}

impl<R: Read> Read for DigestReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let count = self.inner.read(buf)?;
        self.hash.update(&buf[..count]);
        self.length = self
            .length
            .checked_add(count as u64)
            .ok_or_else(|| io::Error::other("media byte count overflow"))?;
        Ok(count)
    }
}

fn dimensions(width: u32, height: u32) -> Result<MediaDimensionsV1, Failure> {
    if width == 0 || height == 0 {
        return Err(Failure::ContentMismatch);
    }
    Ok(MediaDimensionsV1 { width, height })
}

fn discard_exact(reader: &mut impl Read, length: u64) -> Result<(), Failure> {
    if io::copy(&mut reader.take(length), &mut io::sink()).map_err(read_error)? != length {
        return Err(Failure::ContentMismatch);
    }
    Ok(())
}

fn jpeg_dimensions(reader: &mut impl Read) -> Result<MediaDimensionsV1, Failure> {
    let mut soi = [0; 2];
    reader.read_exact(&mut soi).map_err(read_error)?;
    if soi != [0xff, 0xd8] {
        return Err(Failure::ContentMismatch);
    }
    loop {
        let mut byte = [0];
        reader.read_exact(&mut byte).map_err(read_error)?;
        if byte[0] != 0xff {
            return Err(Failure::ContentMismatch);
        }
        while byte[0] == 0xff {
            reader.read_exact(&mut byte).map_err(read_error)?;
        }
        let marker = byte[0];
        if matches!(marker, 0 | 0xd8 | 0xd9 | 0xda | 0xd0..=0xd7) {
            return Err(Failure::ContentMismatch);
        }
        if marker == 1 {
            continue;
        }
        let mut length = [0; 2];
        reader.read_exact(&mut length).map_err(read_error)?;
        let length = u16::from_be_bytes(length);
        if length < 2 {
            return Err(Failure::ContentMismatch);
        }
        if matches!(marker, 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf) {
            if length < 8 {
                return Err(Failure::ContentMismatch);
            }
            let mut fields = [0; 6];
            reader.read_exact(&mut fields).map_err(read_error)?;
            if fields[5] == 0 || length != 8 + u16::from(fields[5]) * 3 {
                return Err(Failure::ContentMismatch);
            }
            discard_exact(reader, u64::from(length - 8))?;
            return dimensions(
                u32::from(u16::from_be_bytes([fields[3], fields[4]])),
                u32::from(u16::from_be_bytes([fields[1], fields[2]])),
            );
        }
        discard_exact(reader, u64::from(length - 2))?;
    }
}

fn webp_dimensions(prefix: &[u8], length: u64) -> Result<MediaDimensionsV1, Failure> {
    if prefix.len() < 25 {
        return Err(Failure::ContentMismatch);
    }
    let le32 = |index: usize| {
        u32::from_le_bytes(prefix[index..index + 4].try_into().expect("checked header"))
    };
    if u64::from(le32(4)) + 8 != length {
        return Err(Failure::ContentMismatch);
    }
    let chunk_size = u64::from(le32(16));
    if 20 + chunk_size + (chunk_size % 2) > length {
        return Err(Failure::ContentMismatch);
    }
    match &prefix[12..16] {
        b"VP8X" if prefix.len() >= 30 && chunk_size == 10 => {
            let u24 = |index: usize| {
                u32::from(prefix[index])
                    | (u32::from(prefix[index + 1]) << 8)
                    | (u32::from(prefix[index + 2]) << 16)
            };
            dimensions(u24(24) + 1, u24(27) + 1)
        }
        b"VP8L" if chunk_size >= 5 && prefix[20] == 0x2f => {
            let bits = le32(21);
            if bits >> 29 != 0 {
                return Err(Failure::ContentMismatch);
            }
            dimensions((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1)
        }
        b"VP8 " if prefix.len() >= 30 && chunk_size >= 10 && prefix[23..26] == [0x9d, 1, 0x2a] => {
            dimensions(
                u32::from(u16::from_le_bytes([prefix[26], prefix[27]]) & 0x3fff),
                u32::from(u16::from_le_bytes([prefix[28], prefix[29]]) & 0x3fff),
            )
        }
        _ => Err(Failure::ContentMismatch),
    }
}

fn inspect_reader(
    mut reader: impl Read,
    source: &MediaSourceV1,
) -> Result<MediaInspectionV1, Failure> {
    use MediaFormatV1 as Format;
    let mut prefix = vec![0; source.byte_length.min(32) as usize];
    reader.read_exact(&mut prefix).map_err(read_error)?;
    let mut observed = DigestReader {
        inner: Cursor::new(prefix.as_slice())
            .chain(reader)
            .take(source.byte_length + 1),
        hash: blake3::Hasher::new(),
        length: 0,
    };
    let (format, size) = if prefix.starts_with(b"\x89PNG\r\n\x1a\n") {
        if source.byte_length < 33 || prefix.len() < 24 || &prefix[8..16] != b"\0\0\0\rIHDR" {
            return Err(Failure::ContentMismatch);
        }
        (
            Format::Png,
            Some(dimensions(
                u32::from_be_bytes(prefix[16..20].try_into().expect("checked PNG header")),
                u32::from_be_bytes(prefix[20..24].try_into().expect("checked PNG header")),
            )?),
        )
    } else if prefix.starts_with(&[0xff, 0xd8]) {
        (Format::Jpeg, Some(jpeg_dimensions(&mut observed)?))
    } else if prefix.starts_with(b"GIF87a") || prefix.starts_with(b"GIF89a") {
        if prefix.len() < 13 {
            return Err(Failure::ContentMismatch);
        }
        (
            Format::Gif,
            Some(dimensions(
                u32::from(u16::from_le_bytes([prefix[6], prefix[7]])),
                u32::from(u16::from_le_bytes([prefix[8], prefix[9]])),
            )?),
        )
    } else if prefix.starts_with(b"RIFF") && prefix.get(8..12) == Some(b"WEBP") {
        (
            Format::Webp,
            Some(webp_dimensions(&prefix, source.byte_length)?),
        )
    } else if prefix.starts_with(b"%PDF-") {
        (Format::Pdf, None)
    } else if prefix.starts_with(b"wOFF") {
        (Format::Woff, None)
    } else if prefix.starts_with(b"wOF2") {
        (Format::Woff2, None)
    } else if prefix.starts_with(b"RIFF") && prefix.get(8..12) == Some(b"WAVE") {
        (Format::Wave, None)
    } else if prefix.starts_with(b"OggS") {
        (Format::Ogg, None)
    } else if prefix.get(4..8) == Some(b"ftyp") {
        let format = if prefix.get(8..12) == Some(b"avif") || prefix.get(8..12) == Some(b"avis") {
            Format::Avif
        } else {
            Format::IsoBaseMedia
        };
        (format, None)
    } else {
        (Format::Unknown, None)
    };
    io::copy(&mut observed, &mut io::sink()).map_err(read_error)?;
    let digest = observed.hash.finalize().to_hex().to_string();
    if observed.length != source.byte_length || digest != source.content_hash {
        return Err(Failure::ContentMismatch);
    }
    let level = if size.is_some() {
        MediaInspectionLevelV1::RasterHeader
    } else if format == Format::Unknown {
        MediaInspectionLevelV1::Unrecognized
    } else {
        MediaInspectionLevelV1::SignatureOnly
    };
    Ok(MediaInspectionV1 {
        content_hash: digest,
        byte_length: observed.length,
        format,
        level,
        dimensions: size,
    })
}

pub(super) fn inspect(
    root: &Path,
    tenant: &str,
    context: &str,
    source: &MediaSourceV1,
) -> Result<MediaInspectionV1, Failure> {
    inspect_reader(source_reader(root, tenant, context, source)?, source)
}

fn storage_key(tenant: &str, context: &str, inspection: &MediaInspectionV1) -> String {
    format!(
        "media-assets-v1/{}/{}/{}.{}",
        owner_content_hash(tenant.as_bytes()),
        owner_content_hash(context.as_bytes()),
        inspection.content_hash,
        inspection.format.extension()
    )
}

fn manifest_reader(
    root: &Path,
    tenant: &str,
    context: &str,
    manifest: &MediaManifestV1,
) -> Result<(File, MediaSourceV1), Failure> {
    let source = MediaSourceV1 {
        content_hash: manifest.inspection.content_hash.clone(),
        byte_length: manifest.inspection.byte_length,
        content: MediaContentV1::Staged,
    };
    source.validate()?;
    if manifest.storage_key != storage_key(tenant, context, &manifest.inspection) {
        return Err(Failure::InvalidPath);
    }
    let reader = addressed_reader(root, tenant, context, &source, manifest.inspection.format)?;
    Ok((reader, source))
}

fn addressed_reader(
    root: &Path,
    tenant: &str,
    context: &str,
    source: &MediaSourceV1,
    format: MediaFormatV1,
) -> Result<File, Failure> {
    source.validate()?;
    let directory = scope_directory(root, "media-assets-v1", tenant, context, false)?;
    let path = directory.join(format!("{}.{}", source.content_hash, format.extension()));
    open_private_file(&path, source.byte_length)
}

pub(super) fn verify_manifest(
    root: &Path,
    tenant: &str,
    context: &str,
    manifest: &MediaManifestV1,
) -> Result<(), Failure> {
    let (reader, source) = manifest_reader(root, tenant, context, manifest)?;
    let actual = inspect_reader(reader, &source)?;
    if actual != manifest.inspection {
        return Err(Failure::ReadbackMismatch);
    }
    Ok(())
}

/// Read and verify the exact bytes that the consumer will use, rather
/// than verifying a file and then reopening it for a provider request.
/// The root and authenticated scope are owner configuration, not input.
pub(super) fn read_manifest_bytes(
    root: &Path,
    tenant: &str,
    context: &str,
    manifest: &MediaManifestV1,
    max_bytes: usize,
) -> Result<Vec<u8>, Failure> {
    let (reader, source) = manifest_reader(root, tenant, context, manifest)?;
    let (bytes, actual) = read_verified_bytes(reader, &source, max_bytes)?;
    if actual != manifest.inspection {
        return Err(Failure::ReadbackMismatch);
    }
    Ok(bytes)
}

/// The canonical address is derived from typed materialized format and
/// digest. Re-inspect the physical content; never trust a caller MIME.
pub(super) fn read_addressed_media(
    root: &Path,
    tenant: &str,
    context: &str,
    source: &MediaSourceV1,
    format: MediaFormatV1,
    max_bytes: usize,
) -> Result<(Vec<u8>, MediaInspectionV1), Failure> {
    let reader = addressed_reader(root, tenant, context, source, format)?;
    let (bytes, actual) = read_verified_bytes(reader, source, max_bytes)?;
    if actual.format != format {
        return Err(Failure::ReadbackMismatch);
    }
    Ok((bytes, actual))
}

fn read_verified_bytes(
    reader: File,
    source: &MediaSourceV1,
    max_bytes: usize,
) -> Result<(Vec<u8>, MediaInspectionV1), Failure> {
    let length = usize::try_from(source.byte_length).map_err(|_| Failure::InputTooLarge)?;
    if length > max_bytes {
        return Err(Failure::InputTooLarge);
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(length)
        .map_err(|_| Failure::InputTooLarge)?;
    reader
        .take(source.byte_length + 1)
        .read_to_end(&mut bytes)
        .map_err(read_error)?;
    let actual = inspect_reader(Cursor::new(&bytes), source)?;
    Ok((bytes, actual))
}

pub(super) fn materialize(
    root: &Path,
    tenant: &str,
    context: &str,
    source: &MediaSourceV1,
) -> Result<MediaManifestV1, Failure> {
    // Open the authorized source before creating any destination path.
    let reader = source_reader(root, tenant, context, source)?;
    let directory = scope_directory(root, "media-assets-v1", tenant, context, true)?;
    let stage = directory.join(format!(".{}.staging", uuid::Uuid::new_v4()));
    let mut staged = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&stage)
        .map_err(storage_error)?;
    let result = (|| {
        let written = io::copy(&mut reader.take(source.byte_length + 1), &mut staged)
            .map_err(storage_error)?;
        if written != source.byte_length {
            return Err(Failure::ContentMismatch);
        }
        staged.flush().map_err(storage_error)?;
        staged.sync_all().map_err(storage_error)?;
        drop(staged);
        let inspection = inspect_reader(open_private_file(&stage, source.byte_length)?, source)?;
        let target = directory.join(format!(
            "{}.{}",
            inspection.content_hash,
            inspection.format.extension()
        ));
        let manifest = MediaManifestV1 {
            storage_key: storage_key(tenant, context, &inspection),
            inspection,
        };
        // Same-directory hard link is atomic and never replaces an existing
        // object. An already present object must pass exact physical readback.
        match fs::hard_link(&stage, target) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(storage_error(error)),
        }
        verify_manifest(root, tenant, context, &manifest)?;
        File::open(&directory)
            .and_then(|file| file.sync_all())
            .map_err(storage_error)?;
        Ok(manifest)
    })();
    let _ = fs::remove_file(&stage);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    // Actual 1x1 PNG (metadata check does not claim pixel decoding).
    const PNG: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 2,
        0, 0, 0, 144, 119, 83, 222, 0, 0, 0, 12, 73, 68, 65, 84, 120, 156, 99, 96, 96, 96, 0, 0, 0,
        4, 0, 1, 246, 23, 56, 85, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];

    fn inline(bytes: &[u8]) -> MediaSourceV1 {
        MediaSourceV1 {
            content_hash: owner_content_hash(bytes),
            byte_length: bytes.len() as u64,
            content: MediaContentV1::Inline {
                bytes: bytes.to_vec(),
            },
        }
    }

    #[test]
    fn physical_storage_is_immutable_and_scoped() {
        let root = std::env::temp_dir().join(format!("media-owner-{}", uuid::Uuid::new_v4()));
        DirBuilder::new().mode(0o700).create(&root).unwrap();
        let source = inline(PNG);
        let inspected = inspect(&root, "tenant", "context", &source).unwrap();
        assert_eq!(inspected.format, MediaFormatV1::Png);
        assert_eq!(
            inspected.dimensions,
            Some(MediaDimensionsV1 {
                width: 1,
                height: 1
            })
        );
        let manifest = materialize(&root, "tenant", "context", &source).unwrap();
        assert_eq!(manifest.inspection, inspected);
        assert_eq!(fs::read(root.join(&manifest.storage_key)).unwrap(), PNG);
        assert_eq!(
            read_manifest_bytes(&root, "tenant", "context", &manifest, PNG.len()).unwrap(),
            PNG
        );
        assert_eq!(
            read_manifest_bytes(&root, "tenant", "context", &manifest, PNG.len() - 1),
            Err(Failure::InputTooLarge)
        );
        assert!(read_manifest_bytes(&root, "foreign", "context", &manifest, PNG.len()).is_err());
        let mut forged = manifest.clone();
        forged.inspection.dimensions.as_mut().unwrap().width = 2;
        assert!(read_manifest_bytes(&root, "tenant", "context", &forged, PNG.len()).is_err());
        let mut forged = manifest.clone();
        forged.storage_key = "../outside".into();
        assert!(read_manifest_bytes(&root, "tenant", "context", &forged, PNG.len()).is_err());
        // A real materialized PNG is the provider's exact input, not a
        // new fetch, re-encoding of pixels or a caller-declared MIME.
        let prepared = super::super::voyage_api_adapter::prepare_materialized_media(
            &root, "tenant", "context", &manifest,
        )
        .unwrap();
        let voyage_api::multimodal::MultimodalPart::ImageBase64 { image_base64 } =
            prepared.as_part()
        else {
            panic!("expected image");
        };
        use base64::{engine::general_purpose::STANDARD, Engine};
        assert_eq!(
            STANDARD
                .decode(image_base64.strip_prefix("data:image/png;base64,").unwrap())
                .unwrap(),
            PNG
        );
        assert_eq!(
            materialize(&root, "tenant", "context", &source).unwrap(),
            manifest
        );
        assert!(verify_manifest(&root, "tenant", "foreign", &manifest).is_err());
        let target = root.join(&manifest.storage_key);
        let mut changed = PNG.to_vec();
        *changed.last_mut().unwrap() ^= 1;
        fs::write(&target, changed).unwrap();
        assert!(read_manifest_bytes(&root, "tenant", "context", &manifest, PNG.len()).is_err());
        assert!(
            super::super::voyage_api_adapter::prepare_materialized_media(
                &root, "tenant", "context", &manifest,
            )
            .is_err()
        );
        fs::write(&target, b"tampered").unwrap();
        assert!(materialize(&root, "tenant", "context", &source).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"tampered");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn prepares_ordered_batch_from_exact_topic_assets() {
        use super::super::voyage_api_adapter::prepare_multimodal_batch;
        use truth_domain::knowledge_model::KnowledgeScopeV1;
        use truth_domain::vector_embedding_contract::{EmbeddingDimensionV1, EmbeddingModeV1};
        use truth_domain::vector_multimodal::*;
        use voyage_api::multimodal::MultimodalPart;

        let root = std::env::temp_dir().join(format!("media-owner-{}", uuid::Uuid::new_v4()));
        DirBuilder::new().mode(0o700).create(&root).unwrap();
        let context = "topic|catalog|furniture";
        let manifest = materialize(&root, "tenant", context, &inline(PNG)).unwrap();
        let asset = MultimodalMediaRefV1 {
            content_hash: manifest.inspection.content_hash.clone(),
            byte_length: manifest.inspection.byte_length,
            format: MultimodalMediaFormatV1::Png,
        };
        let request = MultimodalRequestV1 {
            scope: KnowledgeScopeV1 {
                tenant_id: "tenant".into(),
                site_key: "catalog".into(),
                topic_key: "furniture".into(),
            },
            profile: MultimodalProfileV1 {
                model: MultimodalModelV1::VoyageMultimodal35,
                dimension: EmbeddingDimensionV1::D1024,
                mode: EmbeddingModeV1::Document,
            },
            items: vec![MultimodalItemV1 {
                key: "table".into(),
                content: vec![
                    MultimodalContentV1::Text {
                        text: "oak table".into(),
                    },
                    MultimodalContentV1::Media { asset },
                    MultimodalContentV1::Text {
                        text: "solid wood".into(),
                    },
                ],
            }],
        };
        let prepared = prepare_multimodal_batch(&root, "tenant", &request).unwrap();
        assert_eq!(
            prepared.request_sha256(),
            request.request_digest("tenant").unwrap()
        );
        assert_eq!(
            prepared.input_type(),
            Some(voyage_api::VoyageInputType::Document)
        );
        let parts = prepared.parts();
        assert_eq!(parts.len(), 1);
        assert!(matches!(
            parts[0].as_slice(),
            [
                MultimodalPart::Text { text: "oak table" },
                MultimodalPart::ImageBase64 { .. },
                MultimodalPart::Text { text: "solid wood" }
            ]
        ));
        let mut foreign = request.clone();
        foreign.scope.topic_key = "foreign".into();
        assert!(prepare_multimodal_batch(&root, "tenant", &foreign).is_err());
        assert!(prepare_multimodal_batch(&root, "foreign", &request).is_err());
        let target = root.join(&manifest.storage_key);
        let mut changed = PNG.to_vec();
        *changed.last_mut().unwrap() ^= 1;
        fs::write(target, changed).unwrap();
        assert!(prepare_multimodal_batch(&root, "tenant", &request).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rejects_unsupported_or_oversize_raster_before_transport() {
        use super::super::voyage_api_adapter::prepare_materialized_media;
        let root = std::env::temp_dir().join(format!("media-owner-{}", uuid::Uuid::new_v4()));
        DirBuilder::new().mode(0o700).create(&root).unwrap();
        let manifest = materialize(&root, "tenant", "context", &inline(b"%PDF-1.7")).unwrap();
        assert!(matches!(
            prepare_materialized_media(&root, "tenant", "context", &manifest),
            Err(Failure::InvalidInput)
        ));
        // The metadata inspector is intentionally header-only. This
        // synthetic oversized header tests rejection, not image decoding.
        let mut bytes = PNG.to_vec();
        bytes[16..20].copy_from_slice(&4001_u32.to_be_bytes());
        bytes[20..24].copy_from_slice(&4000_u32.to_be_bytes());
        let manifest = materialize(&root, "tenant", "context", &inline(&bytes)).unwrap();
        assert!(matches!(
            prepare_materialized_media(&root, "tenant", "context", &manifest),
            Err(Failure::InputTooLarge)
        ));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn staged_source_is_streamed_and_exactly_verified() {
        let root = std::env::temp_dir().join(format!("media-source-{}", uuid::Uuid::new_v4()));
        DirBuilder::new().mode(0o700).create(&root).unwrap();
        let bytes = vec![0x42; operation_protocol::DAG_MAX_INPUT_BYTES + 1];
        let mut source = inline(&bytes);
        source.content = MediaContentV1::Staged;
        let dir = scope_directory(&root, "media-inbox-v1", "tenant", "context", true).unwrap();
        let path = dir.join(format!("{}.source", source.content_hash));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        file.write_all(&bytes).unwrap();
        drop(file);
        let manifest = materialize(&root, "tenant", "context", &source).unwrap();
        assert_eq!(manifest.inspection.byte_length, bytes.len() as u64);
        assert_eq!(
            manifest.inspection.level,
            MediaInspectionLevelV1::Unrecognized
        );
        assert_eq!(fs::read(root.join(manifest.storage_key)).unwrap(), bytes);
        assert!(inspect(&root, "foreign", "context", &source).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
