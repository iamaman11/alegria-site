//! Bounded native image decoding, resizing and encoding in the existing store.
//! Originals remain immutable; no image bytes or file paths cross the catalogue.
use std::{io::Cursor, path::Path};

use image::{
    codecs::{
        jpeg::{JpegDecoder, JpegEncoder},
        png::PngDecoder,
        webp::{WebPDecoder, WebPEncoder},
    },
    imageops::FilterType,
    ColorType, DynamicImage, ExtendedColorType, ImageDecoder, ImageEncoder, ImageError, Limits,
};

use crate::{
    materialize, media_content_hash, read_manifest_bytes, ImageRenditionFormatV1,
    ImageRenditionRequestV1, ImageRenditionV1, MediaContentV1, MediaDimensionsV1, MediaFailureV1,
    MediaFormatV1, MediaSourceV1,
};

const MAX_INPUT_BYTES: usize = 32 * 1024 * 1024;
const MAX_INPUT_SIDE: u32 = 8192;
const MAX_INPUT_PIXELS: u64 = 16 * 1024 * 1024;
const MAX_DECODE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_OUTPUT_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageRenditionFailureV1 {
    Storage(MediaFailureV1),
    ResourceLimit,
    UnsupportedFormat,
    AnimatedImage,
    UnsupportedColorProfile,
    TransparentJpeg,
    DecodeFailed,
    EncodeFailed,
    ReadbackMismatch,
}

use ImageRenditionFailureV1 as Failure;

impl std::fmt::Display for ImageRenditionFailureV1 {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "image rendition: {self:?}")
    }
}

impl std::error::Error for ImageRenditionFailureV1 {}

impl From<MediaFailureV1> for ImageRenditionFailureV1 {
    fn from(error: MediaFailureV1) -> Self {
        Self::Storage(error)
    }
}

fn decode_error(error: ImageError) -> Failure {
    if matches!(error, ImageError::Limits(_)) {
        Failure::ResourceLimit
    } else {
        Failure::DecodeFailed
    }
}

fn limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_INPUT_SIDE);
    limits.max_image_height = Some(MAX_INPUT_SIDE);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    limits
}

fn check_dimensions(width: u32, height: u32) -> Result<(), Failure> {
    if width == 0
        || height == 0
        || width > MAX_INPUT_SIDE
        || height > MAX_INPUT_SIDE
        || u64::from(width) * u64::from(height) > MAX_INPUT_PIXELS
    {
        return Err(Failure::ResourceLimit);
    }
    Ok(())
}

struct Decoded {
    image: DynamicImage,
    icc_profile: Option<Vec<u8>>,
}

fn decode(
    mut decoder: impl ImageDecoder,
    observed: &MediaDimensionsV1,
) -> Result<Decoded, Failure> {
    let (width, height) = decoder.dimensions();
    check_dimensions(width, height)?;
    if width != observed.width || height != observed.height {
        return Err(Failure::ReadbackMismatch);
    }
    decoder.set_limits(limits()).map_err(decode_error)?;
    let color = decoder.color_type();
    if !matches!(
        color,
        ColorType::L8 | ColorType::La8 | ColorType::Rgb8 | ColorType::Rgba8
    ) {
        // A web rendition is an 8-bit image. Do not silently quantize HDR
        // or high-bit-depth source pixels.
        return Err(Failure::UnsupportedFormat);
    }
    let orientation = decoder.orientation().map_err(decode_error)?;
    let icc_profile = decoder.icc_profile().map_err(decode_error)?;
    if let Some(profile) = &icc_profile {
        // Only RGB ICC profiles can be copied to RGB/RGBA output. Other
        // profiles require a deliberate color-management conversion.
        if !matches!(color, ColorType::Rgb8 | ColorType::Rgba8)
            || profile.len() < 128
            || profile.get(16..20) != Some(b"RGB ")
        {
            return Err(Failure::UnsupportedColorProfile);
        }
    }
    let mut image = DynamicImage::from_decoder(decoder).map_err(decode_error)?;
    image.apply_orientation(orientation);
    Ok(Decoded { image, icc_profile })
}

fn decode_image(
    bytes: &[u8],
    format: MediaFormatV1,
    observed: &MediaDimensionsV1,
) -> Result<Decoded, Failure> {
    let cursor = Cursor::new(bytes);
    match format {
        MediaFormatV1::Png => {
            let decoder = PngDecoder::with_limits(cursor, limits()).map_err(decode_error)?;
            if decoder.is_apng().map_err(decode_error)? {
                return Err(Failure::AnimatedImage);
            }
            decode(decoder, observed)
        }
        MediaFormatV1::Jpeg => decode(JpegDecoder::new(cursor).map_err(decode_error)?, observed),
        MediaFormatV1::Webp => {
            let decoder = WebPDecoder::new(cursor).map_err(decode_error)?;
            if decoder.has_animation() {
                return Err(Failure::AnimatedImage);
            }
            decode(decoder, observed)
        }
        MediaFormatV1::Gif => Err(Failure::AnimatedImage),
        _ => Err(Failure::UnsupportedFormat),
    }
}

