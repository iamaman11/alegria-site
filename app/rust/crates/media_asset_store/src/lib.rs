//! Shared private content-addressed media store. Domain DTOs remain owned
//! by editorial_core. File access is explicit and platform-specific.
pub use editorial_core::media_asset::{
    MediaContentV1, MediaDimensionsV1, MediaFormatV1, MediaInspectionLevelV1, MediaInspectionV1,
    MediaManifestV1, MediaSourceV1,
};
pub use editorial_core::publishing_contracts::PublishingFailureV1;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::{inspect, materialize, read_addressed_media, read_manifest_bytes, verify_manifest};
