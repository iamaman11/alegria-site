//! Publication maps the shared physical-store failure into its own wire DTO.
use std::path::Path;

use media_asset_store::{MediaInspectionV1, MediaManifestV1, MediaSourceV1};
use seo_steps::publishing_operations::PublishingFailureV1 as Failure;

pub(super) fn inspect(
    root: &Path,
    tenant: &str,
    context: &str,
    source: &MediaSourceV1,
) -> Result<MediaInspectionV1, Failure> {
    Ok(media_asset_store::inspect(root, tenant, context, source)?)
}

pub(super) fn materialize(
    root: &Path,
    tenant: &str,
    context: &str,
    source: &MediaSourceV1,
) -> Result<MediaManifestV1, Failure> {
    Ok(media_asset_store::materialize(
        root, tenant, context, source,
    )?)
}

pub(super) fn verify_manifest(
    root: &Path,
    tenant: &str,
    context: &str,
    manifest: &MediaManifestV1,
) -> Result<(), Failure> {
    Ok(media_asset_store::verify_manifest(
        root, tenant, context, manifest,
    )?)
}
