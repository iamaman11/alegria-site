//! Private physical Astro build preparation. The existing publication owner
//! owns the work directory and the media store; this adapter grants no effect.
use std::{
    fs::{DirBuilder, OpenOptions},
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

/// The existing exact dispatch fence determines the private work locator.
/// Never accept a caller filesystem path or share directories between nodes.
pub fn private_work(root: &Path, dispatch: &str) -> Result<PathBuf, F> {
    if !root.is_absolute()
        || dispatch.len() != 64
        || !dispatch
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(F::InvalidPath);
    }
    Ok(root.join(format!("astro-private-{dispatch}")))
}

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
    stage_snapshot(work, media_root, tenant, snapshot, MAX_SNAPSHOT_BYTES)
}

fn stage_snapshot(
    work: &Path,
    media_root: &Path,
    tenant: &str,
    snapshot: &AstroSiteSnapshotV1,
    limit: usize,
) -> Result<PreparedAstroBuild, F> {
    if !work.is_absolute() || !media_root.is_absolute() {
        return Err(F::InvalidPath);
    }
    let manifests = snapshot
        .selected_manifests(tenant)
        .map_err(|_| F::IdentityMismatch)?;
    let snapshot_bytes = serde_json::to_vec(snapshot).map_err(|_| F::InvalidInput)?;
    if snapshot_bytes.len() > limit {
        return Err(F::InputTooLarge);
    }
    let total = manifests.values().try_fold(0usize, |total, manifest| {
        let length =
            usize::try_from(manifest.inspection.byte_length).map_err(|_| F::InputTooLarge)?;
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

// Private process execution is part of the existing Linux publication
// runtime. Other platforms retain the typed and media preparation code.
#[cfg(target_os = "linux")]
mod execution {
    use super::*;
    use seo_ports::PublicReleaseFile;
    use seo_steps::publishing_operations::{
        astro_snapshot::{
            AstroBuildRequestV1, AstroFileObservationV1, AstroReleaseAdmissionV1,
            AstroReleaseCheckRequestV1, AstroRouteEffectV1, PreparedAstroReleaseV1,
            PrivateAstroCandidateV1, PrivateAstroPageReadV1, PrivateAstroPageV1,
        },
        check_astro_page, check_private_astro_page,
    };
    use sha2::{Digest, Sha256};
    use sqlx::{types::Json, PgPool};
    use std::{
        collections::BTreeMap, fs, io::Read, os::unix::fs::MetadataExt, process::Stdio,
        time::Duration,
    };

    const MAX_OUTPUT_BYTES: u64 = 512 * 1024 * 1024;
    const MAX_OUTPUT_FILES: usize = 4096;
    const MAX_OUTPUT_DIRS: usize = 4096;
    use seo_steps::publishing_operations::astro_snapshot::pinned::{
        self, ASTRO_VERSION as BUILDER_VERSION,
    };
    mod multipart;
    mod selective;
    pub use multipart::{build_pinned, read_pinned, verify_pinned};

    #[derive(Clone, Copy)]
    enum Profile<'a> {
        Preview,
        Release(&'a str),
        Pinned,
    }
    impl Profile<'_> {
        fn extra_pages(self) -> usize {
            if matches!(self, Self::Pinned) {
                pinned::MAX_PAGES as usize
            } else {
                0
            }
        }
    }
    const MARKER: &[u8] = b"private candidate; not authorized for delivery\n";

    /// Trusted installation configuration; never deserialize from MCP input.
    pub struct InstalledAstroBuilder {
        pub node: PathBuf,
        pub entrypoint: PathBuf,
        pub source_sha: String,
    }

    impl InstalledAstroBuilder {
        pub fn from_env() -> Result<Self, F> {
            let builder = InstalledAstroBuilder {
                node: PathBuf::from(
                    std::env::var_os("ALEGRIA_ASTRO_NODE").ok_or(F::StorageUnavailable)?,
                ),
                entrypoint: PathBuf::from(
                    std::env::var_os("ALEGRIA_ASTRO_ENTRYPOINT").ok_or(F::StorageUnavailable)?,
                ),
                source_sha: std::env::var("WORKER_BUILD_ID").map_err(|_| F::StorageUnavailable)?,
            };
            Ok(builder)
        }
    }

    fn digest(bytes: &[u8]) -> String {
        blake3::hash(bytes).to_hex().to_string()
    }

    fn valid_sha(value: &str) -> bool {
        value.len() == 40
            && value.bytes().all(|b| b.is_ascii_hexdigit())
            && value.bytes().any(|b| b != b'0')
    }

    fn regular_bytes(path: &Path, max: u64) -> Result<Vec<u8>, F> {
        let metadata = fs::symlink_metadata(path).map_err(|_| F::ReadbackMismatch)?;
        if !metadata.is_file()
            || metadata.file_type().is_symlink()
            || metadata.nlink() != 1
            || metadata.len() > max
        {
            return Err(F::ReadbackMismatch);
        }
        let mut bytes = Vec::new();
        fs::File::open(path)
            .map_err(|_| F::ReadbackMismatch)?
            .take(max + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| F::ReadbackMismatch)?;
        if bytes.len() as u64 != metadata.len() {
            return Err(F::ReadbackMismatch);
        }
        Ok(bytes)
    }

    fn inventory(
        root: &Path,
        profile: Profile<'_>,
    ) -> Result<BTreeMap<String, AstroFileObservationV1>, F> {
        let mut pending = vec![root.to_path_buf()];
        let mut files = BTreeMap::new();
        let mut directories = 0usize;
        let mut total = 0u64;
        while let Some(dir) = pending.pop() {
            let metadata = fs::symlink_metadata(&dir).map_err(|_| F::ReadbackMismatch)?;
            if !metadata.is_dir() || metadata.file_type().is_symlink() {
                return Err(F::ReadbackMismatch);
            }
            directories += 1;
            if directories > MAX_OUTPUT_DIRS + 4 * profile.extra_pages() {
                return Err(F::InputTooLarge);
            }
            for entry in fs::read_dir(dir).map_err(|_| F::ReadbackMismatch)? {
                let entry = entry.map_err(|_| F::ReadbackMismatch)?;
                let path = entry.path();
                let metadata = fs::symlink_metadata(&path).map_err(|_| F::ReadbackMismatch)?;
                if metadata.file_type().is_symlink() {
                    return Err(F::ReadbackMismatch);
                }
                if metadata.is_dir() {
                    pending.push(path);
                    continue;
                }
                if files.len() >= MAX_OUTPUT_FILES + profile.extra_pages()
                    || metadata.len() > MAX_ASSET_BYTES as u64
                {
                    return Err(F::InputTooLarge);
                }
                total = total.checked_add(metadata.len()).ok_or(F::InputTooLarge)?;
                if total > MAX_OUTPUT_BYTES {
                    return Err(F::InputTooLarge);
                }
                let name = path
                    .strip_prefix(root)
                    .map_err(|_| F::InvalidPath)?
                    .to_str()
                    .ok_or(F::InvalidPath)?
                    .to_owned();
                if name.len() > 1024 || name.chars().any(|c| c.is_control() || c == '\\') {
                    return Err(F::InvalidPath);
                }
                let bytes = regular_bytes(&path, MAX_ASSET_BYTES as u64)?;
                files.insert(
                    name,
                    AstroFileObservationV1 {
                        byte_length: bytes.len() as u64,
                        content_hash: digest(&bytes),
                    },
                );
            }
        }
        Ok(files)
    }

    fn page_file(url: &str) -> String {
        let path = url.trim_matches('/');
        if path.is_empty() {
            "index.html".into()
        } else {
            format!("{path}/index.html")
        }
    }

    /// Independent output readback: exact page set and selected physical
    /// media, plus only static Astro CSS and the private preview markers.
    fn observe_output(
        root: &Path,
        tenant: &str,
        snapshot: &AstroSiteSnapshotV1,
        profile: Profile<'_>,
    ) -> Result<BTreeMap<String, AstroFileObservationV1>, F> {
        let files = inventory(root, profile)?;
        let origin = match profile {
            Profile::Release(origin) => Some(origin),
            _ => None,
        };
        let mut expected = std::collections::BTreeSet::new();
        for page in &snapshot.pages {
            let name = page_file(&page.url_path);
            let bytes = regular_bytes(&root.join(&name), MAX_ASSET_BYTES as u64)?;
            let html = std::str::from_utf8(&bytes).map_err(|_| F::ContentMismatch)?;
            check_astro_page(snapshot, page, html, origin)?;
            expected.insert(name);
        }
        for (name, manifest) in snapshot
            .selected_manifests(tenant)
            .map_err(|_| F::IdentityMismatch)?
        {
            let actual = files.get(&name).ok_or(F::ReadbackMismatch)?;
            if actual.byte_length != manifest.inspection.byte_length
                || actual.content_hash != manifest.inspection.content_hash
            {
                return Err(F::ContentMismatch);
            }
            expected.insert(name);
        }
        let robots = match origin {
            Some(origin) => {
                let mut sitemap = String::from(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n",
                );
                for page in &snapshot.pages {
                    let path = if page.url_path == "/" {
                        "/"
                    } else {
                        page.url_path.trim_end_matches('/')
                    };
                    let url = format!("{origin}{path}")
                        .replace('&', "&amp;")
                        .replace('<', "&lt;")
                        .replace('>', "&gt;")
                        .replace('"', "&quot;")
                        .replace('\'', "&apos;");
                    sitemap.push_str(&format!("  <url><loc>{url}</loc></url>\n"));
                }
                sitemap.push_str("</urlset>\n");
                if regular_bytes(&root.join("sitemap.xml"), MAX_ASSET_BYTES as u64)?
                    != sitemap.as_bytes()
                {
                    return Err(F::ReadbackMismatch);
                }
                expected.insert("sitemap.xml".into());
                format!("User-agent: *\nAllow: /\nSitemap: {origin}/sitemap.xml\n")
            }
            None => "User-agent: *\nDisallow: /\n".into(),
        };
        for (name, content) in [
            ("robots.txt", robots.as_bytes()),
            ("_alegria-private-preview", MARKER),
        ] {
            if regular_bytes(&root.join(name), 1024)? != content {
                return Err(F::ReadbackMismatch);
            }
            expected.insert(name.into());
        }
        if files.keys().any(|name| {
            !(expected.contains(name) || (name.starts_with("_astro/") && name.ends_with(".css")))
        }) {
            return Err(F::ReadbackMismatch);
        }
        Ok(files)
    }

    /// The caller has already attested tenant and site authority. The
    /// privileged runtime reads one exact PostgreSQL snapshot; no caller
    /// content, filesystem path or process argument is an admitted DTO.
    pub async fn build_private_candidate(
        pool: &PgPool,
        tenant: &str,
        context: &str,
        request: &AstroBuildRequestV1,
        work: &Path,
        media_root: &Path,
        builder: &InstalledAstroBuilder,
    ) -> Result<PrivateAstroCandidateV1, F> {
        if !request.scope.valid_for(tenant)
            || context != format!("site|{}", request.scope.site_key)
            || request.design_revision == 0
            || request.pages.is_empty()
            || request.pages.len() > 512
            || !builder.node.is_absolute()
            || !builder.entrypoint.is_absolute()
            || !valid_sha(&builder.source_sha)
        {
            return Err(F::InvalidInput);
        }
        let revision = i64::try_from(request.design_revision).map_err(|_| F::InvalidInput)?;
        let Json(snapshot): Json<AstroSiteSnapshotV1> =
            sqlx::query_scalar("SELECT pipeline.read_astro_snapshot_v1($1,$2,$3,$4)")
                .bind(tenant)
                .bind(&request.scope.site_key)
                .bind(revision)
                .bind(Json(&request.pages))
                .fetch_one(pool)
                .await
                .map_err(|error| {
                    let code = error.as_database_error().and_then(|error| error.code());
                    tracing::warn!(
                        sqlstate = code.as_deref().unwrap_or("unavailable"),
                        "private Astro snapshot read rejected"
                    );
                    F::AuthorityMissing
                })?;
        if !request.matches(&snapshot, tenant) {
            return Err(F::IdentityMismatch);
        }
        render_candidate(request, &snapshot, tenant, work, media_root, builder, None).await
    }

    async fn render_candidate(
        request: &AstroBuildRequestV1,
        snapshot: &AstroSiteSnapshotV1,
        tenant: &str,
        work: &Path,
        media_root: &Path,
        builder: &InstalledAstroBuilder,
        origin: Option<&str>,
    ) -> Result<PrivateAstroCandidateV1, F> {
        if !request.matches(snapshot, tenant)
            || !builder.node.is_absolute()
            || !builder.entrypoint.is_absolute()
            || !valid_sha(&builder.source_sha)
        {
            return Err(F::IdentityMismatch);
        }
        let profile = origin.map_or(Profile::Preview, Profile::Release);
        let (snapshot_hash, files) =
            render(snapshot, tenant, work, media_root, builder, profile).await?;
        Ok(PrivateAstroCandidateV1 {
            selection: request.clone(),
            snapshot_hash,
            builder_version: BUILDER_VERSION.into(),
            builder_source_sha: builder.source_sha.clone(),
            files,
        })
    }

    async fn render(
        snapshot: &AstroSiteSnapshotV1,
        tenant: &str,
        work: &Path,
        media_root: &Path,
        builder: &InstalledAstroBuilder,
        profile: Profile<'_>,
    ) -> Result<(String, BTreeMap<String, AstroFileObservationV1>), F> {
        let paths = stage_snapshot(work, media_root, tenant, snapshot, MAX_SNAPSHOT_BYTES)?;
        let snapshot_hash = digest(&regular_bytes(
            &paths.snapshot_path,
            MAX_SNAPSHOT_BYTES as u64,
        )?);
        run_builder(builder, &paths, work, profile, BuilderStep::Full).await?;
        let files = observe_output(&paths.output_path, tenant, snapshot, profile)?;
        Ok((snapshot_hash, files))
    }

    enum BuilderStep<'a> {
        Full,
        Dependencies(&'a Path),
        Batch(&'a Path),
    }
    async fn run_builder(
        builder: &InstalledAstroBuilder,
        paths: &PreparedAstroBuild,
        work: &Path,
        profile: Profile<'_>,
        step: BuilderStep<'_>,
    ) -> Result<(), F> {
        let builder_root = builder.entrypoint.parent().ok_or(F::InvalidPath)?;
        #[derive(serde::Deserialize)]
        struct Package {
            version: String,
        }
        let package: Package = serde_json::from_slice(&regular_bytes(
            &builder_root.join("node_modules/astro/package.json"),
            1024 * 1024,
        )?)
        .map_err(|_| F::StorageUnavailable)?;
        if package.version != BUILDER_VERSION {
            return Err(F::IdentityMismatch);
        }
        let log_path = work.join("build.log");
        let log = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&log_path)
            .map_err(|_| F::StorageUnavailable)?;
        let error_log = log.try_clone().map_err(|_| F::StorageUnavailable)?;
        let node_dir = builder.node.parent().ok_or(F::InvalidPath)?;
        let path = std::env::join_paths([node_dir, Path::new("/usr/bin"), Path::new("/bin")])
            .map_err(|_| F::InvalidPath)?;
        let mut child = tokio::process::Command::new(&builder.node);
        child
            .arg(&builder.entrypoint)
            .current_dir(builder_root)
            .env_clear()
            .env("PATH", path)
            .env("HOME", work)
            .env("ASTRO_TELEMETRY_DISABLED", "1")
            .env("ALEGRIA_ASTRO_SNAPSHOT", &paths.snapshot_path)
            .env("ALEGRIA_ASTRO_STAGED_ASSETS", &paths.asset_root)
            .env("ALEGRIA_ASTRO_OUTPUT", &paths.output_path)
            .stdin(Stdio::null())
            .stdout(Stdio::from(log))
            .stderr(Stdio::from(error_log))
            .kill_on_drop(true);
        if let Profile::Release(origin) = profile {
            child.env("ALEGRIA_ASTRO_RELEASE_ORIGIN", origin);
        }
        match step {
            BuilderStep::Full => {}
            BuilderStep::Dependencies(path) => {
                child.env("ALEGRIA_ASTRO_DEPENDENCIES", path);
            }
            BuilderStep::Batch(path) => {
                child.env("ALEGRIA_ASTRO_BATCH", path);
            }
        }
        let mut child = child.spawn().map_err(|_| F::StorageUnavailable)?;
        let status = match tokio::time::timeout(Duration::from_secs(120), child.wait()).await {
            Ok(result) => result.map_err(|_| F::StorageUnavailable)?,
            Err(_) => {
                let _ = child.kill().await;
                tracing::warn!("private Astro build deadline exceeded");
                return Err(F::StorageUnavailable);
            }
        };
        if !status.success() {
            tracing::warn!(exit_code = status.code(), "private Astro build failed");
            return Err(F::InvalidInput);
        }
        Ok(())
    }

    /// Reobserve the exact physical candidate, including absence of extra
    /// files. A manifest is a locator/evidence, not a substitute for readback.
    pub fn verify_private_candidate(
        work: &Path,
        tenant: &str,
        receipt: &PrivateAstroCandidateV1,
    ) -> Result<(), F> {
        let bytes = regular_bytes(&work.join("snapshot.json"), MAX_SNAPSHOT_BYTES as u64)?;
        if digest(&bytes) != receipt.snapshot_hash {
            return Err(F::ReadbackMismatch);
        }
        let snapshot: AstroSiteSnapshotV1 =
            serde_json::from_slice(&bytes).map_err(|_| F::ReadbackMismatch)?;
        if receipt.builder_version != BUILDER_VERSION
            || !valid_sha(&receipt.builder_source_sha)
            || !receipt.selection.matches(&snapshot, tenant)
            || snapshot.validate(tenant).is_err()
            || observe_output(&work.join("output"), tenant, &snapshot, Profile::Preview)?
                != receipt.files
        {
            return Err(F::ReadbackMismatch);
        }
        Ok(())
    }

    /// Reobserve physical private bytes and all current editorial inputs
    /// before a release-mode build. The result is not delivery authority.
    pub async fn read_release_snapshot(
        pool: &PgPool,
        work: &Path,
        tenant: &str,
        candidate: &PrivateAstroCandidateV1,
    ) -> Result<(AstroSiteSnapshotV1, String), F> {
        verify_private_candidate(work, tenant, candidate)?;
        let bytes = regular_bytes(&work.join("snapshot.json"), MAX_SNAPSHOT_BYTES as u64)?;
        if digest(&bytes) != candidate.snapshot_hash {
            return Err(F::ReadbackMismatch);
        }
        let snapshot: AstroSiteSnapshotV1 =
            serde_json::from_slice(&bytes).map_err(|_| F::ReadbackMismatch)?;
        let approval_hash =
            current_approval_hash(pool, tenant, &candidate.selection, &snapshot).await?;
        Ok((snapshot, approval_hash))
    }

    async fn current_approval_hash(
        pool: &PgPool,
        tenant: &str,
        selection: &AstroBuildRequestV1,
        snapshot: &AstroSiteSnapshotV1,
    ) -> Result<String, F> {
        current_approval_state(pool, tenant, selection, snapshot)
            .await
            .map(|(hash, _)| hash)
    }

    async fn current_approval_state(
        pool: &PgPool,
        tenant: &str,
        selection: &AstroBuildRequestV1,
        snapshot: &AstroSiteSnapshotV1,
    ) -> Result<(String, serde_json::Value), F> {
        use postgres_store::cms_evidence::{release_approval_hash, ApprovedState};

        let revision = i64::try_from(selection.design_revision).map_err(|_| F::InvalidInput)?;
        let Json(approvals): Json<serde_json::Value> =
            sqlx::query_scalar("SELECT pipeline.read_astro_release_preflight_v1($1,$2,$3,$4,$5)")
                .bind(tenant)
                .bind(&selection.scope.site_key)
                .bind(revision)
                .bind(Json(&selection.pages))
                .bind(Json(snapshot))
                .fetch_one(pool)
                .await
                .map_err(|error| {
                    let code = error.as_database_error().and_then(|error| error.code());
                    tracing::warn!(
                        sqlstate = code.as_deref().unwrap_or("unavailable"),
                        "Astro release preflight rejected"
                    );
                    match code.as_deref() {
                        Some("AV005") => F::StaleRelease,
                        Some("AV004") => F::InputTooLarge,
                        Some("AV003") => F::ContentMismatch,
                        Some("AV001" | "AV007" | "42501") => F::AuthorityMissing,
                        _ => F::StorageUnavailable,
                    }
                })?;
        let typed: Vec<ApprovedState> =
            serde_json::from_value(approvals.clone()).map_err(|_| F::ContentMismatch)?;
        Ok((release_approval_hash(snapshot, typed, tenant)?, approvals))
    }

    /// Render public-mode files only from an already confirmed preview.
    /// A distinct dispatch owns the output; no public marker or upload.
    pub async fn prepare_release_candidate(
        pool: &PgPool,
        tenant: &str,
        preview_dispatch: &str,
        candidate: &PrivateAstroCandidateV1,
        root: &Path,
        dispatch: &str,
        builder: &InstalledAstroBuilder,
        origin: &str,
    ) -> Result<PreparedAstroReleaseV1, F> {
        if candidate.builder_source_sha != builder.source_sha
            || !origin.starts_with("https://")
            || origin.trim_end_matches('/') != origin
            || preview_dispatch == dispatch
        {
            return Err(F::IdentityMismatch);
        }
        let preview_work = private_work(root, preview_dispatch)?;
        let work = private_work(root, dispatch)?;
        let (snapshot, approval_hash) =
            read_release_snapshot(pool, &preview_work, tenant, candidate).await?;
        let rendered = render_candidate(
            &candidate.selection,
            &snapshot,
            tenant,
            &work,
            root,
            builder,
            Some(origin),
        )
        .await?;
        if rendered.snapshot_hash != candidate.snapshot_hash {
            return Err(F::IdentityMismatch);
        }
        // Reobserve approval, routes and rights after the actual build, not
        // just before it. This still does not grant delivery.
        let (_, current_hash) =
            read_release_snapshot(pool, &preview_work, tenant, candidate).await?;
        if current_hash != approval_hash {
            return Err(F::StaleRelease);
        }
        let mut prepared = PreparedAstroReleaseV1 {
            preview_dispatch_key: preview_dispatch.to_owned(),
            snapshot_hash: rendered.snapshot_hash,
            approval_hash,
            delivery_manifest_hash: String::new(),
            selection: rendered.selection,
            origin: origin.to_owned(),
            builder_version: rendered.builder_version,
            builder_source_sha: rendered.builder_source_sha,
            files: rendered.files,
        };
        let (files, manifest_hash) = project_delivery_files(&work, tenant, &prepared)?;
        let manifest = files
            .iter()
            .find(|file| file.relative_path == "alegria-static-manifest.json")
            .ok_or(F::ContentMismatch)?;
        // Persist the exact transport manifest beside the private output,
        // not inside it. The renderer inventory stays unchanged and the
        // existing dispatch still owns the artifact.
        write_new(&work.join("alegria-static-manifest.json"), &manifest.bytes)?;
        prepared.delivery_manifest_hash = manifest_hash;
        Ok(prepared)
    }

    /// Current exact approval, physical artifact and manifest must all
    /// agree. Record the admission in the existing journal, without upload.
    pub async fn check_prepared_release(
        pool: &PgPool,
        work: &Path,
        tenant: &str,
        receipt: &PreparedAstroReleaseV1,
        request: &AstroReleaseCheckRequestV1,
        prepared_content_hash: &str,
    ) -> Result<AstroReleaseAdmissionV1, F> {
        request.validate()?;
        if request.prepared.scope != receipt.selection.scope
            || request.prepared.snapshot_hash != receipt.snapshot_hash
            || request.delivery_manifest_hash != receipt.delivery_manifest_hash
        {
            return Err(F::IdentityMismatch);
        }
        let delivery_files = verified_delivery_files(work, tenant, receipt)?;
        let bytes = regular_bytes(&work.join("snapshot.json"), MAX_SNAPSHOT_BYTES as u64)?;
        if digest(&bytes) != receipt.snapshot_hash {
            return Err(F::ReadbackMismatch);
        }
        let snapshot: AstroSiteSnapshotV1 =
            serde_json::from_slice(&bytes).map_err(|_| F::ReadbackMismatch)?;
        let (current, approvals) =
            current_approval_state(pool, tenant, &receipt.selection, &snapshot).await?;
        if current != receipt.approval_hash {
            return Err(F::StaleRelease);
        }
        let expected = crate::adapters::sqlx_seo_cms_adapter::expected_public_file_observations(
            &delivery_files,
        );
        let route_effects = snapshot
            .release_route_effects(tenant)
            .map_err(|_| F::ContentMismatch)?;
        let context = format!("site|{}", receipt.selection.scope.site_key);
        let Json(admission): Json<AstroReleaseAdmissionV1> = sqlx::query_scalar(
            "SELECT pipeline.record_astro_publishing_admission_v1($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)",
        )
        .bind(tenant)
        .bind(context)
        .bind(&receipt.origin)
        .bind(&receipt.delivery_manifest_hash)
        .bind(&receipt.snapshot_hash)
        .bind(&receipt.approval_hash)
        .bind(Json(&receipt.selection))
        .bind(Json(&snapshot))
        .bind(Json(&approvals))
        .bind(Json(&expected))
        .bind(Json(request))
        .bind(prepared_content_hash)
        .bind(Json(&route_effects))
        .fetch_one(pool)
        .await
        .map_err(|error| {
            let code = error.as_database_error().and_then(|error| error.code());
            tracing::warn!(
                sqlstate = code.as_deref().unwrap_or("unavailable"),
                "Astro admission rejected"
            );
            match code.as_deref() {
                Some("AV005") => F::StaleRelease,
                Some("AV003") => F::ContentMismatch,
                Some("AV001" | "42501") => F::AuthorityMissing,
                _ => F::StorageUnavailable,
            }
        })?;
        admission.validate()?;
        if admission.request != *request
            || admission.origin != receipt.origin
            || admission.approval_hash != receipt.approval_hash
            || admission.prepared_content_hash != prepared_content_hash
        {
            return Err(F::IdentityMismatch);
        }
        Ok(admission)
    }

    /// Independently verify the exact prepared files, including on replay.
    /// This does not claim that editorial approvals are still current.
    pub fn verify_prepared_release(
        work: &Path,
        tenant: &str,
        receipt: &PreparedAstroReleaseV1,
    ) -> Result<(), F> {
        verified_delivery_files(work, tenant, receipt).map(|_| ())
    }

    /// Exact input for the existing immutable release writer and delivery
    /// port. This function performs no write, admission, upload or CMS update.
    pub fn verified_delivery_files(
        work: &Path,
        tenant: &str,
        receipt: &PreparedAstroReleaseV1,
    ) -> Result<Vec<PublicReleaseFile>, F> {
        let (files, hash) = project_delivery_files(work, tenant, receipt)?;
        if hash != receipt.delivery_manifest_hash {
            return Err(F::ContentMismatch);
        }
        let manifest = files
            .iter()
            .find(|file| file.relative_path == "alegria-static-manifest.json")
            .ok_or(F::ContentMismatch)?;
        if regular_bytes(
            &work.join("alegria-static-manifest.json"),
            MAX_ASSET_BYTES as u64,
        )? != manifest.bytes
        {
            return Err(F::ReadbackMismatch);
        }
        Ok(files)
    }

    fn project_delivery_files(
        work: &Path,
        tenant: &str,
        receipt: &PreparedAstroReleaseV1,
    ) -> Result<(Vec<PublicReleaseFile>, String), F> {
        let bytes = regular_bytes(&work.join("snapshot.json"), MAX_SNAPSHOT_BYTES as u64)?;
        if digest(&bytes) != receipt.snapshot_hash {
            return Err(F::ReadbackMismatch);
        }
        let snapshot: AstroSiteSnapshotV1 =
            serde_json::from_slice(&bytes).map_err(|_| F::ReadbackMismatch)?;
        if receipt.builder_version != BUILDER_VERSION
            || !valid_sha(&receipt.builder_source_sha)
            || !receipt.selection.matches(&snapshot, tenant)
            || snapshot.validate(tenant).is_err()
            || observe_output(
                &work.join("output"),
                tenant,
                &snapshot,
                Profile::Release(&receipt.origin),
            )? != receipt.files
        {
            return Err(F::ReadbackMismatch);
        }
        let mut routes = BTreeMap::new();
        let mut pages = Vec::with_capacity(snapshot.pages.len());
        for page in &snapshot.pages {
            let path = if page.url_path == "/" {
                "/"
            } else {
                page.url_path.trim_end_matches('/')
            };
            if routes
                .insert(page_file(&page.url_path), path.to_owned())
                .is_some()
            {
                return Err(F::IdentityMismatch);
            }
            // The existing transport manifest calls its eligible page set
            // "published". This is only an in-memory projection, NOT a CMS
            // publication or a durable release marker. The delivery owner
            // must separately admit it and independently confirm HTTPS.
            pages.push(TransportPage {
                page_node_key: &page.revision.page.page_key,
                revision_id: &page.revision.revision_id,
                canonical_url_path: path,
                title: &page.revision.content.title,
                status: "published",
            });
        }
        routes.insert("robots.txt".into(), "/robots.txt".into());
        routes.insert("sitemap.xml".into(), "/sitemap.xml".into());
        let mut assets = Vec::new();
        let mut documents = Vec::new();
        let mut files = Vec::with_capacity(receipt.files.len());
        let output = work.join("output");
        for (name, expected) in &receipt.files {
            if name == "_alegria-private-preview" {
                continue;
            }
            let bytes = regular_bytes(&output.join(name), MAX_ASSET_BYTES as u64)?;
            if bytes.len() as u64 != expected.byte_length || digest(&bytes) != expected.content_hash
            {
                return Err(F::ReadbackMismatch);
            }
            if bytes.is_empty() {
                return Err(F::ContentMismatch);
            }
            let identity = TransportAsset {
                relative_path: name,
                byte_length: expected.byte_length,
                sha256: sha256_hex(&bytes),
            };
            let route = if let Some(route) = routes.remove(name) {
                documents.push(identity);
                route
            } else {
                if !delivery_asset_name(name) {
                    return Err(F::InvalidPath);
                }
                assets.push(identity);
                format!("/{name}")
            };
            files.push(PublicReleaseFile {
                relative_path: name.clone(),
                public_route: route,
                bytes,
            });
        }
        if !routes.is_empty() {
            return Err(F::ContentMismatch);
        }
        let route_effects = snapshot
            .release_route_effects(tenant)
            .map_err(|_| F::ContentMismatch)?;
        let manifest = TransportManifest {
            base_url: &receipt.origin,
            page_count: pages.len(),
            pages,
            assets,
            documents,
            route_effects,
            snapshot_hash: &receipt.snapshot_hash,
            approval_hash: &receipt.approval_hash,
            builder_source_sha: &receipt.builder_source_sha,
        };
        let bytes = serde_json::to_vec_pretty(&manifest).map_err(|_| F::ContentMismatch)?;
        let hash = digest(&bytes);
        files.push(PublicReleaseFile {
            relative_path: "alegria-static-manifest.json".into(),
            public_route: String::new(),
            bytes,
        });
        files.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
        Ok((files, hash))
    }

    #[derive(serde::Serialize)]
    struct TransportPage<'a> {
        page_node_key: &'a str,
        revision_id: &'a str,
        canonical_url_path: &'a str,
        title: &'a str,
        status: &'static str,
    }

    #[derive(serde::Serialize)]
    struct TransportAsset<'a> {
        relative_path: &'a str,
        byte_length: u64,
        sha256: String,
    }

    #[derive(serde::Serialize)]
    struct TransportManifest<'a> {
        base_url: &'a str,
        page_count: usize,
        pages: Vec<TransportPage<'a>>,
        assets: Vec<TransportAsset<'a>>,
        documents: Vec<TransportAsset<'a>>,
        route_effects: Vec<AstroRouteEffectV1>,
        snapshot_hash: &'a str,
        approval_hash: &'a str,
        builder_source_sha: &'a str,
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut result = String::with_capacity(64);
        for &byte in Sha256::digest(bytes).iter() {
            result.push(char::from(HEX[usize::from(byte >> 4)]));
            result.push(char::from(HEX[usize::from(byte & 15)]));
        }
        result
    }

    // Match the existing delivery adapter's static route contract, not an
    // arbitrary path or the entire Astro work directory.
    fn delivery_asset_name(name: &str) -> bool {
        if let Some(file) = name.strip_prefix("_astro/") {
            if let Some(stem) = file.strip_suffix(".css") {
                return (1..=256).contains(&stem.len())
                    && stem.as_bytes()[0].is_ascii_alphanumeric()
                    && stem
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
            }
        }
        if let Some(file) = name.strip_prefix("_alegria/media/") {
            if let Some((hash, extension)) = file.split_once('.') {
                return hash.len() == 64
                    && hash
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                    && matches!(
                        extension,
                        "png"
                            | "jpg"
                            | "gif"
                            | "webp"
                            | "avif"
                            | "pdf"
                            | "woff"
                            | "woff2"
                            | "wav"
                            | "ogg"
                            | "bmff"
                    );
            }
        }
        false
    }

    /// Independently observe the requested page, not a caller-supplied path.
    /// The receipt is recovered from the existing confirmed owner ledger.
    pub fn read_private_page(
        work: &Path,
        tenant: &str,
        request: &PrivateAstroPageReadV1,
        candidate: &PrivateAstroCandidateV1,
    ) -> Result<PrivateAstroPageV1, F> {
        request.validate()?;
        if !request.scope.valid_for(tenant)
            || candidate.selection.scope != request.scope
            || candidate.snapshot_hash != request.snapshot_hash
        {
            return Err(F::IdentityMismatch);
        }
        let metadata = fs::symlink_metadata(work).map_err(|_| F::ReadbackMismatch)?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err(F::ReadbackMismatch);
        }
        let bytes = regular_bytes(&work.join("snapshot.json"), MAX_SNAPSHOT_BYTES as u64)?;
        if digest(&bytes) != candidate.snapshot_hash {
            return Err(F::ReadbackMismatch);
        }
        let snapshot: AstroSiteSnapshotV1 =
            serde_json::from_slice(&bytes).map_err(|_| F::ReadbackMismatch)?;
        if candidate.builder_version != BUILDER_VERSION
            || !valid_sha(&candidate.builder_source_sha)
            || !candidate.selection.matches(&snapshot, tenant)
            || snapshot.validate(tenant).is_err()
        {
            return Err(F::ReadbackMismatch);
        }
        read_page_bytes(work, &snapshot, request, &candidate.files)
    }

    fn read_page_bytes(
        work: &Path,
        snapshot: &AstroSiteSnapshotV1,
        request: &PrivateAstroPageReadV1,
        files: &BTreeMap<String, AstroFileObservationV1>,
    ) -> Result<PrivateAstroPageV1, F> {
        let page = snapshot
            .pages
            .iter()
            .find(|page| page.revision.page.page_key == request.page_key)
            .ok_or(F::InvalidInput)?;
        let name = page_file(&page.url_path);
        let expected = files.get(&name).ok_or(F::ReadbackMismatch)?;
        let output = work.join("output");
        let path = output.join(name);
        let mut ancestor = path.parent();
        while let Some(dir) = ancestor {
            let metadata = fs::symlink_metadata(dir).map_err(|_| F::ReadbackMismatch)?;
            if !metadata.is_dir() || metadata.file_type().is_symlink() {
                return Err(F::ReadbackMismatch);
            }
            if dir == output {
                break;
            }
            ancestor = dir.parent();
        }
        let bytes = regular_bytes(&path, MAX_ASSET_BYTES as u64)?;
        if bytes.len() as u64 != expected.byte_length || digest(&bytes) != expected.content_hash {
            return Err(F::ReadbackMismatch);
        }
        let html = std::str::from_utf8(&bytes).map_err(|_| F::ContentMismatch)?;
        check_private_astro_page(snapshot, page, html)?;
        let start = usize::try_from(request.byte_offset).map_err(|_| F::InvalidInput)?;
        if start > html.len() || !html.is_char_boundary(start) {
            return Err(F::InvalidInput);
        }
        // Keep the entire OwnerResult envelope below the existing SQL ledger
        // limit even after JSON byte-array encoding and string escaping.
        let mut end = start.saturating_add(24 * 1024).min(html.len());
        while !html.is_char_boundary(end) {
            end -= 1;
        }
        Ok(PrivateAstroPageV1 {
            request: request.clone(),
            url_path: page.url_path.clone(),
            revision_id: page.revision.revision_id.clone(),
            content_hash: expected.content_hash.clone(),
            byte_length: expected.byte_length,
            html_chunk: html[start..end].to_owned(),
            next_byte_offset: (end < html.len()).then_some(end as u64),
        })
    }

    /// Only actual verified static resources may enter the offline browser.
    /// No receipt or private snapshot is copied to the browser.
    pub struct VerifiedPrivateBrowserPage {
        pub page: PrivateAstroPageV1,
        pub html: String,
        pub resources: std::collections::HashMap<String, (String, Vec<u8>)>,
    }

    pub fn prepare_private_browser_page(
        work: &Path,
        tenant: &str,
        request: &PrivateAstroPageReadV1,
        candidate: &PrivateAstroCandidateV1,
    ) -> Result<VerifiedPrivateBrowserPage, F> {
        if request.byte_offset != 0 {
            return Err(F::InvalidInput);
        }
        let page = read_private_page(work, tenant, request, candidate)?;
        verify_private_candidate(work, tenant, candidate)?;
        browser_bytes(work, page, &candidate.files)
    }

    fn browser_bytes(
        work: &Path,
        page: PrivateAstroPageV1,
        files: &BTreeMap<String, AstroFileObservationV1>,
    ) -> Result<VerifiedPrivateBrowserPage, F> {
        let root = work.join("output");
        let verified = |name: &str, expected: &AstroFileObservationV1| {
            let bytes = regular_bytes(&root.join(name), MAX_ASSET_BYTES as u64)?;
            if bytes.len() as u64 != expected.byte_length || digest(&bytes) != expected.content_hash
            {
                return Err(F::ReadbackMismatch);
            }
            Ok(bytes)
        };
        let name = page_file(&page.url_path);
        let html = String::from_utf8(verified(
            &name,
            files.get(&name).ok_or(F::ReadbackMismatch)?,
        )?)
        .map_err(|_| F::ContentMismatch)?;
        if digest(html.as_bytes()) != page.content_hash {
            return Err(F::ReadbackMismatch);
        }
        let mut resources = std::collections::HashMap::new();
        let mut total = html.len() as u64;
        for (name, expected) in files {
            if !(name.starts_with("_astro/") || name.starts_with("_alegria/media/")) {
                continue;
            }
            let mime = match name.rsplit('.').next() {
                Some("css") => "text/css",
                Some("png") => "image/png",
                Some("jpg") => "image/jpeg",
                Some("gif") => "image/gif",
                Some("webp") => "image/webp",
                Some("avif") => "image/avif",
                Some("woff") => "font/woff",
                Some("woff2") => "font/woff2",
                _ => continue,
            };
            total = total
                .checked_add(expected.byte_length)
                .ok_or(F::InputTooLarge)?;
            if total > 64 * 1024 * 1024 {
                return Err(F::InputTooLarge);
            }
            let bytes = verified(name, expected)?;
            resources.insert(
                format!("https://preview.invalid/{name}"),
                (mime.into(), bytes),
            );
        }
        Ok(VerifiedPrivateBrowserPage {
            page,
            html,
            resources,
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn transport_assets_match_the_existing_cloudflare_manifest_contract() {
            assert_eq!(
                sha256_hex(b"abc"),
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
            );
            assert!(delivery_asset_name("_astro/site.Ab12.css"));
            assert!(delivery_asset_name(&format!(
                "_alegria/media/{}.webp",
                "a".repeat(64)
            )));
            for invalid in [
                "_astro/../private.css",
                "_astro/.hidden.css",
                "_astro/evil.js",
                "_alegria-private-preview",
                "alegria-static-manifest.json",
                "_alegria/media/not-a-content-address.webp",
            ] {
                assert!(!delivery_asset_name(invalid), "{invalid}");
            }
        }

        #[test]
        fn physical_inventory_detects_mutation_and_extra_files() {
            let root = std::env::temp_dir().join(format!("astro-output-{}", uuid::Uuid::new_v4()));
            private_dir(&root).unwrap();
            write_new(&root.join("index.html"), b"first").unwrap();
            let first = inventory(&root, Profile::Preview).unwrap();
            assert_eq!(first["index.html"].byte_length, 5);
            fs::write(root.join("index.html"), b"other").unwrap();
            assert_ne!(inventory(&root, Profile::Preview).unwrap(), first);
            write_new(&root.join("extra.txt"), b"extra").unwrap();
            assert_eq!(inventory(&root, Profile::Preview).unwrap().len(), 2);
            std::os::unix::fs::symlink("/etc/passwd", root.join("foreign")).unwrap();
            assert!(inventory(&root, Profile::Preview).is_err());
            fs::remove_dir_all(root).unwrap();
        }
    }
}

#[cfg(target_os = "linux")]
pub use execution::{
    build_pinned, build_private_candidate, check_prepared_release, prepare_private_browser_page,
    prepare_release_candidate, read_pinned, read_private_page, read_release_snapshot,
    verified_delivery_files, verify_pinned, verify_prepared_release, verify_private_candidate,
    InstalledAstroBuilder, VerifiedPrivateBrowserPage,
};