fn encode(
    image: DynamicImage,
    format: ImageRenditionFormatV1,
    icc_profile: Option<Vec<u8>>,
) -> Result<Vec<u8>, Failure> {
    let mut bytes = Vec::new();
    let width = image.width();
    let height = image.height();
    match format {
        ImageRenditionFormatV1::WebpLossless => {
            let pixels = image.into_rgba8();
            let mut encoder = WebPEncoder::new_lossless(&mut bytes);
            if let Some(profile) = icc_profile {
                encoder
                    .set_icc_profile(profile)
                    .map_err(|_| Failure::EncodeFailed)?;
            }
            encoder
                .write_image(pixels.as_raw(), width, height, ExtendedColorType::Rgba8)
                .map_err(|_| Failure::EncodeFailed)?;
        }
        ImageRenditionFormatV1::Jpeg { quality } => {
            if image.has_alpha() && image.to_rgba8().pixels().any(|pixel| pixel[3] != 255) {
                return Err(Failure::TransparentJpeg);
            }
            let pixels = image.into_rgb8();
            let mut encoder = JpegEncoder::new_with_quality(&mut bytes, quality);
            if let Some(profile) = icc_profile {
                encoder
                    .set_icc_profile(profile)
                    .map_err(|_| Failure::EncodeFailed)?;
            }
            encoder
                .write_image(pixels.as_raw(), width, height, ExtendedColorType::Rgb8)
                .map_err(|_| Failure::EncodeFailed)?;
        }
    }
    if bytes.is_empty() || bytes.len() > MAX_OUTPUT_BYTES {
        return Err(Failure::ResourceLimit);
    }
    Ok(bytes)
}

/// Bounded, process-local optimization after policy admission. Only store
/// manifests. No media bytes, authority decisions or licenses are cached.
pub fn reuse_or_render_variant(
    root: &Path,
    tenant: &str,
    request: &ImageRenditionRequestV1,
) -> Result<ImageRenditionV1, Failure> {
    use std::{collections::VecDeque, path::PathBuf, sync::Mutex};
    static RECENT: Mutex<VecDeque<(PathBuf, ImageRenditionV1)>> = Mutex::new(VecDeque::new());
    request.validate(tenant)?;
    let hit = RECENT.lock().ok().and_then(|recent| {
        recent
            .iter()
            .rev()
            .find(|(path, item)| path == root && &item.request == request)
            .map(|(_, item)| item.clone())
    });
    if let Some(item) = hit {
        let context = request.site.context();
        crate::verify_manifest(root, tenant, &context, &request.original)?;
        crate::verify_manifest(root, tenant, &context, &item.rendition)?;
        return Ok(item);
    }
    let item = render_image_rendition(root, tenant, request)?;
    if let Ok(mut recent) = RECENT.lock() {
        if recent.len() >= 64 {
            recent.pop_front();
        }
        recent.push_back((root.to_owned(), item.clone()));
    }
    Ok(item)
}

