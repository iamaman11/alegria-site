//! Shared private content-addressed media store. Domain DTOs have no I/O
//! or dependency on either the publishing or vector owner.
pub use media_asset_contracts::{
    media_content_hash, MediaContentV1, MediaDimensionsV1, MediaFailureV1, MediaFormatV1,
    MediaInspectionLevelV1, MediaInspectionV1, MediaManifestV1, MediaSourceV1,
};

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::{inspect, materialize, read_addressed_media, read_manifest_bytes, verify_manifest};
