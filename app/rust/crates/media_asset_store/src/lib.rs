//! Shared private content-addressed media store. Domain DTOs have no I/O
//! or dependency on either the publishing or vector owner.
pub use media_asset_contracts::{
    media_content_hash, ImageRenditionFormatV1, ImageRenditionRequestV1, ImageRenditionV1,
    MediaContentV1, MediaDimensionsV1, MediaFailureV1, MediaFormatV1, MediaInspectionLevelV1,
    MediaInspectionV1, MediaManifestV1, MediaSourceV1,
};

#[cfg(unix)]
mod image_rendition;
#[cfg(any(unix, windows))]
mod store;
#[cfg(unix)]
pub use image_rendition::{
    render_image_rendition, reuse_or_render_variant, ImageRenditionFailureV1,
};
#[cfg(windows)]
mod windows;
#[cfg(unix)]
pub use store::materialize;
#[cfg(any(unix, windows))]
pub use store::{inspect, read_addressed_media, read_manifest_bytes, verify_manifest};
