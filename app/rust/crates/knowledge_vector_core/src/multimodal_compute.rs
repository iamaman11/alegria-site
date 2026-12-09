//! Prepare immutable multimodal inputs locally before a paid dispatch.
//! No request can choose a local path, remote URL or credential.
use std::path::Path;

use media_asset_store::MediaFailureV1 as Failure;
use truth_domain::vector_multimodal::{MultimodalContentV1, MultimodalRequestV1};
use voyage_api::{multimodal::MultimodalInput, VoyageInputType};

/// Build a provider part from a private, already materialized asset.
/// This is a local read/encoding adapter, not authorization to send,
/// a license decision, media decoding, or a new storage implementation.
#[cfg(any(unix, windows))]
pub struct PreparedMaterializedMedia {
    data_url: String,
    kind: PreparedMediaKind,
}

#[cfg(any(unix, windows))]
enum PreparedMediaKind {
    Image,
    Video,
}

#[cfg(any(unix, windows))]
impl PreparedMaterializedMedia {
    pub fn as_part(&self) -> voyage_api::multimodal::MultimodalPart<'_> {
        use voyage_api::multimodal::MultimodalPart;
        match self.kind {
            PreparedMediaKind::Image => MultimodalPart::ImageBase64 {
                image_base64: &self.data_url,
            },
            PreparedMediaKind::Video => MultimodalPart::VideoBase64 {
                video_base64: &self.data_url,
            },
        }
    }
}

#[cfg(any(unix, windows))]
pub fn prepare_materialized_media(
    root: &std::path::Path,
    tenant: &str,
    context: &str,
    manifest: &media_asset_store::MediaManifestV1,
) -> Result<PreparedMaterializedMedia, media_asset_store::MediaFailureV1> {
    let bytes = media_asset_store::read_manifest_bytes(
        root,
        tenant,
        context,
        manifest,
        voyage_api::multimodal::MAX_MEDIA_BYTES,
    )?;
    encode_verified_media(bytes, &manifest.inspection)
}

#[cfg(any(unix, windows))]
fn encode_verified_media(
    bytes: Vec<u8>,
    inspection: &media_asset_store::MediaInspectionV1,
) -> Result<PreparedMaterializedMedia, media_asset_store::MediaFailureV1> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use media_asset_store::MediaFailureV1 as Failure;
    use media_asset_store::{MediaFormatV1, MediaInspectionLevelV1};
    use voyage_api::multimodal::MAX_IMAGE_PIXELS;

    let mime = match inspection.format {
        MediaFormatV1::Png => "image/png",
        MediaFormatV1::Jpeg => "image/jpeg",
        MediaFormatV1::Webp => "image/webp",
        MediaFormatV1::Gif => "image/gif",
        MediaFormatV1::IsoBaseMedia => "video/mp4",
        _ => return Err(Failure::InvalidInput),
    };
    let video = inspection.format == MediaFormatV1::IsoBaseMedia;
    if !video {
        if inspection.level != MediaInspectionLevelV1::RasterHeader {
            return Err(Failure::InvalidInput);
        }
        let dimensions = inspection.dimensions.ok_or(Failure::InvalidInput)?;
        let pixels = u64::from(dimensions.width) * u64::from(dimensions.height);
        if pixels == 0 || pixels > MAX_IMAGE_PIXELS {
            return Err(Failure::InputTooLarge);
        }
    }
    if video && !mp4_video_container(&bytes) {
        return Err(Failure::InvalidInput);
    }
    Ok(PreparedMaterializedMedia {
        data_url: format!("data:{mime};base64,{}", STANDARD.encode(bytes)),
        kind: if video {
            PreparedMediaKind::Video
        } else {
            PreparedMediaKind::Image
        },
    })
}

/// An ordered local batch, with no mutable media URL or caller path.
pub struct PreparedMultimodalBatch {
    request_sha256: String,
    input_type: Option<VoyageInputType>,
    items: Vec<Vec<PreparedPart>>,
}

enum PreparedPart {
    Text(String),
    #[cfg(any(unix, windows))]
    Media(PreparedMaterializedMedia),
}

impl PreparedMultimodalBatch {
    pub fn request_sha256(&self) -> &str {
        &self.request_sha256
    }

