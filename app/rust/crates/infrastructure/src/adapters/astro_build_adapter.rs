//! Private physical Astro build preparation. The existing publication owner
//! owns the work directory and the media store; this adapter grants no effect.
use std::{
    fs::{self, DirBuilder, OpenOptions},
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

use seo_steps::publishing_operations::{
    astro_snapshot::AstroSiteSnapshotV1, PublishingFailureV1 as F,
};

const MAX_ASSET_BYTES: usize = 32 * 1024 * 1024;
const MAX_TOTAL_ASSET_BYTES: usize = 256 * 1024 * 1024;
const MAX_SNAPSHOT_BYTES: usize = 16 * 1024 * 1024;

/// All paths are owner-created, not request parameters. The work directory
/// is an isolated private staging area, not the public release root.
#[derive(Debug)]
pub struct PreparedAstroBuild {
    pub snapshot_path: PathBuf,
    pub asset_root: PathBuf,
    pub output_path: PathBuf,
}

fn private_dir(path: &Path) -> Result<(), F> {
    DirBuilder::new()
        .mode(0o700)
        .create(path)
        .map_err(|_| F::StorageUnavailable)
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<(), F> {
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)
        .map_err(|_| F::StorageUnavailable)?;
    file.write_all(bytes).map_err(|_| F::StorageUnavailable)
}

/// Stage precisely the selected bytes after independent storage verification.
/// Never stage unreferenced originals, private receipts, or arbitrary paths.
/// The caller creates a new private work directory; partial preparation is
/// not a candidate and must never be exposed to the delivery adapter.
pub fn prepare_private_build(
    work: &Path,
    media_root: &Path,
    tenant: &str,
    snapshot: &AstroSiteSnapshotV1,
) -> Result<PreparedAstroBuild, F> {
    if !work.is_absolute() || !media_root.is_absolute() {
        return Err(F::InvalidPath);
    }
    let manifests = snapshot
        .selected_manifests(tenant)
        .map_err(|_| F::IdentityMismatch)?;
    let snapshot_bytes = serde_json::to_vec(snapshot).map_err(|_| F::InvalidInput)?;
    if snapshot_bytes.len() > MAX_SNAPSHOT_BYTES {
        return Err(F::InputTooLarge);
    }
    let total = manifests.values().try_fold(0usize, |total, manifest| {
        let length = usize::try_from(manifest.inspection.byte_length)
            .map_err(|_| F::InputTooLarge)?;
        if length > MAX_ASSET_BYTES {
            return Err(F::InputTooLarge);
        }
        total.checked_add(length).ok_or(F::InputTooLarge)
    })?;
    if total > MAX_TOTAL_ASSET_BYTES {
        return Err(F::InputTooLarge);
    }
    private_dir(work)?;
    let snapshot_path = work.join("snapshot.json");
    let asset_root = work.join("assets");
    private_dir(&asset_root)?;
    let namespace = asset_root.join("_alegria");
    private_dir(&namespace)?;
    private_dir(&namespace.join("media"))?;
    let context = format!("site|{}", snapshot.design.scope.site_key);
    for (name, manifest) in manifests {
        let bytes = media_asset_store::read_manifest_bytes(
            media_root,
            tenant,
            &context,
            manifest,
            MAX_ASSET_BYTES,
        )
        .map_err(F::from)?;
        write_new(&asset_root.join(name), &bytes)?;
    }
    write_new(&snapshot_path, &snapshot_bytes)?;
    Ok(PreparedAstroBuild {
        snapshot_path,
        asset_root,
        output_path: work.join("output"),
    })
}
