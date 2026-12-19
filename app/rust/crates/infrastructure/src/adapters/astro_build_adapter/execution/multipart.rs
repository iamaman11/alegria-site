//! Part boundaries never become navigation boundaries. The native builder
//! sees one validated site and the ledger contains only its compact receipt.
use super::*;
use pinned::{BuildReceipt, PreviewReceipt, PreviewRequest, SnapshotRef};

pub(super) const MAX_PINNED_BYTES: usize = 256 * 1024 * 1024;
type Files = BTreeMap<String, AstroFileObservationV1>;

fn ensure_current(pin: &SnapshotRef, tenant: &str) -> Result<(), F> {
    pin.validate()?;
    if !pin.scope.valid_for(tenant) {
        return Err(F::AuthorityMissing);
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| F::StorageUnavailable)?;
    if now.as_secs() >= pin.expires_at_utc_seconds as u64 {
        return Err(F::StaleRelease);
    }
    Ok(())
}
fn summarize(
    pin: &SnapshotRef,
    snapshot_hash: String,
    files: &Files,
) -> Result<(BuildReceipt, Vec<u8>), F> {
    let bytes =
        serde_json::to_vec(&(pin, &snapshot_hash, files)).map_err(|_| F::ContentMismatch)?;
    if bytes.len() > MAX_PINNED_BYTES {
        return Err(F::InputTooLarge);
    }
    let count = u32::try_from(files.len()).map_err(|_| F::InputTooLarge)?;
    // The staging marker is never a Cloudflare asset. Public-mode additions
    // such as sitemaps must be counted again by release admission.
    let assets = count.checked_sub(1).ok_or(F::ReadbackMismatch)?;
    Ok((
        BuildReceipt {
            progress: None,
            snapshot: pin.clone(),
            snapshot_hash,
            manifest_hash: digest(&bytes),
            file_count: count,
            total_bytes: files.values().map(|f| f.byte_length).sum(),
            largest_file_bytes: files
                .values()
                .map(|f| f.byte_length)
                .max()
                .unwrap_or_default(),
            files_over_25_mib: files
                .values()
                .filter(|f| f.byte_length > 25 * 1024 * 1024)
                .count() as u32,
            excess_free_files: assets.saturating_sub(20_000),
            excess_paid_files: assets.saturating_sub(100_000),
        },
        bytes,
    ))
}