    pub fn input_type(&self) -> Option<VoyageInputType> {
        self.input_type
    }

    pub fn parts(&self) -> Vec<Vec<voyage_api::multimodal::MultimodalPart<'_>>> {
        use voyage_api::multimodal::MultimodalPart;
        self.items
            .iter()
            .map(|parts| {
                parts
                    .iter()
                    .map(|part| match part {
                        PreparedPart::Text(text) => MultimodalPart::Text { text },
                        #[cfg(any(unix, windows))]
                        PreparedPart::Media(media) => media.as_part(),
                    })
                    .collect()
            })
            .collect()
    }
}

/// Resolve only assets in the authenticated request topic. The caller
/// must supply an owner-configured private root, not a path from the DTO.
/// Preparation does not reserve money or authorize any provider send.
pub fn prepare_multimodal_batch(
    root: Option<&Path>,
    tenant: &str,
    request: &MultimodalRequestV1,
) -> Result<PreparedMultimodalBatch, Failure> {
    use truth_domain::vector_embedding_contract::{EmbeddingFailureV1, EmbeddingModeV1};

    let request_sha256 = request
        .request_digest(tenant)
        .map_err(|error| match error {
            EmbeddingFailureV1::BudgetExceeded => Failure::InputTooLarge,
            EmbeddingFailureV1::InvalidScope => Failure::IdentityMismatch,
            _ => Failure::InvalidInput,
        })?;
    let mut items = Vec::with_capacity(request.items.len());
    for item in &request.items {
        let mut parts = Vec::with_capacity(item.content.len());
        for part in &item.content {
            parts.push(match part {
                MultimodalContentV1::Text { text } => PreparedPart::Text(text.clone()),
                MultimodalContentV1::Media { asset } => {
                    #[cfg(any(unix, windows))]
                    {
                        PreparedPart::Media(prepare_addressed_media(
                            root.ok_or(Failure::StorageUnavailable)?,
                            tenant,
                            request,
                            asset,
                        )?)
                    }
                    #[cfg(not(any(unix, windows)))]
                    {
                        let _ = (root, asset);
                        return Err(Failure::StorageUnavailable);
                    }
                }
            });
        }
        items.push(parts);
    }
    let input_type = match request.profile.mode {
        EmbeddingModeV1::Query => Some(VoyageInputType::Query),
        EmbeddingModeV1::Document => Some(VoyageInputType::Document),
        EmbeddingModeV1::Peer => None,
    };
    Ok(PreparedMultimodalBatch {
        request_sha256,
        input_type,
        items,
    })
}

#[cfg(any(unix, windows))]
fn prepare_addressed_media(
    root: &Path,
    tenant: &str,
    request: &MultimodalRequestV1,
    asset: &truth_domain::vector_multimodal::MultimodalMediaRefV1,
) -> Result<PreparedMaterializedMedia, Failure> {
    use media_asset_store::{MediaContentV1, MediaFormatV1, MediaSourceV1};
    use truth_domain::site_scope::TopicContextIdentity;
    use truth_domain::vector_multimodal::MultimodalMediaFormatV1;

    let context = TopicContextIdentity::new(&request.scope.site_key, &request.scope.topic_key)
        .map_err(|_| Failure::IdentityMismatch)?;
    let format = match asset.format {
        MultimodalMediaFormatV1::Png => MediaFormatV1::Png,
        MultimodalMediaFormatV1::Jpeg => MediaFormatV1::Jpeg,
        MultimodalMediaFormatV1::Webp => MediaFormatV1::Webp,
        MultimodalMediaFormatV1::Gif => MediaFormatV1::Gif,
        MultimodalMediaFormatV1::Mp4 => MediaFormatV1::IsoBaseMedia,
    };
    let source = MediaSourceV1 {
        content_hash: asset.content_hash.clone(),
        byte_length: asset.byte_length,
        content: MediaContentV1::Staged,
    };
    let (bytes, inspection) = media_asset_store::read_addressed_media(
        root,
        tenant,
        context.context_key(),
        &source,
        format,
        voyage_api::multimodal::MAX_MEDIA_BYTES,
    )?;
    encode_verified_media(bytes, &inspection)
}

