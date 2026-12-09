//! Exact typed wire format for the active multimodal endpoint.
//! The admitted owner must bind media bytes, scope and monetary reservation.
//! This adapter never fetches a remote media URL or retries a provider call.
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};

use super::{decode_multimodal_response, VoyageInputType};

pub(crate) const ENDPOINT: &str = "https://api.voyageai.com/v1/multimodalembeddings";
pub const MODEL: &str = "voyage-multimodal-3.5";
pub const DIMENSION: usize = 1024;
const MAX_INPUTS: usize = 16;
const MAX_PARTS: usize = 128;
// Provider media limit: conservative decimal 20 MB, before base64 encoding.
pub const MAX_MEDIA_BYTES: usize = 20_000_000;
pub const MAX_IMAGE_PIXELS: u64 = 16_000_000;
// Bound one transport allocation; this is not silent input truncation.
const MAX_BODY_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_TOTAL_TOKENS: u64 = 320_000;

#[derive(Clone, Copy, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MultimodalPart<'a> {
    Text { text: &'a str },
    ImageBase64 { image_base64: &'a str },
    VideoBase64 { video_base64: &'a str },
}

#[derive(Clone, Copy, Serialize)]
pub struct MultimodalInput<'a> {
    pub content: &'a [MultimodalPart<'a>],
}

#[derive(Serialize)]
struct Request<'a> {
    inputs: &'a [MultimodalInput<'a>],
    model: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    input_type: Option<&'static str>,
    truncation: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MultimodalUsage {
    pub text_tokens: u64,
    pub image_pixels: u64,
    pub video_pixels: u64,
    pub total_tokens: u64,
}

pub struct MeteredMultimodalEmbeddings {
    pub vectors: Vec<Vec<f32>>,
    pub usage: MultimodalUsage,
}

#[derive(Default)]
struct Modalities {
    text: bool,
    image: bool,
    video: bool,
}

// Check data URL syntax and decoded length without copying media.
// The actual decoded format, digest, dimensions and provenance belong
// to the media owner, not to this transport syntax check.
fn valid_data_url(value: &str, prefixes: &[&str]) -> bool {
    let Some(encoded) = prefixes
        .iter()
        .find_map(|&prefix| value.strip_prefix(prefix))
    else {
        return false;
    };
    let padding = encoded.len() - encoded.trim_end_matches('=').len();
    if encoded.is_empty() || encoded.len() % 4 != 0 || padding > 2 {
        return false;
    }
    let bytes = encoded.as_bytes();
    if !bytes[..bytes.len() - padding]
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
    {
        return false;
    }
    let decoded = encoded.len() / 4 * 3 - padding;
    decoded > 0 && decoded <= MAX_MEDIA_BYTES
}

fn validate(inputs: &[MultimodalInput<'_>]) -> Result<Modalities> {
    ensure!(
        (1..=MAX_INPUTS).contains(&inputs.len()),
        "Voyage invalid multimodal batch"
    );
    let mut parts = 0usize;
    let mut bytes = 0usize;
    let mut modalities = Modalities::default();
    for input in inputs {
        ensure!(!input.content.is_empty(), "Voyage empty multimodal input");
        parts = parts.saturating_add(input.content.len());
        ensure!(parts <= MAX_PARTS, "Voyage multimodal part bound exceeded");
        for part in input.content {
            let size = match part {
                MultimodalPart::Text { text } => {
                    ensure!(!text.trim().is_empty(), "Voyage empty multimodal text");
                    modalities.text = true;
                    text.len()
                }
                MultimodalPart::ImageBase64 { image_base64 } => {
                    ensure!(
                        valid_data_url(
                            image_base64,
                            &[
                                "data:image/png;base64,",
                                "data:image/jpeg;base64,",
                                "data:image/webp;base64,",
                                "data:image/gif;base64,",
                            ],
                        ),
                        "Voyage invalid image data URL"
                    );
                    modalities.image = true;
                    image_base64.len()
                }
                MultimodalPart::VideoBase64 { video_base64 } => {
                    ensure!(
                        valid_data_url(video_base64, &["data:video/mp4;base64,"]),
                        "Voyage invalid video data URL"
                    );
                    modalities.video = true;
                    video_base64.len()
                }
            };
            bytes = bytes.saturating_add(size);
            ensure!(
                bytes <= MAX_BODY_BYTES,
                "Voyage multimodal byte bound exceeded"
            );
        }
    }
    Ok(modalities)
}

pub(crate) fn prepare_body(
    model: &str,
    inputs: &[MultimodalInput<'_>],
    input_type: Option<VoyageInputType>,
) -> Result<Vec<u8>> {
    ensure!(model == MODEL, "Voyage invalid multimodal model");
    validate(inputs)?;
    // The documented REST wire uses float vectors and the default
    // dimension. Do not silently substitute another model or dimension.
    let bytes = serde_json::to_vec(&Request {
        inputs,
        model: MODEL,
        input_type: input_type.map(VoyageInputType::as_str),
        truncation: false,
    })?;
    ensure!(
        bytes.len() <= MAX_BODY_BYTES,
        "Voyage multimodal encoded byte bound exceeded"
    );
    Ok(bytes)
}

pub(crate) fn decode_response(
    bytes: &[u8],
    inputs: &[MultimodalInput<'_>],
) -> Result<MeteredMultimodalEmbeddings> {
    let modalities = validate(inputs)?;
    let (model, vectors, usage) = decode_multimodal_response(bytes, inputs.len())?;
    ensure!(
        model == MODEL
            && (1..=MAX_TOTAL_TOKENS).contains(&usage.total_tokens)
            && usage.text_tokens <= usage.total_tokens
            && (usage.text_tokens > 0) == modalities.text
            && (usage.image_pixels > 0) == modalities.image
            && (usage.video_pixels > 0) == modalities.video,
        "Voyage multimodal model or usage differs"
    );
    Ok(MeteredMultimodalEmbeddings { vectors, usage })
}
