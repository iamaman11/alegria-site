//! Shared Voyage provider contract lives in its own narrowly compiled crate.
pub use voyage_api::*;

/// Build a provider part from a private, already materialized asset.
/// This is a local read/encoding adapter, not authorization to send,
/// a license decision, media decoding, or a new storage implementation.
#[cfg(unix)]
pub struct PreparedMaterializedMedia {
    data_url: String,
    kind: PreparedMediaKind,
}

#[cfg(unix)]
enum PreparedMediaKind {
    Image,
    Video,
}

#[cfg(unix)]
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

#[cfg(unix)]
pub fn prepare_materialized_media(
    root: &std::path::Path,
    tenant: &str,
    context: &str,
    manifest: &seo_steps::publishing_operations::media_asset::MediaManifestV1,
) -> Result<PreparedMaterializedMedia, seo_steps::publishing_operations::PublishingFailureV1> {
    let bytes = super::media_asset_adapter::read_manifest_bytes(
        root,
        tenant,
        context,
        manifest,
        voyage_api::multimodal::MAX_MEDIA_BYTES,
    )?;
    encode_verified_media(bytes, &manifest.inspection)
}

#[cfg(unix)]
fn encode_verified_media(
    bytes: Vec<u8>,
    inspection: &seo_steps::publishing_operations::media_asset::MediaInspectionV1,
) -> Result<PreparedMaterializedMedia, seo_steps::publishing_operations::PublishingFailureV1> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use seo_steps::publishing_operations::media_asset::{MediaFormatV1, MediaInspectionLevelV1};
    use seo_steps::publishing_operations::PublishingFailureV1 as Failure;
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
#[cfg(unix)]
pub struct PreparedMultimodalBatch {
    request_sha256: String,
    input_type: Option<VoyageInputType>,
    items: Vec<Vec<PreparedPart>>,
}

#[cfg(unix)]
enum PreparedPart {
    Text(String),
    Media(PreparedMaterializedMedia),
}

#[cfg(unix)]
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
#[cfg(unix)]
pub fn prepare_multimodal_batch(
    root: &std::path::Path,
    tenant: &str,
    request: &truth_domain::vector_multimodal::MultimodalRequestV1,
) -> Result<PreparedMultimodalBatch, seo_steps::publishing_operations::PublishingFailureV1> {
    use seo_steps::publishing_operations::media_asset::{
        MediaContentV1, MediaFormatV1, MediaSourceV1,
    };
    use seo_steps::publishing_operations::PublishingFailureV1 as Failure;
    use truth_domain::site_scope::TopicContextIdentity;
    use truth_domain::vector_embedding_contract::{EmbeddingFailureV1, EmbeddingModeV1};
    use truth_domain::vector_multimodal::{MultimodalContentV1, MultimodalMediaFormatV1};

    let request_sha256 = request
        .request_digest(tenant)
        .map_err(|error| match error {
            EmbeddingFailureV1::BudgetExceeded => Failure::InputTooLarge,
            EmbeddingFailureV1::InvalidScope => Failure::IdentityMismatch,
            _ => Failure::InvalidInput,
        })?;
    let context = TopicContextIdentity::new(&request.scope.site_key, &request.scope.topic_key)
        .map_err(|_| Failure::IdentityMismatch)?;
    let mut items = Vec::with_capacity(request.items.len());
    for item in &request.items {
        let mut parts = Vec::with_capacity(item.content.len());
        for part in &item.content {
            parts.push(match part {
                MultimodalContentV1::Text { text } => PreparedPart::Text(text.clone()),
                MultimodalContentV1::Media { asset } => {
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
                    let (bytes, inspection) = super::media_asset_adapter::read_addressed_media(
                        root,
                        tenant,
                        context.context_key(),
                        &source,
                        format,
                        voyage_api::multimodal::MAX_MEDIA_BYTES,
                    )?;
                    PreparedPart::Media(encode_verified_media(bytes, &inspection)?)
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

// ISO BMFF is also used by audio-only files, HEIF and other non-MP4
// formats. Require an MP4-compatible major brand and a video handler.
// This validates container structure, not decoded frames or codec support.
#[cfg(unix)]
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