/// Send once only after the native owner commits the durable permit.
pub async fn execute_admitted_multimodal(
    prepared: &PreparedMultimodalBatch,
    request: &MultimodalRequestV1,
    tenant: &str,
    api_key: &str,
    tariff: &crate::budget::MultimodalTariff,
    reservation: u64,
) -> anyhow::Result<(
    Vec<Vec<f32>>,
    truth_domain::vector_multimodal::MultimodalUsageV1,
    u64,
)> {
    anyhow::ensure!(
        prepared.request_sha256() == request.request_digest(tenant)?
            && tariff.maximum_cost()? == reservation,
        "multimodal prepared identity or reservation differs"
    );
    let voyage =
        voyage_api::single_request::SingleRequestVoyage::new(api_key, &tariff.model, "rerank-3")?;
    let parts = prepared.parts();
    let inputs: Vec<_> = parts
        .iter()
        .map(|content| MultimodalInput { content })
        .collect();
    let response = voyage
        .embed_multimodal(&inputs, prepared.input_type())
        .await?;
    let (usage, cost) =
        tariff.confirm_request_usage(request, tenant, response.usage, reservation)?;
    Ok((response.vectors, usage, cost))
}

// ISO BMFF is also used by audio-only files, HEIF and other non-MP4
// formats. Require an MP4-compatible major brand and a video handler.
// This validates container structure, not decoded frames or codec support.
#[cfg(any(unix, windows))]
fn mp4_video_container(bytes: &[u8]) -> bool {
    fn boxes(mut bytes: &[u8], mut visit: impl FnMut(&[u8; 4], &[u8]) -> bool) -> bool {
        while !bytes.is_empty() {
            if bytes.len() < 8 {
                return false;
            }
            let size32 = u32::from_be_bytes(bytes[..4].try_into().expect("checked header"));
            let kind = bytes[4..8].try_into().expect("checked type");
            let (size, header) = match size32 {
                0 => (bytes.len(), 8),
                1 if bytes.len() >= 16 => {
                    let wide = u64::from_be_bytes(bytes[8..16].try_into().expect("checked size"));
                    let Ok(size) = usize::try_from(wide) else {
                        return false;
                    };
                    (size, 16)
                }
                1 => return false,
                size => (size as usize, 8),
            };
            if size < header || size > bytes.len() || !visit(kind, &bytes[header..size]) {
                return false;
            }
            bytes = &bytes[size..];
        }
        true
    }

    let mut mp4 = false;
    let mut video = false;
    let mut media_data = false;
    boxes(bytes, |kind, payload| match kind {
        b"ftyp" => {
            if mp4 || payload.len() < 8 || payload.len() % 4 != 0 {
                return false;
            }
            mp4 = matches!(
                &payload[..4],
                b"isom"
                    | b"iso2"
                    | b"iso3"
                    | b"iso4"
                    | b"iso5"
                    | b"iso6"
                    | b"iso7"
                    | b"iso8"
                    | b"iso9"
                    | b"mp41"
                    | b"mp42"
                    | b"avc1"
                    | b"dash"
                    | b"M4V "
            );
            mp4
        }
        b"mdat" => {
            media_data |= !payload.is_empty();
            true
        }
        b"moov" => boxes(payload, |kind, payload| {
            kind != b"trak"
                || boxes(payload, |kind, payload| {
                    kind != b"mdia"
                        || boxes(payload, |kind, payload| {
                            if kind == b"hdlr" {
                                if payload.len() < 12 {
                                    return false;
                                }
                                video |= &payload[8..12] == b"vide";
                            }
                            true
                        })
                })
        }),
        _ => true,
    }) && mp4
        && video
        && media_data
}

#[cfg(all(unix, test))]
mod tests {
    use super::*;

