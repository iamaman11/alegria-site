//! Only the owner writes checkpoints. Partial work never becomes a preview.
//! A new dispatch can recover verified pages for the same snapshot. Across
//! snapshots, only confirmed builds with matching dependencies are eligible.
use super::*;
use pinned::{BuildProgress, SnapshotRef};
use seo_steps::publishing_operations::astro_snapshot::AstroPageSnapshotV1;

const BATCH: usize = 256;
type Files = BTreeMap<String, AstroFileObservationV1>;

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Dependency {
    path: String,
    input: String,
}

struct Source {
    dispatch: String,
    hash: String,
    partial: bool,
}

async fn sources(
    pool: &PgPool,
    pin: &SnapshotRef,
    keys: &[Dependency],
) -> Result<BTreeMap<String, Source>, F> {
    let rows=sqlx::query_as::<_,(String,String,String,bool)>(
        "SELECT DISTINCT ON (dependency) dependency, dispatch_key, content_hash, confirmed_at IS NULL
         FROM pipeline.astro_render_sources_v1
         WHERE tenant_id=$1 AND site_context=$2 AND builder=$3 AND dependency=ANY($4)
           AND (confirmed_at IS NOT NULL OR snapshot_key=$5)
         ORDER BY dependency,(snapshot_key=$5) DESC,confirmed_at DESC NULLS LAST,dispatch_key")
        .bind(&pin.scope.tenant_id).bind(format!("site|{}",pin.scope.site_key))
        .bind(&pin.builder_source_sha).bind(keys.iter().map(|d|d.input.as_str()).collect::<Vec<_>>())
        .bind(&pin.snapshot_key).fetch_all(pool).await.map_err(|_|F::StorageUnavailable)?;
    Ok(rows
        .into_iter()
        .map(|(key, dispatch, hash, partial)| {
            (
                key,
                Source {
                    dispatch,
                    hash,
                    partial,
                },
            )
        })
        .collect())
}

fn verified_html(
    path: &Path,
    hash: &str,
    snapshot: &AstroSiteSnapshotV1,
    page: &AstroPageSnapshotV1,
) -> Result<Vec<u8>, F> {
    if fs::canonicalize(path).map_err(|_| F::ReadbackMismatch)? != path {
        return Err(F::ReadbackMismatch);
    }
    let bytes = regular_bytes(path, MAX_ASSET_BYTES as u64)?;
    if digest(&bytes) != hash {
        return Err(F::ReadbackMismatch);
    }
    check_astro_page(
        snapshot,
        page,
        std::str::from_utf8(&bytes).map_err(|_| F::ContentMismatch)?,
        None,
    )?;
    Ok(bytes)
}

fn copy_into(dest: &Path, bytes: &[u8], total: &mut u64) -> Result<(), F> {
    *total = total
        .checked_add(bytes.len() as u64)
        .filter(|n| *n <= MAX_OUTPUT_BYTES)
        .ok_or(F::InputTooLarge)?;
    let parent = dest.parent().ok_or(F::InvalidPath)?;
    DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(parent)
        .map_err(|_| F::StorageUnavailable)?;
    if fs::canonicalize(parent).map_err(|_| F::InvalidPath)? != parent {
        return Err(F::InvalidPath);
    }
    write_new(dest, bytes)
}

async fn checkpoint(
    pool: &PgPool,
    pin: &SnapshotRef,
    dispatch: &str,
    proofs: Vec<(&str, String)>,
) -> Result<(), F> {
    if proofs.is_empty() {
        return Ok(());
    }
    let (keys, hashes): (Vec<_>, Vec<_>) = proofs.into_iter().unzip();
    sqlx::query("INSERT INTO pipeline.astro_render_pages_v1(snapshot_key,dispatch_key,dependency,content_hash)
        SELECT $1,$2,* FROM unnest($3::text[],$4::text[])")
        .bind(&pin.snapshot_key).bind(dispatch).bind(keys).bind(hashes)
        .execute(pool).await.map_err(|_|F::StorageUnavailable)?;
    Ok(())
}

pub(super) async fn render(
    pool: &PgPool,
    pin: &SnapshotRef,
    snapshot: &AstroSiteSnapshotV1,
    work: &Path,
    root: &Path,
    builder: &InstalledAstroBuilder,
) -> Result<(String, Files, BuildProgress), F> {
    let dispatch = work
        .file_name()
        .and_then(|v| v.to_str())
        .and_then(|s| s.strip_prefix("astro-private-"))
        .ok_or(F::InvalidPath)?;
    if private_work(root, dispatch)? != work {
        return Err(F::InvalidPath);
    }
    let tenant = &pin.scope.tenant_id;
    let mut paths = stage_snapshot(work, root, tenant, snapshot, multipart::MAX_PINNED_BYTES)?;
    let hash = digest(&regular_bytes(
        &paths.snapshot_path,
        multipart::MAX_PINNED_BYTES as u64,
    )?);
    let plan = work.join("dependencies.json");
    run_builder(
        builder,
        &paths,
        work,
        Profile::Pinned,
        BuilderStep::Dependencies(&plan),
    )
    .await?;
    let keys: Vec<Dependency> =
        serde_json::from_slice(&regular_bytes(&plan, multipart::MAX_PINNED_BYTES as u64)?)
            .map_err(|_| F::ContentMismatch)?;
    if keys.len() != snapshot.pages.len()
        || keys.iter().zip(&snapshot.pages).any(|(d, p)| {
            d.path != p.url_path
                || d.input.len() != 64
                || !d
                    .input
                    .bytes()
                    .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
        })
    {
        return Err(F::IdentityMismatch);
    }
    let cached = sources(pool, pin, &keys).await?;
    let output = paths.output_path.clone();
    private_dir(&output)?;
    let mut stats = BuildProgress {
        rendered: 0,
        reused: 0,
        resumed: 0,
    };
    let mut total = 0;
    let mut dirty = Vec::new();
    let mut reused = Vec::new();
    let mut expected = BTreeMap::new();
    for (page, key) in snapshot.pages.iter().zip(&keys) {
        let name = page_file(&page.url_path);
        if let Some(source) = cached.get(&key.input) {
            let from = private_work(root, &source.dispatch)?
                .join("output")
                .join(&name);
            // Damage or eviction is a cache miss, never evidence of success.
            if let Ok(bytes) = verified_html(&from, &source.hash, snapshot, page) {
                copy_into(&output.join(&name), &bytes, &mut total)?;
                if source.partial {
                    stats.resumed += 1;
                } else {
                    stats.reused += 1;
                }
                expected.insert(name, source.hash.clone());
                reused.push((key.input.as_str(), source.hash.clone()));
                continue;
            }
        }
        dirty.push((page, key));
    }
    // Even an all-hit build regenerates robots, CSS and verified media.
    let mut shared = None;
    for start in (0..dirty.len().max(1)).step_by(BATCH) {
        let batch = &dirty[start..dirty.len().min(start + BATCH)];
        let directory = work.join(format!("batch-{start}"));
        private_dir(&directory)?;
        let selection = directory.join("pages.json");
        write_new(
            &selection,
            &serde_json::to_vec(&batch.iter().map(|(_, key)| key).collect::<Vec<_>>())
                .map_err(|_| F::InvalidInput)?,
        )?;
        paths.output_path = directory.join("site");
        run_builder(
            builder,
            &paths,
            &directory,
            Profile::Pinned,
            BuilderStep::Batch(&selection),
        )
        .await?;
        let mut files = inventory(&paths.output_path, Profile::Pinned)?;
        let mut proofs = Vec::new();
        for &(page, key) in batch {
            let name = page_file(&page.url_path);
            let record = files.remove(&name).ok_or(F::ReadbackMismatch)?;
            let bytes = verified_html(
                &paths.output_path.join(&name),
                &record.content_hash,
                snapshot,
                page,
            )?;
            copy_into(&output.join(&name), &bytes, &mut total)?;
            expected.insert(name, record.content_hash.clone());
            proofs.push((key.input.as_str(), record.content_hash));
            stats.rendered += 1;
        }
        if files.keys().any(|name| name.ends_with(".html")) {
            return Err(F::ReadbackMismatch);
        }
        if let Some(first) = &shared {
            if first != &files {
                return Err(F::ReadbackMismatch);
            }
        } else {
            for name in files.keys() {
                let bytes = regular_bytes(&paths.output_path.join(name), MAX_ASSET_BYTES as u64)?;
                copy_into(&output.join(name), &bytes, &mut total)?;
            }
            shared = Some(files);
        }
        checkpoint(pool, pin, dispatch, proofs).await?;
        fs::remove_dir_all(&paths.output_path).map_err(|_| F::StorageUnavailable)?;
    }
    let files = observe_output(&output, tenant, snapshot, Profile::Pinned)?;
    if expected
        .iter()
        .any(|(name, hash)| files.get(name).map(|file| &file.content_hash) != Some(hash))
    {
        return Err(F::ReadbackMismatch);
    }
    checkpoint(pool, pin, dispatch, reused).await?;
    Ok((hash, files, stats))
}