pub async fn build_pinned(
    pool: &PgPool,
    tenant: &str,
    pin: &SnapshotRef,
    work: &Path,
    root: &Path,
    builder: &InstalledAstroBuilder,
) -> Result<BuildReceipt, F> {
    ensure_current(pin, tenant)?;
    if builder.source_sha != pin.builder_source_sha
        || !valid_sha(&builder.source_sha)
        || !builder.node.is_absolute()
        || !builder.entrypoint.is_absolute()
    {
        return Err(F::IdentityMismatch);
    }
    let parts = sqlx::query_as::<_, (i32, Vec<u8>)>(
        "SELECT p.position,p.payload FROM pipeline.astro_snapshots_v1 s
         JOIN pipeline.astro_snapshot_parts_v1 p USING(snapshot_key)
         WHERE s.snapshot_key=$1 AND s.tenant_id=$2 AND s.site_context=$3
           AND s.receipt=$4 AND s.expires_at>clock_timestamp() ORDER BY p.position",
    )
    .bind(&pin.snapshot_key)
    .bind(tenant)
    .bind(format!("site|{}", pin.scope.site_key))
    .bind(Json(pin))
    .fetch_all(pool)
    .await
    .map_err(|_| F::StorageUnavailable)?;
    let parts = parts
        .into_iter()
        .map(|(position, bytes)| {
            Ok::<_, F>(pinned::SnapshotPart {
                position,
                sha256: Sha256::digest(&bytes).into(),
                snapshot: serde_json::from_slice(&bytes).map_err(|_| F::ContentMismatch)?,
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let snapshot = pin.assemble(tenant, parts)?;
    let (hash, files, progress) = tokio::time::timeout(
        Duration::from_secs(120),
        selective::render(pool, pin, &snapshot, work, root, builder),
    )
    .await
    .map_err(|_| F::StorageUnavailable)??;
    ensure_current(pin, tenant)?;
    let (mut receipt, manifest) = summarize(pin, hash, &files)?;
    receipt.progress = Some(progress);
    write_new(&work.join("manifest.json"), &manifest)?;
    Ok(receipt)
}

fn reopen(
    work: &Path,
    tenant: &str,
    receipt: &BuildReceipt,
) -> Result<(AstroSiteSnapshotV1, Files), F> {
    ensure_current(&receipt.snapshot, tenant)?;
    let staging = fs::symlink_metadata(work).map_err(|_| F::ReadbackMismatch)?;
    if !staging.is_dir() || staging.mode() & 0o077 != 0 {
        return Err(F::ReadbackMismatch);
    }
    let bytes = regular_bytes(&work.join("snapshot.json"), MAX_PINNED_BYTES as u64)?;
    if digest(&bytes) != receipt.snapshot_hash {
        return Err(F::ReadbackMismatch);
    }
    let snapshot: AstroSiteSnapshotV1 =
        serde_json::from_slice(&bytes).map_err(|_| F::ReadbackMismatch)?;
    if snapshot.design.scope != receipt.snapshot.scope
        || snapshot.design.summary.revision != receipt.snapshot.design_revision
        || snapshot.pages.len() != receipt.snapshot.pages as usize
        || snapshot.validate(tenant).is_err()
    {
        return Err(F::IdentityMismatch);
    }
    let files = observe_output(&work.join("output"), tenant, &snapshot, Profile::Pinned)?;
    let (mut actual, manifest) =
        summarize(&receipt.snapshot, receipt.snapshot_hash.clone(), &files)?;
    if let Some(stats) = &receipt.progress {
        if u64::from(stats.rendered) + u64::from(stats.reused) + u64::from(stats.resumed)
            != u64::from(receipt.snapshot.pages)
        {
            return Err(F::ReadbackMismatch);
        }
        actual.progress = Some(stats.clone());
    }
    if &actual != receipt
        || regular_bytes(&work.join("manifest.json"), MAX_PINNED_BYTES as u64)? != manifest
    {
        return Err(F::ReadbackMismatch);
    }
    Ok((snapshot, files))
}
pub fn verify_pinned(work: &Path, tenant: &str, receipt: &BuildReceipt) -> Result<(), F> {
    reopen(work, tenant, receipt).map(|_| ())
}
pub fn read_pinned(
    work: &Path,
    tenant: &str,
    request: &PreviewRequest,
    receipt: &BuildReceipt,
    plan: Option<&seo_steps::publishing_operations::astro_snapshot::audit::PreviewPlan>,
) -> Result<(PreviewReceipt, Option<VerifiedPrivateBrowserPage>), F> {
    request.validate()?;
    if request.page.scope != receipt.snapshot.scope
        || request.page.snapshot_hash != receipt.snapshot_hash
        || request.manifest_hash != receipt.manifest_hash
    {
        return Err(F::IdentityMismatch);
    }
    let (snapshot, files) = reopen(work, tenant, receipt)?;
    let page = read_page_bytes(work, &snapshot, &request.page, &files)?;
    let html = regular_bytes(
        &work.join("output").join(page_file(&page.url_path)),
        MAX_ASSET_BYTES as u64,
    )?;
    if digest(&html) != page.content_hash {
        return Err(F::ReadbackMismatch);
    }
    let browser = if request.observe_browser {
        let first = read_page_bytes(work, &snapshot, &request.browser_request().page, &files)?;
        Some(browser_bytes(work, first, &files)?)
    } else {
        None
    };
    let html = std::str::from_utf8(&html).map_err(|_| F::ContentMismatch)?;
    let mut preview = PreviewReceipt::from_html(request.clone(), page, html)?;
    if let Some(plan) = plan {
        preview.audit = Some(plan.inspect(
            &snapshot,
            &files,
            &preview,
            receipt.snapshot.plan_revision,
            html,
            |path| {
                let file = page_file(path);
                let observed = files.get(&file).ok_or(F::ReadbackMismatch)?;
                let bytes = regular_bytes(&work.join("output").join(file), MAX_ASSET_BYTES as u64)?;
                if digest(&bytes) != observed.content_hash {
                    return Err(F::ReadbackMismatch);
                }
                String::from_utf8(bytes).map_err(|_| F::ContentMismatch)
            },
        )?);
    }
    ensure_current(&receipt.snapshot, tenant)?;
    Ok((preview, browser))
}

#[cfg(test)]
mod tests {
    use super::*;
    use seo_steps::publishing_operations::SiteDesignScopeV1;

    #[test]
    fn private_counts_exclude_only_the_marker_from_plan_estimates() {
        let pin = SnapshotRef {
            base_delivery_key: None,
            scope: SiteDesignScopeV1 {
                site_key: "shop".into(),
                tenant_id: "tenant".into(),
            },
            plan_revision: 1,
            design_revision: 1,
            snapshot_key: "a".repeat(64),
            parts_sha256: "b".repeat(64),
            pages: 100_000,
            parts: 196,
            expires_at_utc_seconds: 1,
            astro_version: BUILDER_VERSION.into(),
            builder_source_sha: "c".repeat(40),
        };
        assert_eq!(ensure_current(&pin, "tenant"), Err(F::StaleRelease));
        let asset = AstroFileObservationV1 {
            byte_length: 1,
            content_hash: "d".repeat(64),
        };
        let mut files = Files::from([("_alegria-private-preview".into(), asset.clone())]);
        for i in 1..=100_001 {
            files.insert(format!("model-{i}/index.html"), asset.clone());
            if matches!(i, 20_000 | 20_001 | 100_000 | 100_001) {
                let (result, _) = summarize(&pin, "e".repeat(64), &files).unwrap();
                assert_eq!(result.file_count, i + 1);
                assert_eq!(result.excess_free_files, i.saturating_sub(20_000));
                assert_eq!(result.excess_paid_files, u32::from(i > 100_000));
            }
        }
        let mut files = Files::from([("_alegria-private-preview".into(), asset.clone())]);
        for len in [25 * 1024 * 1024, 25 * 1024 * 1024 + 1] {
            files.insert(
                format!("image-{len}.jpg"),
                AstroFileObservationV1 {
                    byte_length: len,
                    ..asset.clone()
                },
            );
        }
        let (result, _) = summarize(&pin, "e".repeat(64), &files).unwrap();
        assert_eq!(result.files_over_25_mib, 1);
    }
}