    use media_asset_store::media_content_hash as owner_content_hash;
    use media_asset_store::{materialize, MediaContentV1, MediaSourceV1};
    use std::fs::{self, DirBuilder};
    use std::os::unix::fs::DirBuilderExt;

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
    fn prepares_ordered_batch_from_exact_topic_assets() {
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
        let prepared = prepare_multimodal_batch(Some(&root), "tenant", &request).unwrap();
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
        assert!(prepare_multimodal_batch(Some(&root), "tenant", &foreign).is_err());
        assert!(prepare_multimodal_batch(Some(&root), "foreign", &request).is_err());
        let target = root.join(&manifest.storage_key);
        let mut changed = PNG.to_vec();
        *changed.last_mut().unwrap() ^= 1;
        fs::write(target, changed).unwrap();
        assert!(prepare_multimodal_batch(Some(&root), "tenant", &request).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rejects_unsupported_or_oversize_raster_before_transport() {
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
    fn exact_bytes_survive_materialized_media_encoding() {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let root = std::env::temp_dir().join(format!("media-owner-{}", uuid::Uuid::new_v4()));
        DirBuilder::new().mode(0o700).create(&root).unwrap();
        let manifest = materialize(&root, "tenant", "context", &inline(PNG)).unwrap();
        let prepared = prepare_materialized_media(&root, "tenant", "context", &manifest).unwrap();
        let voyage_api::multimodal::MultimodalPart::ImageBase64 { image_base64 } =
            prepared.as_part()
        else {
            panic!("expected image");
        };
        assert_eq!(
            STANDARD
                .decode(image_base64.strip_prefix("data:image/png;base64,").unwrap())
                .unwrap(),
            PNG
        );
        let mut changed = PNG.to_vec();
        *changed.last_mut().unwrap() ^= 1;
        fs::write(root.join(&manifest.storage_key), changed).unwrap();
        assert!(prepare_materialized_media(&root, "tenant", "context", &manifest).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    fn atom(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut bytes = ((payload.len() + 8) as u32).to_be_bytes().to_vec();
        bytes.extend(kind);
        bytes.extend(payload);
        bytes
    }

    fn bmff(brand: &[u8; 4], handler: &[u8; 4]) -> Vec<u8> {
        let mut ftyp = brand.to_vec();
        ftyp.extend([0; 4]);
        let mut hdlr = vec![0; 8];
        hdlr.extend(handler);
        let mut bytes = atom(b"ftyp", &ftyp);
        bytes.extend(atom(
            b"moov",
            &atom(b"trak", &atom(b"mdia", &atom(b"hdlr", &hdlr))),
        ));
        bytes.extend(atom(b"mdat", &[0x42]));
        bytes
    }

    #[test]
    fn distinguishes_video_container_from_generic_bmff() {
        let bytes = bmff(b"mp42", b"vide");
        assert!(mp4_video_container(&bytes));
        assert!(!mp4_video_container(&bmff(b"mp42", b"soun")));
        assert!(!mp4_video_container(&bmff(b"heic", b"vide")));
        assert!(!mp4_video_container(&bytes[..bytes.len() - 1]));
        assert!(!mp4_video_container(&bytes[..bytes.len() - 9]));
        let mut broken = bytes;
        broken[0..4].copy_from_slice(&7_u32.to_be_bytes());
        assert!(!mp4_video_container(&broken));
    }
}

#[cfg(test)]
mod portable_tests {
    use super::*;
    use truth_domain::knowledge_model::KnowledgeScopeV1;
    use truth_domain::vector_embedding_contract::{EmbeddingDimensionV1, EmbeddingModeV1};
    use truth_domain::vector_multimodal::{
        MultimodalItemV1, MultimodalModelV1, MultimodalProfileV1,
    };

    #[test]
    fn text_query_needs_no_media_root_or_provider() {
        let request = MultimodalRequestV1 {
            scope: KnowledgeScopeV1 {
                tenant_id: "tenant".into(),
                site_key: "catalog".into(),
                topic_key: "furniture".into(),
            },
            profile: MultimodalProfileV1 {
                model: MultimodalModelV1::VoyageMultimodal35,
                dimension: EmbeddingDimensionV1::D1024,
                mode: EmbeddingModeV1::Query,
            },
            items: vec![MultimodalItemV1 {
                key: "query".into(),
                content: vec![MultimodalContentV1::Text {
                    text: "oak table".into(),
                }],
            }],
        };
        let prepared = prepare_multimodal_batch(None, "tenant", &request).unwrap();
        assert_eq!(prepared.input_type(), Some(VoyageInputType::Query));
        assert_eq!(
            prepared.request_sha256(),
            request.request_digest("tenant").unwrap()
        );
        assert!(prepare_multimodal_batch(None, "foreign", &request).is_err());
    }
}