/// Uses the configured private root and authenticated tenant. The caller
/// supplies a typed source manifest, never a path. No network or provider
/// calls occur; the generated bytes use the existing immutable store.
pub fn render_image_rendition(
    root: &Path,
    tenant: &str,
    request: &ImageRenditionRequestV1,
) -> Result<ImageRenditionV1, Failure> {
    request.validate(tenant)?;
    let context = request.site.context();
    let inspection = &request.original.inspection;
    let observed = inspection
        .dimensions
        .as_ref()
        .ok_or(Failure::UnsupportedFormat)?;
    check_dimensions(observed.width, observed.height)?;
    let bytes = read_manifest_bytes(root, tenant, &context, &request.original, MAX_INPUT_BYTES)?;
    let Decoded { image, icc_profile } = decode_image(&bytes, inspection.format, observed)?;
    let oriented_original = MediaDimensionsV1 {
        width: image.width(),
        height: image.height(),
    };
    let image = if image.width() > request.max_width || image.height() > request.max_height {
        image.resize(request.max_width, request.max_height, FilterType::Lanczos3)
    } else {
        image
    };
    let size = MediaDimensionsV1 {
        width: image.width(),
        height: image.height(),
    };
    let bytes = encode(image, request.format, icc_profile)?;
    // The encoder must produce a fully decodable image before it may be
    // materialized. Header-only inspection is not the acceptance test.
    let verified = decode_image(&bytes, request.format.format(), &size)?;
    if verified.image.width() != size.width || verified.image.height() != size.height {
        return Err(Failure::ReadbackMismatch);
    }
    let source = MediaSourceV1 {
        content_hash: media_content_hash(&bytes),
        byte_length: bytes.len() as u64,
        content: MediaContentV1::Inline { bytes },
    };
    let rendition = materialize(root, tenant, &context, &source)?;
    if rendition.inspection.dimensions.as_ref() != Some(&size) {
        return Err(Failure::ReadbackMismatch);
    }
    let result = ImageRenditionV1 {
        request: request.clone(),
        oriented_original,
        rendition,
    };
    result.validate_identity(tenant)?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{codecs::png::PngEncoder, Rgba, RgbaImage};
    use media_asset_contracts::MediaSiteV1;
    use std::{fs, os::unix::fs::DirBuilderExt, path::PathBuf};

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let root =
                std::env::temp_dir().join(format!("media-rendition-{}", uuid::Uuid::new_v4()));
            fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
            Self(root)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn source(root: &Path, alpha: u8) -> (ImageRenditionRequestV1, Vec<u8>) {
        let site = MediaSiteV1 {
            tenant_id: "tenant".into(),
            site_key: "site".into(),
        };
        let pixels = RgbaImage::from_pixel(8, 4, Rgba([23, 120, 200, alpha]));
        let mut bytes = Vec::new();
        PngEncoder::new(&mut bytes)
            .write_image(pixels.as_raw(), 8, 4, ExtendedColorType::Rgba8)
            .unwrap();
        let original = materialize(
            root,
            "tenant",
            &site.context(),
            &MediaSourceV1 {
                content_hash: media_content_hash(&bytes),
                byte_length: bytes.len() as u64,
                content: MediaContentV1::Inline {
                    bytes: bytes.clone(),
                },
            },
        )
        .unwrap();
        let request = ImageRenditionRequestV1 {
            site,
            original,
            max_width: 4,
            max_height: 4,
            format: ImageRenditionFormatV1::WebpLossless,
        };
        (request, bytes)
    }

    #[test]
    fn repeated_transform_checks_both_files_and_tenant() {
        for damage_source in [false, true] {
            let root = Fixture::new();
            let (request, _) = source(&root.0, 255);
            let first = reuse_or_render_variant(&root.0, "tenant", &request).unwrap();
            assert_eq!(
                first,
                reuse_or_render_variant(&root.0, "tenant", &request).unwrap()
            );
            assert!(reuse_or_render_variant(&root.0, "other", &request).is_err());
            let corrupt = if damage_source {
                &request.original
            } else {
                &first.rendition
            };
            let path = root.0.join(&corrupt.storage_key);
            let mut bytes = fs::read(&path).unwrap();
            *bytes.last_mut().unwrap() ^= 1;
            fs::write(path, bytes).unwrap();
            assert!(reuse_or_render_variant(&root.0, "tenant", &request).is_err());
        }
    }

    #[test]
    fn native_webp_rendition_is_decodable_scoped_and_repeatable() {
        let root = Fixture::new();
        let (mut request, original_bytes) = source(&root.0, 100);
        let result = render_image_rendition(&root.0, "tenant", &request).unwrap();
        assert_eq!(
            result.rendition.inspection.dimensions,
            Some(MediaDimensionsV1 {
                width: 4,
                height: 2
            })
        );
        let bytes = read_manifest_bytes(
            &root.0,
            "tenant",
            &request.site.context(),
            &result.rendition,
            MAX_OUTPUT_BYTES,
        )
        .unwrap();
        let decoded = image::load_from_memory_with_format(&bytes, image::ImageFormat::WebP)
            .unwrap()
            .into_rgba8();
        assert_eq!(decoded.dimensions(), (4, 2));
        assert!(decoded.pixels().all(|pixel| pixel[3] == 100));
        assert_eq!(
            fs::read(root.0.join(&request.original.storage_key)).unwrap(),
            original_bytes
        );
        assert_eq!(
            render_image_rendition(&root.0, "tenant", &request).unwrap(),
            result
        );
        assert!(render_image_rendition(&root.0, "other", &request).is_err());
        request.max_width = 32;
        request.max_height = 32;
        assert_eq!(
            render_image_rendition(&root.0, "tenant", &request)
                .unwrap()
                .rendition
                .inspection
                .dimensions,
            Some(MediaDimensionsV1 {
                width: 8,
                height: 4
            })
        );
        request.format = ImageRenditionFormatV1::Jpeg { quality: 80 };
        assert_eq!(
            render_image_rendition(&root.0, "tenant", &request),
            Err(Failure::TransparentJpeg)
        );
    }

    #[test]
    fn native_jpeg_rendition_and_resource_denial() {
        let root = Fixture::new();
        let (mut request, _) = source(&root.0, 255);
        request.format = ImageRenditionFormatV1::Jpeg { quality: 80 };
        let result = render_image_rendition(&root.0, "tenant", &request).unwrap();
        assert_eq!(result.rendition.inspection.format, MediaFormatV1::Jpeg);
        assert_eq!(
            result.rendition.inspection.dimensions,
            Some(MediaDimensionsV1 {
                width: 4,
                height: 2
            })
        );
        request.max_width = 4097;
        assert!(render_image_rendition(&root.0, "tenant", &request).is_err());
        assert_eq!(check_dimensions(8192, 8192), Err(Failure::ResourceLimit));
        let malformed = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\0\0\0\0\0\0\0\0\0";
        assert!(decode_image(
            malformed,
            MediaFormatV1::Png,
            &MediaDimensionsV1 {
                width: 1,
                height: 1
            }
        )
        .is_err());
    }
}
