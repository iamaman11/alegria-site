// Atomic local static release promotion with independent public HTTPS proof.
// The web server must serve SEO_STATIC_OUTPUT_DIR; no separate deploy runner.
use std::path::{Path as ReleasePath, PathBuf as ReleasePathBuf};

type ReleaseArtifact = PublicReleaseFile;

/// Called under the existing public-site transaction lock by legacy
/// external writers. Also acquire the native origin lock so an origin cannot
/// cross the ownership boundary even with separately configured output paths.
/// Installing the optional native migration alone does not claim an origin.
async fn native_publication_owns_origin_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    origin: &str,
) -> Result<bool, DomainError> {
    let installed: bool = sqlx::query_scalar(
        "SELECT to_regclass('pipeline.publishing_delivery_attempts_v1') IS NOT NULL",
    ).fetch_one(&mut **tx).await.map_err(classify_sqlx)?;
    if !installed {
        return Ok(false);
    }
    publication_origin(origin).map_err(validation_failure)?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('publishing-origin|'||$1,0))")
        .bind(origin).execute(&mut **tx).await.map_err(classify_sqlx)?;
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pipeline.publishing_delivery_attempts_v1 WHERE origin=$1)",
    ).bind(origin).fetch_one(&mut **tx).await.map_err(classify_sqlx)
}

async fn require_legacy_publication_owner_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    origin: &str,
) -> Result<(), DomainError> {
    if native_publication_owns_origin_in_tx(tx, origin).await? {
        return Err(validation_failure("native Publishing owns this public origin"));
    }
    Ok(())
}

fn publication_origin(raw: &str) -> Result<reqwest::Url, String> {
    let url = reqwest::Url::parse(raw).map_err(|err| format!("invalid origin: {err}"))?;
    let host = url.host_str().ok_or("origin has no host")?.to_ascii_lowercase();
    if url.scheme() != "https"
        || url.username() != ""
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
        || host == "localhost"
        || host == "example.com"
        || host.ends_with(".example")
        || host.ends_with(".test")
        || host.ends_with(".invalid")
        || host.ends_with(".localhost")
        || host.parse::<std::net::IpAddr>().is_ok()
    {
        return Err("public origin must be an external HTTPS hostname without userinfo or path".into());
    }
    Ok(url)
}

fn publication_files(
    candidate: &ReleasePath,
    page_node_key: &str,
    revision_id: &str,
    expected_origin: &str,
    run_id: &str,
) -> Result<Vec<ReleaseArtifact>, String> {
    uuid::Uuid::parse_str(run_id)
        .map_err(|_| "publication run_id must be a valid canonical UUID".to_string())?;
    // The manifest is an approved candidate artifact, so it must satisfy
    // the same regular-file/no-symlink path rule as each HTML page.
    let candidate_manifest = release_file(candidate, "alegria-static-manifest.json", "")?;
    let mut manifest: serde_json::Value = serde_json::from_slice(&candidate_manifest.bytes)
        .map_err(|err| format!("candidate manifest JSON: {err}"))?;
    if manifest.get("base_url").and_then(|v| v.as_str()) != Some(expected_origin) {
        return Err("candidate manifest origin differs from configured origin".into());
    }
    let pages = manifest.get_mut("pages")
        .and_then(|v| v.as_array_mut())
        .ok_or("candidate manifest pages missing")?;
    if pages.is_empty() {
        return Err("candidate release has no pages".into());
    }
    let mut seen = std::collections::HashSet::new();
    let mut target_count = 0;
    let mut artifacts = Vec::new();
    for page in pages.iter_mut() {
        let key = page.get("page_node_key").and_then(|v| v.as_str()).unwrap_or("");
        let revision = page.get("revision_id").and_then(|v| v.as_str()).unwrap_or("");
        let status = page.get("status").and_then(|v| v.as_str()).unwrap_or("");
        let is_target = key == page_node_key && revision == revision_id;
        if is_target {
            if status != "approved" {
                return Err("target candidate must have persisted human approval".into());
            }
            target_count += 1;
            page["status"] = serde_json::Value::String("published".to_string());
        } else if status != "published" {
            return Err("candidate includes non-published dependency".into());
        }
        let route = page.get("canonical_url_path")
            .and_then(|v| v.as_str()).ok_or("page has no canonical path")?;
        if !route.starts_with('/')
            || route.contains("//")
            || route.contains('\\')
            || route.contains('?')
            || route.contains('#')
            || route.split('/').any(|part| part == "." || part == "..")
        {
            return Err("candidate has unsafe public route".into());
        }
        let rel = if route == "/" {
            "index.html".to_string()
        } else {
            format!("{}/index.html", route.trim_matches('/'))
        };
        if !seen.insert(rel.clone()) {
            return Err("candidate has duplicate page routes".into());
        }
        artifacts.push(release_file(candidate, &rel, route)?);
    }
    if target_count != 1 {
        return Err("candidate manifest must contain exactly one approved target revision".into());
    }
    let actual_page_count = pages.len() as u64;
    if manifest.get("page_count").and_then(|v| v.as_u64()) != Some(actual_page_count) {
        return Err("candidate manifest page_count mismatch".into());
    }
    // Bind the immutable release to the exact canonical workflow that
    // materialized this approved page, not merely to an arbitrary older
    // artifact with matching public HTTPS bytes.
    manifest["publication_run_id"] = serde_json::json!(run_id);
    manifest["publication_page_node_key"] = serde_json::json!(page_node_key);
    manifest["publication_revision_id"] = serde_json::json!(revision_id);
    for (rel, route) in [("sitemap.xml", "/sitemap.xml"), ("robots.txt", "/robots.txt")] {
        artifacts.push(release_file(candidate, rel, route)?);
    }
    artifacts.push(ReleaseArtifact {
        relative_path: "alegria-static-manifest.json".to_string(),
        public_route: String::new(),
        bytes: serde_json::to_vec_pretty(&manifest)
            .map_err(|err| format!("serialize public manifest: {err}"))?,
    });
    Ok(artifacts)
}

// The static builder captures a snapshot before approval/finalization. The
// snapshot may become obsolete while another run publishes a different page
// or a newer revision. Compare the *entire* scoped release under the existing
// site advisory lock, before creating files or invoking the delivery backend.
async fn ensure_publication_candidate_fresh(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    artifact: &PublishArtifact,
    page_node_key: &str,
    revision_id: &str,
    committed_retry: bool,
) -> Result<(), DomainError> {
    let stale = || DomainError::ConflictViolation {
        message: "stale_publish_candidate".to_string(),
    };
    let metadata: serde_json::Value = serde_json::from_str(&artifact.manifest_json)
        .map_err(|_| stale())?;
    let candidate_raw = metadata.get("candidate_output_dir")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(stale)?;
    if artifact.artifact_uri != candidate_raw
        || metadata.get("page_node_key").and_then(serde_json::Value::as_str) != Some(page_node_key)
        || metadata.get("revision_id").and_then(serde_json::Value::as_str) != Some(revision_id)
    {
        return Err(stale());
    }
    let candidate_manifest = release_file(
        ReleasePath::new(candidate_raw), "alegria-static-manifest.json", "",
    ).map_err(|_| stale())?;
    let manifest: serde_json::Value = serde_json::from_slice(&candidate_manifest.bytes)
        .map_err(|_| stale())?;
    let pages = manifest.get("pages").and_then(serde_json::Value::as_array)
        .ok_or_else(stale)?;
    if pages.is_empty()
        || manifest.get("page_count").and_then(serde_json::Value::as_u64)
            != Some(pages.len() as u64)
    {
        return Err(stale());
    }
    let mut expected = std::collections::BTreeMap::new();
    for page in pages {
        let key = page.get("page_node_key").and_then(serde_json::Value::as_str)
            .filter(|value| !value.is_empty()).ok_or_else(stale)?;
        let revision = page.get("revision_id").and_then(serde_json::Value::as_str)
            .filter(|value| !value.is_empty()).ok_or_else(stale)?;
        let route = page.get("canonical_url_path").and_then(serde_json::Value::as_str)
            .filter(|value| value.starts_with('/')).ok_or_else(stale)?;
        let status = page.get("status").and_then(serde_json::Value::as_str)
            .ok_or_else(stale)?;
        if (key == page_node_key && (revision != revision_id || status != "approved"))
            || (key != page_node_key && status != "published")
            || expected.insert(key.to_string(), (revision.to_string(), route.to_string())).is_some()
        {
            return Err(stale());
        }
    }
    if !expected.contains_key(page_node_key) {
        return Err(stale());
    }

    // A published page remains the current pointer while its replacement is
    // approved. A replacement must be *strictly newer* than that pointer and
    // than every other approved/published revision (ties fail closed).
    let target = sqlx::query(
        r#"
        SELECT p.scope_signature, p.canonical_url_path, p.current_status,
               p.current_revision_id, r.revision_status,
               EXISTS (
                   SELECT 1 FROM site.cms_page_revisions later
                   WHERE later.page_node_key = p.page_node_key
                     AND later.revision_id <> r.revision_id
                     AND later.revision_status IN ('approved','published')
                     AND later.created_at >= r.created_at
               ) AS newer_revision,
               EXISTS (
                   SELECT 1 FROM site.cms_page_revisions live
                   WHERE live.revision_id = p.current_revision_id
                     AND live.page_node_key = p.page_node_key
                     AND live.revision_status = 'published'
                     AND live.created_at < r.created_at
               ) AS newer_than_live
        FROM site.cms_pages p
        JOIN site.cms_page_revisions r ON r.page_node_key = p.page_node_key
        WHERE p.page_node_key = $1 AND r.revision_id = $2
        FOR SHARE OF p, r
        "#,
    )
    .bind(page_node_key)
    .bind(revision_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(classify_sqlx)?
    .ok_or_else(stale)?;
    let scope: String = target.get("scope_signature");
    let current_status: String = target.get("current_status");
    let current_revision: Option<String> = target.get("current_revision_id");
    let revision_status: String = target.get("revision_status");
    let newer_revision: bool = target.get("newer_revision");
    let newer_than_live: bool = target.get("newer_than_live");
    let route: String = target.get("canonical_url_path");
    if committed_retry {
        if current_status != "published"
            || current_revision.as_deref() != Some(revision_id)
            || revision_status != "published"
        {
            return Err(stale());
        }
    } else if revision_status != "approved"
        || newer_revision
        || !(current_status == "published" && newer_than_live
            || current_status == "approved" && current_revision.as_deref() == Some(revision_id))
    {
        return Err(stale());
    }

    let same_route = |a: &str, b: &str| {
        if a == "/" || b == "/" { a == b } else { a.trim_end_matches('/') == b.trim_end_matches('/') }
    };
    let mut current = std::collections::BTreeMap::from([(
        page_node_key.to_string(), (revision_id.to_string(), route),
    )]);
    let rows = sqlx::query(
        r#"
        SELECT p.page_node_key, p.canonical_url_path, p.current_revision_id,
               r.revision_status
        FROM site.cms_pages p
        LEFT JOIN site.cms_page_revisions r
          ON r.page_node_key = p.page_node_key
         AND r.revision_id = p.current_revision_id
        WHERE p.scope_signature = $1 AND p.page_node_key <> $2
          AND p.current_status = 'published'
        ORDER BY p.page_node_key
        FOR SHARE OF p
        "#,
    )
    .bind(&scope)
    .bind(page_node_key)
    .fetch_all(&mut **tx)
    .await
    .map_err(classify_sqlx)?;
    for row in rows {
        let rev: Option<String> = row.get("current_revision_id");
        let status: Option<String> = row.get("revision_status");
        if status.as_deref() != Some("published") || rev.is_none() {
            return Err(stale());
        }
        current.insert(row.get("page_node_key"), (rev.unwrap(), row.get("canonical_url_path")));
    }
    if current.len() != expected.len()
        || current.iter().any(|(key, (revision, route))| {
            expected.get(key).is_none_or(|(supplied_revision, supplied_route)| {
                revision != supplied_revision || !same_route(route, supplied_route)
            })
        })
    {
        return Err(stale());
    }
    // Navigation is also content in the HTML release. A navigation-only
    // reconcile may have changed its rendered menu since this candidate was
    // built, even though every CMS revision above is still identical.
    let supplied_navigation = manifest.get("navigation_fingerprint")
        .and_then(serde_json::Value::as_str).ok_or_else(stale)?;
    let current_navigation = super::sqlx_static_site_adapter::candidate_navigation_fingerprint_in_tx(
        tx, &scope, page_node_key,
    ).await?;
    if supplied_navigation != current_navigation {
        return Err(stale());
    }
    Ok(())
}

fn release_file(
    candidate: &ReleasePath,
    relative_path: &str,
    route: &str,
) -> Result<ReleaseArtifact, String> {
    release_file_with_limit(candidate, relative_path, route, None)
}

fn release_file_with_limit(
    candidate: &ReleasePath,
    relative_path: &str,
    route: &str,
    max_bytes: Option<u64>,
) -> Result<ReleaseArtifact, String> {
    // A regular leaf can still be reached through a symlinked parent.
    // Walk the actual candidate tree so no approved artifact can read
    // outside its immutable snapshot through an ancestor symlink.
    let root_meta = std::fs::symlink_metadata(candidate)
        .map_err(|err| format!("candidate release directory: {err}"))?;
    if !root_meta.is_dir() || root_meta.file_type().is_symlink() {
        return Err("candidate release root must be a real directory".into());
    }
    let mut file = candidate.to_path_buf();
    let mut parts = ReleasePath::new(relative_path).components().peekable();
    while let Some(part) = parts.next() {
        let std::path::Component::Normal(name) = part else {
            return Err("candidate artifact path is not relative and normalized".into());
        };
        file.push(name);
        let meta = std::fs::symlink_metadata(&file)
            .map_err(|err| format!("missing candidate artifact {relative_path}: {err}"))?;
        if meta.file_type().is_symlink()
            || (parts.peek().is_some() && !meta.is_dir())
            || (parts.peek().is_none() && !meta.is_file())
        {
            return Err(format!("candidate artifact path is not a regular tree: {relative_path}"));
        }
    }
    let bytes = match max_bytes {
        Some(limit) => {
            use std::io::Read;
            let file = std::fs::File::open(file).map_err(|err| format!("read candidate artifact: {err}"))?;
            if file.metadata().map_err(|err| err.to_string())?.len() > limit {
                return Err("candidate artifact exceeds admitted size".into());
            }
            let mut bytes = Vec::new();
            file.take(limit.saturating_add(1)).read_to_end(&mut bytes)
                .map_err(|err| format!("read candidate artifact: {err}"))?;
            if bytes.len() as u64 > limit {
                return Err("candidate artifact exceeds admitted size".into());
            }
            bytes
        }
        None => std::fs::read(file).map_err(|err| format!("read candidate artifact: {err}"))?,
    };
    Ok(ReleaseArtifact {
        relative_path: relative_path.to_string(),
        public_route: route.to_string(),
        bytes,
    })
}

// Retrying publication must never reuse a modified or contaminated release.
// The immutable directory is a complete approved file set, not merely a
// directory where the expected files happen to exist.
fn verify_existing_immutable_release(
    release: &ReleasePath,
    files: &[ReleaseArtifact],
) -> Result<(), String> {
    validate_immutable_release_paths(files)?;
    let root_meta = std::fs::symlink_metadata(release)
        .map_err(|err| format!("inspect immutable release: {err}"))?;
    if !root_meta.is_dir() || root_meta.file_type().is_symlink() {
        return Err("immutable release must be a real directory".into());
    }
    let marker = release.join(".alegria_static_site");
    let marker_meta = std::fs::symlink_metadata(&marker)
        .map_err(|err| format!("immutable release marker: {err}"))?;
    if !marker_meta.is_file()
        || marker_meta.file_type().is_symlink()
        || std::fs::read(marker).ok().as_deref() != Some(b"alegria_immutable_release@1\n")
    {
        return Err("existing immutable release marker is invalid".into());
    }
    let mut expected = std::collections::HashSet::from([
        std::path::PathBuf::from(".alegria_static_site"),
    ]);
    for file in files {
        let relative = std::path::PathBuf::from(&file.relative_path);
        if !expected.insert(relative.clone()) {
            return Err("duplicate immutable release artifact".into());
        }
        let path = release.join(&relative);
        let meta = std::fs::symlink_metadata(&path)
            .map_err(|err| format!("immutable release artifact missing: {err}"))?;
        if !meta.is_file()
            || meta.file_type().is_symlink()
            || std::fs::read(path).ok().as_deref() != Some(file.bytes.as_slice())
        {
            return Err("existing immutable release differs from approved candidate".into());
        }
    }
    let mut stack = vec![release.to_path_buf()];
    let mut actual = std::collections::HashSet::new();
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir)
            .map_err(|err| format!("inspect immutable release tree: {err}"))?
        {
            let entry = entry.map_err(|err| format!("read immutable release entry: {err}"))?;
            let meta = std::fs::symlink_metadata(entry.path())
                .map_err(|err| format!("inspect immutable release entry: {err}"))?;
            if meta.file_type().is_symlink() {
                return Err("immutable release contains symlink".into());
            }
            if meta.is_dir() {
                stack.push(entry.path());
            } else if meta.is_file() {
                actual.insert(
                    entry
                        .path()
                        .strip_prefix(release)
                        .map_err(|_| "immutable release path escaped root")?
                        .to_path_buf(),
                );
            } else {
                return Err("immutable release contains non-file artifact".into());
            }
        }
    }
    if actual != expected {
        return Err("existing immutable release contains missing or unapproved files".into());
    }
    Ok(())
}

fn create_immutable_release(
    candidate: &ReleasePath,
    files: &[ReleaseArtifact],
) -> Result<ReleasePathBuf, String> {
    let base = candidate.parent().ok_or("candidate has no release root")?;
    let release_name = format!(
        "{}-published",
        candidate.file_name().and_then(|n| n.to_str()).ok_or("invalid candidate release id")?
    );
    let release = base.join(&release_name);
    write_immutable_release(&release, files)?;
    Ok(release)
}

fn validate_immutable_release_paths(files: &[ReleaseArtifact]) -> Result<(), String> {
    let mut seen = std::collections::HashSet::new();
    for file in files {
        let name = &file.relative_path;
        if name.contains('\\')
            || name.chars().any(char::is_control)
            || name.split('/').any(|part| matches!(part, "" | "." | ".." | ".alegria_static_site" | "_alegria-private-preview"))
            || !ReleasePath::new(name).components().all(|part| matches!(part, std::path::Component::Normal(_)))
            || !seen.insert(name)
        {
            return Err("invalid or duplicate immutable release artifact path".into());
        }
    }
    Ok(())
}

fn write_immutable_release(
    release: &ReleasePath,
    files: &[ReleaseArtifact],
) -> Result<(), String> {
    validate_immutable_release_paths(files)?;
    let base = release.parent().ok_or("release has no root")?;
    let release_name = release
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("invalid immutable release name")?;
    match std::fs::symlink_metadata(release) {
        Ok(_) => return verify_existing_immutable_release(release, files),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("inspect immutable release: {error}")),
    }
    let stage = base.join(format!(".{release_name}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&stage).map_err(|err| format!("create release stage: {err}"))?;
    let result = (|| -> Result<(), String> {
        for file in files {
            let out = stage.join(&file.relative_path);
            std::fs::create_dir_all(out.parent().ok_or("invalid staged path")?)
                .map_err(|err| format!("stage parent: {err}"))?;
            std::fs::write(out, &file.bytes).map_err(|err| format!("stage file: {err}"))?;
        }
        std::fs::write(stage.join(".alegria_static_site"), b"alegria_immutable_release@1\n")
            .map_err(|err| format!("write release marker: {err}"))?;
        // Prove the complete staged HTML/CSS/binary inventory before the
        // directory becomes visible to the existing publication adapter.
        verify_existing_immutable_release(&stage, files)?;
        std::fs::rename(&stage, release)
            .map_err(|err| format!("commit immutable release: {err}"))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(stage);
    }
    result?;
    Ok(())
}

// The release root must be selected by the authenticated owner, never from a
// caller DTO. Materialization creates no publication, authority or CMS state.
pub fn materialize_publishing_candidate(
    release_root: &ReleasePath,
    candidate: &seo_steps::publishing_operations::RenderedCandidateV1,
) -> Result<seo_steps::publishing_operations::ReleaseArtifactV1,
             seo_steps::publishing_operations::PublishingFailureV1> {
    use seo_steps::publishing_operations::{
        prepare_publishing_materialization, PublishingFailureV1 as Failure,
    };
    let artifact = prepare_publishing_materialization(candidate)?;
    let root = std::fs::symlink_metadata(release_root)
        .map_err(|_| Failure::StorageUnavailable)?;
    if !root.is_dir() || root.file_type().is_symlink() {
        return Err(Failure::StorageUnavailable);
    }
    let files = candidate_storage_files(candidate);
    let release = release_root.join(&artifact.materialization_key);
    write_immutable_release(&release, &files).map_err(|_| Failure::StorageUnavailable)?;
    verify_existing_immutable_release(&release, &files)
        .map_err(|_| Failure::ContentMismatch)?;
    Ok(artifact)
}

fn candidate_storage_files(
    candidate: &seo_steps::publishing_operations::RenderedCandidateV1,
) -> Vec<ReleaseArtifact> {
    candidate
        .files
        .iter()
        .map(|file| ReleaseArtifact {
            relative_path: file.relative_path.clone(),
            public_route: String::new(),
            bytes: file.content.as_bytes().to_vec(),
        })
        .collect()
}

/// Recheck the exact immutable storage locator and all stored bytes. The
/// receipt is not a permission to deliver or to mark a revision published.
pub fn verify_materialized_publishing_candidate(
    release_root: &ReleasePath,
    artifact: &seo_steps::publishing_operations::ReleaseArtifactV1,
) -> Result<(), seo_steps::publishing_operations::PublishingFailureV1> {
    use seo_steps::publishing_operations::{
        prepare_publishing_materialization, PublishingFailureV1 as Failure,
    };
    let expected = prepare_publishing_materialization(&artifact.candidate)?;
    if &expected != artifact {
        return Err(Failure::IdentityMismatch);
    }
    let root = std::fs::symlink_metadata(release_root)
        .map_err(|_| Failure::StorageUnavailable)?;
    if !root.is_dir() || root.file_type().is_symlink() {
        return Err(Failure::StorageUnavailable);
    }
    verify_existing_immutable_release(
        &release_root.join(&expected.materialization_key),
        &candidate_storage_files(&artifact.candidate),
    )
    .map_err(|_| Failure::ContentMismatch)
}

fn native_public_release_files(
    candidate: &seo_steps::publishing_operations::RenderedCandidateV1,
) -> Result<Vec<ReleaseArtifact>, seo_steps::publishing_operations::PublishingFailureV1> {
    use seo_steps::publishing_operations::PublishingFailureV1 as F;
    let mut routes = std::collections::BTreeMap::new();
    for page in &candidate.pages {
        if routes.insert(page.relative_path.as_str(), page.canonical_url_path.as_str()).is_some() {
            return Err(F::InvalidPath);
        }
    }
    for (path, route) in [
        ("sitemap.xml", "/sitemap.xml"),
        ("robots.txt", "/robots.txt"),
        ("alegria-static-manifest.json", ""),
    ] {
        if routes.insert(path, route).is_some() {
            return Err(F::InvalidPath);
        }
    }
    let mut files = Vec::with_capacity(candidate.files.len());
    for file in &candidate.files {
        let route = routes.remove(file.relative_path.as_str()).ok_or(F::ContentMismatch)?;
        files.push(ReleaseArtifact {
            relative_path: file.relative_path.clone(),
            public_route: route.into(),
            bytes: file.content.as_bytes().to_vec(),
        });
    }
    if !routes.is_empty() {
        return Err(F::ContentMismatch);
    }
    files.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
    Ok(files)
}

/// Independent, read-only public observation using the configured origin.
/// A matching set of bytes is NOT evidence that the supplied delivery receipt
/// exists or is currently authoritative. The restricted owner must corroborate
/// that receipt and the current release under the site-wide lock, then persist
/// the proof. No deployment, CMS status change or receipt issuance here.
pub async fn observe_native_publishing_release(
    origin: &str,
    release_root: &ReleasePath,
    input: &seo_steps::publishing_operations::ReleaseVerifyInputV1,
    delivery: &dyn PublicReleaseDelivery,
) -> Result<Vec<seo_steps::publishing_operations::PublicFileObservationV1>,
             seo_steps::publishing_operations::PublishingFailureV1> {
    use seo_steps::publishing_operations::{validate_release_verification, PublishingFailureV1 as F};
    validate_release_verification(input)?;
    if input.artifact.candidate.base_url != origin {
        return Err(F::IdentityMismatch);
    }
    publication_origin(origin).map_err(|_| F::InvalidInput)?;
    verify_materialized_publishing_candidate(release_root, &input.artifact)?;
    let files = native_public_release_files(&input.artifact.candidate)?;
    observe_native_verified_bytes(origin, &files, delivery).await
}

/// The production delivery port compares every actual HTTPS response byte,
/// requires status 200 and refuses cross-origin redirects. Only after that
/// comparison succeeds can the known immutable bytes describe observations.
/// The same port is injected by existing private local-HTTP integration tests.
async fn observe_native_verified_bytes(
    origin: &str,
    files: &[ReleaseArtifact],
    delivery: &dyn PublicReleaseDelivery,
) -> Result<Vec<seo_steps::publishing_operations::PublicFileObservationV1>,
             seo_steps::publishing_operations::PublishingFailureV1> {
    use seo_steps::publishing_operations::PublishingFailureV1 as F;
    let observations = expected_public_file_observations(files);
    if observations.is_empty() {
        return Err(F::ContentMismatch);
    }
    delivery.verify(origin, files).await.map_err(|detail| {
        tracing::warn!(reason = %detail, "publishing public readback failed");
        F::ReadbackMismatch
    })?;
    Ok(observations)
}

/// Check the exact native candidate against current CMS authority, actual
/// immutable storage and the canonical preview policy. This private core
/// does not issue a durable admission or authorize external delivery.
pub async fn check_native_publishing_release_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    tenant: &str,
    context: &str,
    origin: &str,
    release_root: &ReleasePath,
    input: &seo_steps::publishing_operations::ReleaseCheckInputV1,
) -> Result<(), seo_steps::publishing_operations::PublishingFailureV1> {
    use seo_steps::publishing_operations::{
        validate_release_check, PublishingFailureV1 as F, ValidatePublishingPreview,
    };
    use seo_steps::owner_pure_operations::OwnerPureOperation;
    validate_release_check(input)?;
    publication_origin(origin).map_err(|_| F::InvalidInput)?;
    verify_materialized_publishing_candidate(release_root, &input.artifact)?;
    native_public_release_files(&input.artifact.candidate)?;
    let current = static_site_builder_adapter::render_native_publishing_candidate_in_tx(
        tx, tenant, context, origin, &input.approved,
    ).await?;
    if current != input.artifact.candidate {
        return Err(F::StaleRelease);
    }
    let actual = ValidatePublishingPreview::evaluate(&input.artifact)?;
    if actual != input.preview {
        return Err(F::ContentMismatch);
    }
    Ok(())
}

fn native_release_key(delivery_key: &str) -> Result<String, seo_steps::publishing_operations::PublishingFailureV1> {
    use seo_steps::publishing_operations::PublishingFailureV1 as F;
    if delivery_key.len() != 64 || !delivery_key.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) {
        return Err(F::IdentityMismatch);
    }
    Ok(format!("release-{delivery_key}-published"))
}

/// The actual Cloudflare adapter accepts the existing published-manifest
/// layout, not a raw candidate directory. Reuse its canonical projection:
/// only the private manifest changes, all public bytes remain identical.
fn native_deployed_release_files(
    release_root: &ReleasePath,
    artifact: &seo_steps::publishing_operations::ReleaseArtifactV1,
    origin: &str,
    run_id: &str,
) -> Result<Vec<ReleaseArtifact>, seo_steps::publishing_operations::PublishingFailureV1> {
    use seo_steps::publishing_operations::PublishingFailureV1 as F;
    verify_materialized_publishing_candidate(release_root, artifact)?;
    let identity = &artifact.candidate.revision;
    let mut files = publication_files(
        &release_root.join(&artifact.materialization_key),
        &identity.page_node_key, &identity.revision_id, origin, run_id,
    ).map_err(|detail| {
        tracing::warn!(reason = %detail, "publishing final release projection failed");
        F::ContentMismatch
    })?;
    files.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
    let expected = native_public_release_files(&artifact.candidate)?;
    if files.iter().filter(|f| !f.public_route.is_empty())
        .ne(expected.iter().filter(|f| !f.public_route.is_empty()))
    {
        return Err(F::ContentMismatch);
    }
    Ok(files)
}

/// Expected public set, derived only from the canonical immutable bytes.
/// This is not an observation or evidence of any external request.
fn expected_native_public_observations(
    candidate: &seo_steps::publishing_operations::RenderedCandidateV1,
) -> Result<Vec<seo_steps::publishing_operations::PublicFileObservationV1>,
             seo_steps::publishing_operations::PublishingFailureV1> {
    Ok(expected_public_file_observations(&native_public_release_files(candidate)?))
}

pub(crate) fn expected_public_file_observations(
    files: &[PublicReleaseFile],
) -> Vec<seo_steps::publishing_operations::PublicFileObservationV1> {
    use seo_steps::publishing_operations::{publishing_content_hash, PublicFileObservationV1};
    let mut observations = files.iter()
        .filter(|file| !file.public_route.is_empty())
        .map(|file| PublicFileObservationV1 {
            relative_path: file.relative_path.clone(),
            content_hash: publishing_content_hash(&file.bytes),
            byte_len: file.bytes.len() as u64,
            http_status: 200,
        })
        .collect::<Vec<_>>();
    observations.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
    observations
}

/// Private transactional admission core. It does not expose a SQL capability
/// to an application LOGIN: the actual Temporal owner must attest the exact
/// run, input hashes, tenant/context and command before using this core.
/// All checks and the immutable receipt are in the same SQL transaction.
pub async fn record_native_publishing_admission_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    tenant: &str,
    context: &str,
    origin: &str,
    release_root: &ReleasePath,
    input: &seo_steps::publishing_operations::ReleaseCheckInputV1,
) -> Result<seo_steps::publishing_operations::ReleaseAdmissionV1,
             seo_steps::publishing_operations::PublishingFailureV1> {
    use seo_steps::publishing_operations::{PublishingFailureV1 as F, ReleaseAdmissionV1};
    check_native_publishing_release_in_tx(tx, tenant, context, origin, release_root, input).await?;
    let expected = expected_native_public_observations(&input.artifact.candidate)?;
    let Json(admission): Json<ReleaseAdmissionV1> = sqlx::query_scalar(
        "SELECT pipeline.record_publishing_admission_v1($1,$2,$3,$4,$5,$6,$7,$8)",
    )
    .bind(tenant)
    .bind(context)
    .bind(&input.artifact.candidate.scope_signature)
    .bind(origin)
    .bind(&input.artifact.candidate_hash)
    .bind(&input.artifact.materialization_key)
    .bind(Json(&input.approved))
    .bind(Json(&expected))
    .fetch_one(&mut **tx)
    .await
    .map_err(|error| {
        tracing::warn!(sqlstate = ?error.as_database_error().and_then(|e| e.code()),
            "publishing admission persistence failed");
        F::AuthorityMissing
    })?;
    if admission.revision != input.artifact.candidate.revision
        || admission.decision_key != input.artifact.candidate.decision_key
        || admission.scope_signature != input.artifact.candidate.scope_signature
        || admission.candidate_hash != input.artifact.candidate_hash
        || admission.materialization_key != input.artifact.materialization_key
    {
        return Err(F::IdentityMismatch);
    }
    Ok(admission)
}

/// Private independent verification core. Holds the existing publication
/// lock and corroborates the exact stored delivery before real HTTPS IO.
/// Only a restricted, authenticated owner may invoke this; proof persistence
/// alone does not finalize the CMS publication or clear the pending journal.
pub async fn record_native_publishing_verification_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    tenant: &str,
    context: &str,
    origin: &str,
    release_root: &ReleasePath,
    input: &seo_steps::publishing_operations::ReleaseVerifyInputV1,
    delivery: &dyn PublicReleaseDelivery,
) -> Result<seo_steps::publishing_operations::ReleaseVerificationV1,
             seo_steps::publishing_operations::PublishingFailureV1> {
    use seo_steps::publishing_operations::{
        validate_release_verification, PublishingFailureV1 as F, ReleaseVerificationV1,
    };
    validate_release_verification(input)?;
    if input.artifact.candidate.base_url != origin {
        return Err(F::IdentityMismatch);
    }
    let public = std::env::var("SEO_STATIC_OUTPUT_DIR")
        .map_err(|_| F::AuthorityMissing)?;
    if std::env::var("SEO_STATIC_BASE_URL").ok().as_deref() != Some(origin) {
        return Err(F::AuthorityMissing);
    }
    sqlx::query("SELECT pg_advisory_xact_lock(21917, hashtext($1))")
        .bind(&public)
        .execute(&mut **tx).await.map_err(|_| F::StorageUnavailable)?;
    let key: String = sqlx::query_scalar(
        "SELECT pipeline.require_publishing_delivery_v1($1,$2,$3,$4)",
    )
    .bind(tenant).bind(context).bind(origin).bind(Json(&input.delivery))
    .fetch_one(&mut **tx).await.map_err(|_| F::AuthorityMissing)?;
    if key != input.delivery.admission.admission_key {
        return Err(F::IdentityMismatch);
    }
    let observations = observe_native_publishing_release(origin, release_root, input, delivery).await?;
    let Json(proof): Json<ReleaseVerificationV1> = sqlx::query_scalar(
        "SELECT pipeline.record_publishing_verification_v1($1,$2,$3,$4,$5)",
    )
    .bind(tenant).bind(context).bind(origin).bind(Json(&input.delivery))
    .bind(Json(&observations))
    .fetch_one(&mut **tx).await.map_err(|_| F::StorageUnavailable)?;
    if proof.delivery_key != input.delivery.delivery_key
        || proof.release.release_key != input.delivery.release_key
        || proof.release.revision != input.delivery.admission.revision
        || proof.release.scope_signature != input.delivery.admission.scope_signature
        || proof.release.candidate_hash != input.delivery.admission.candidate_hash
        || proof.observations != observations
    {
        return Err(F::IdentityMismatch);
    }
    Ok(proof)
}

/// Private native delivery core. The caller must attest the exact Temporal
/// Start and use an owner-selected pool, root, origin and delivery port.
/// No public operation route or raw SQL LOGIN capability is installed here.
/// The reservation commits BEFORE external IO. A retry may only read back
/// an exact pending deployment, never invoke the upload a second time.
#[cfg(unix)]
pub async fn deliver_native_publishing_release(
    pool: &PgPool,
    tenant: &str,
    context: &str,
    origin: &str,
    release_root: &ReleasePath,
    run_id: uuid::Uuid,
    input: &seo_steps::publishing_operations::ReleaseDeliverInputV1,
    delivery: &dyn PublicReleaseDelivery,
) -> Result<seo_steps::publishing_operations::DeliveryReceiptV1,
             seo_steps::publishing_operations::PublishingFailureV1> {
    use seo_steps::publishing_operations::{
        validate_release_delivery, CmsApprovedRevisionV1, DeliveryReceiptV1,
        PublishingFailureV1 as F,
    };
    validate_release_delivery(input)?;
    publication_origin(origin).map_err(|_| F::InvalidInput)?;
    let public = std::env::var("SEO_STATIC_OUTPUT_DIR").map_err(|_| F::AuthorityMissing)?;
    if std::env::var("SEO_STATIC_BASE_URL").ok().as_deref() != Some(origin)
        || std::env::var("SEO_STATIC_RELEASE_ROOT").ok().as_deref().map(ReleasePath::new) != Some(release_root)
        || input.artifact.candidate.base_url != origin
    {
        return Err(F::AuthorityMissing);
    }
    let journal_path = pending_publication_path(ReleasePath::new(&public))
        .map_err(|_| F::StorageUnavailable)?;
    let mut tx = pool.begin().await.map_err(|_| F::StorageUnavailable)?;
    sqlx::query("SELECT pg_advisory_xact_lock(21917, hashtext($1))")
        .bind(&public).execute(&mut *tx).await.map_err(|_| F::StorageUnavailable)?;
    // Read the immutable admission through the private owner boundary.
    let Json(approved): Json<CmsApprovedRevisionV1> = sqlx::query_scalar(
        "SELECT approved_payload FROM pipeline.publishing_release_admissions_v1 WHERE admission_key=$1 AND tenant_id=$2 AND context_key=$3 AND origin=$4 AND result_payload=$5",
    ).bind(&input.admission.admission_key).bind(tenant).bind(context).bind(origin)
        .bind(Json(&input.admission)).fetch_one(&mut *tx).await.map_err(|_| F::AuthorityMissing)?;
    let prior: Option<Json<DeliveryReceiptV1>> = sqlx::query_scalar(
        "SELECT r.result_payload FROM pipeline.publishing_delivery_receipts_v1 r JOIN pipeline.publishing_delivery_attempts_v1 d ON d.delivery_key=r.delivery_key WHERE d.admission_key=$1",
    ).bind(&input.admission.admission_key).fetch_optional(&mut *tx).await.map_err(|_| F::StorageUnavailable)?;
    if let Some(Json(receipt)) = prior {
        if receipt.admission != input.admission {
            return Err(F::IdentityMismatch);
        }
        tx.commit().await.map_err(|_| F::StorageUnavailable)?;
        return Ok(receipt);
    }
    let current = static_site_builder_adapter::render_native_publishing_candidate_in_tx(
        &mut tx, tenant, context, origin, &approved,
    ).await?;
    if current != input.artifact.candidate {
        return Err(F::StaleRelease);
    }
    // Reject an unrelated pending release before reserving another effect.
    if std::fs::symlink_metadata(&journal_path).is_ok() {
        let journal = read_pending_publication(&journal_path).map_err(|_| F::StorageUnavailable)?;
        let existing: Option<String> = sqlx::query_scalar(
            "SELECT delivery_key FROM pipeline.publishing_delivery_attempts_v1 WHERE admission_key=$1",
        ).bind(&input.admission.admission_key).fetch_optional(&mut *tx).await.map_err(|_| F::StorageUnavailable)?;
        if existing.as_ref().map(|key| format!("publishing-{key}")).as_deref() != Some(journal.artifact_key.as_str()) {
            return Err(F::StaleRelease);
        }
    }
    // A renderer-only journal from the previous publication owner must
    // be reconciled before the first native reservation claims the origin.
    let renderer_journal = renderer_refresh_journal(ReleasePath::new(&public))
        .map_err(|_| F::StorageUnavailable)?;
    match std::fs::symlink_metadata(renderer_journal) {
        Ok(_) => return Err(F::StaleRelease),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(F::StorageUnavailable),
    }
    // Reject invalid storage/layout before reserving an external effect.
    native_deployed_release_files(release_root, &input.artifact, origin, &run_id.to_string())?;
    delivery.preflight().map_err(|_| F::DeliveryUnavailable)?;
    let (key, newly_reserved): (String, bool) = sqlx::query_as(
        "SELECT * FROM pipeline.reserve_publishing_delivery_v1($1,$2,$3,$4,$5)",
    ).bind(tenant).bind(context).bind(origin).bind(Json(&input.admission)).bind(run_id)
        .fetch_one(&mut *tx).await.map_err(|_| F::AuthorityMissing)?;
    tx.commit().await.map_err(|_| F::StorageUnavailable)?;

    let mut tx = pool.begin().await.map_err(|_| F::StorageUnavailable)?;
    sqlx::query("SELECT pg_advisory_xact_lock(21917, hashtext($1))")
        .bind(&public).execute(&mut *tx).await.map_err(|_| F::StorageUnavailable)?;
    let (reserved_run, previous_key): (uuid::Uuid, Option<String>) = sqlx::query_as(
        "SELECT publication_run_id,previous_delivery_key FROM pipeline.publishing_delivery_attempts_v1 WHERE delivery_key=$1 AND admission_key=$2 AND origin=$3",
    ).bind(&key).bind(&input.admission.admission_key).bind(origin)
        .fetch_one(&mut *tx).await.map_err(|_| F::AuthorityMissing)?;
    let current = static_site_builder_adapter::render_native_publishing_candidate_in_tx(
        &mut tx, tenant, context, origin, &approved,
    ).await?;
    if current != input.artifact.candidate {
        return Err(F::StaleRelease);
    }
    let release = release_root.join(native_release_key(&key)?);
    let files = native_deployed_release_files(
        release_root, &input.artifact, origin, &reserved_run.to_string(),
    )?;
    let identity = &input.admission.revision;
    let previous = previous_key.as_deref()
        .map(|key| native_release_key(key).map(|name| release_root.join(name)))
        .transpose()?;
    let expected = PendingPublication {
        new_release: release,
        previous,
        subject: PendingPublicationSubject::Page {
            page_node_key: identity.page_node_key.clone(),
            revision_id: identity.revision_id.clone(),
        },
        artifact_key: format!("publishing-{key}"),
    };
    let allow_first: bool = if newly_reserved {
        sqlx::query_scalar(
            "SELECT NOT EXISTS(SELECT 1 FROM site.cms_pages WHERE published_at IS NOT NULL)",
        ).fetch_one(&mut *tx).await.map_err(|_| F::StorageUnavailable)?
    } else {
        false
    };
    activate_reserved_native_release(
        ReleasePath::new(&public), &journal_path, &expected, newly_reserved,
        allow_first, origin, &files, delivery,
    ).await?;
    let Json(receipt): Json<DeliveryReceiptV1> = sqlx::query_scalar(
        "SELECT pipeline.record_publishing_delivery_v1($1,$2,$3,$4,$5)",
    ).bind(tenant).bind(context).bind(origin).bind(&key).bind(Json(&input.admission))
        .fetch_one(&mut *tx).await.map_err(|_| F::StorageUnavailable)?;
    if receipt.delivery_key != key || receipt.release_key != native_release_key(&key)?
        || receipt.admission != input.admission
    {
        return Err(F::IdentityMismatch);
    }
    tx.commit().await.map_err(|_| F::StorageUnavailable)?;
    Ok(receipt)
}

#[cfg(unix)]
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AstroPublicationDestination {
    pub(crate) scope: seo_steps::publishing_operations::SiteDesignScopeV1,
    pub(crate) origin: String,
}

#[cfg(unix)]
impl AstroPublicationDestination {
    pub(crate) fn matches(&self, tenant: &str, context: &str,
        scope: &seo_steps::publishing_operations::SiteDesignScopeV1) -> bool {
        &self.scope == scope && scope.valid_for(tenant)
            && context == format!("site|{}", scope.site_key)
    }

    fn public_path(&self, root: &ReleasePath) -> ReleasePathBuf {
        root.join(format!("site-output-{}", self.scope.site_key)).join("public")
    }

    fn validate_public_parent(&self, root: &ReleasePath, create: bool) -> Result<(), String> {
        let path = self.public_path(root);
        let parent = path.parent().ok_or("site output parent missing")?;
        match std::fs::symlink_metadata(parent) {
            Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => Ok(()),
            Ok(_) => Err("site output parent must be an owned real directory".into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && create => {
                match std::fs::create_dir(parent) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(error) => return Err(format!("create isolated site output: {error}")),
                }
                let meta = std::fs::symlink_metadata(parent).map_err(|error| error.to_string())?;
                if !meta.is_dir() || meta.file_type().is_symlink() {
                    return Err("isolated site output parent differs".into());
                }
                Ok(())
            }
            Err(error) => Err(format!("inspect isolated site output: {error}")),
        }
    }
}

#[cfg(unix)]
pub(crate) fn parse_astro_destinations(raw: &str) -> Result<Vec<AstroPublicationDestination>, String> {
    if raw.len() > 131072 {
        return Err("installed site destination configuration exceeds budget".into());
    }
    let bindings: Vec<AstroPublicationDestination> = serde_json::from_str(raw)
        .map_err(|_| "invalid installed site destination configuration")?;
    if bindings.len() > 128 {
        return Err("too many installed site destinations".into());
    }
    let mut sites = std::collections::BTreeSet::new();
    let mut origins = std::collections::BTreeSet::new();
    for binding in &bindings {
        if !binding.scope.valid_for(&binding.scope.tenant_id)
            || !sites.insert(&binding.scope.site_key) || !origins.insert(&binding.origin)
        {
            return Err("duplicate or invalid installed site destination".into());
        }
        native_static_worker_name(&binding.origin)?;
    }
    Ok(bindings)
}

/// Deliver the exact prepared site via the existing durable reservation,
/// immutable writer, native activation and Cloudflare port. This does not
/// mark CMS pages published; the independent readback/finalizer owns that.
#[cfg(target_os = "linux")]
pub(crate) async fn deliver_admitted_astro_release<E>(
    pool: &PgPool,
    tenant: &str,
    context: &str,
    destination: &AstroPublicationDestination,
    root: &ReleasePath,
    run: uuid::Uuid,
    admission: &seo_steps::publishing_operations::astro_snapshot::AstroReleaseAdmissionV1,
    load_prepared_files: impl std::future::Future<Output = Result<Vec<PublicReleaseFile>, E>>,
    delivery: &dyn PublicReleaseDelivery,
    reconcile_only: bool,
) -> Result<seo_steps::publishing_operations::astro_snapshot::AstroDeliveryReceiptV1, E>
where
    E: From<seo_steps::publishing_operations::PublishingFailureV1>,
{
    use seo_steps::publishing_operations::{
        astro_snapshot::AstroDeliveryReceiptV1, publishing_content_hash,
        PublicFileObservationV1, PublishingFailureV1 as F,
    };
    admission.validate()?;
    let scope = &admission.request.prepared.scope;
    let origin = destination.origin.as_str();
    if !destination.matches(tenant, context, scope) || admission.origin != origin
        || std::env::var("SEO_STATIC_RELEASE_ROOT").ok().as_deref().map(ReleasePath::new) != Some(root)
    {
        return Err(F::AuthorityMissing.into());
    }
    publication_origin(origin).map_err(|_| F::InvalidInput)?;
    let public_path = destination.public_path(root);
    let public = public_path.to_str().ok_or(F::InvalidPath)?.to_owned();
    // Reject an existing symlinked parent before inspecting any journal.
    if public_path.parent().is_some_and(|parent| std::fs::symlink_metadata(parent).is_ok()) {
        destination.validate_public_parent(root, false).map_err(|_| F::InvalidPath)?;
    }
    let journal_path = pending_publication_path(ReleasePath::new(&public)).map_err(|_| F::StorageUnavailable)?;
    let reserve = "SELECT * FROM pipeline.reserve_publishing_delivery_v1($1,$2,$3,$4,$5)";
    let mut pending_loader = Some(load_prepared_files);
    let mut prepared_files = None;
    let (files, key, newly_reserved) = loop {
        let mut tx = pool.begin().await.map_err(|_| F::StorageUnavailable)?;
        sqlx::query("SELECT pg_advisory_xact_lock(21917, hashtext($1))")
            .bind(&public).execute(&mut *tx).await.map_err(|_| F::StorageUnavailable)?;
        let Json(observations): Json<Vec<PublicFileObservationV1>> = sqlx::query_scalar(
            "SELECT expected_observations FROM pipeline.publishing_release_admissions_v1
             WHERE admission_key=$1 AND tenant_id=$2 AND context_key=$3 AND origin=$4
               AND page_node_key IS NULL AND result_payload=$5",
        ).bind(&admission.admission_key).bind(tenant).bind(context).bind(origin)
            .bind(Json(admission)).fetch_one(&mut *tx).await.map_err(|_| F::AuthorityMissing)?;
        let prior: Option<Json<AstroDeliveryReceiptV1>> = sqlx::query_scalar(
            "SELECT r.result_payload FROM pipeline.publishing_delivery_receipts_v1 r
             JOIN pipeline.publishing_delivery_attempts_v1 d ON d.delivery_key=r.delivery_key
             WHERE d.admission_key=$1",
        ).bind(&admission.admission_key).fetch_optional(&mut *tx).await.map_err(|_| F::StorageUnavailable)?;
        if let Some(Json(receipt)) = prior {
            if receipt.admission != *admission || receipt.release_key != native_release_key(&receipt.delivery_key)? {
                return Err(F::IdentityMismatch.into());
            }
            tx.commit().await.map_err(|_| F::StorageUnavailable)?;
            return Ok(receipt);
        }
        let reserved: Option<String> = sqlx::query_scalar(
            "SELECT delivery_key FROM pipeline.publishing_delivery_attempts_v1
             WHERE admission_key=$1 AND origin=$2",
        ).bind(&admission.admission_key).bind(origin)
            .fetch_optional(&mut *tx).await.map_err(|_| F::StorageUnavailable)?;
        if reconcile_only && reserved.is_none() {
            return Err(F::DeliveryUnavailable.into());
        }
        // Fresh preparation uses the same runtime pool. Do not retain a
        // connection or site lock while awaiting a second pool checkout or
        // reading private files. Reobserve exact admission, receipt, reservation
        // and journal after loading, including if another run won the race.
        if reserved.is_none() && prepared_files.is_none() {
            tx.rollback().await.map_err(|_| F::StorageUnavailable)?;
            let loader = pending_loader.take().ok_or(F::IdentityMismatch)?;
            prepared_files = Some(loader.await);
            continue;
        }
        match std::fs::symlink_metadata(&journal_path) {
            Ok(_) => {
                let journal = read_pending_publication(&journal_path).map_err(|_| F::StorageUnavailable)?;
                if reserved.as_ref().map(|key| format!("publishing-{key}")).as_deref()
                    != Some(journal.artifact_key.as_str())
                {
                    if reserved.is_some() {
                        return Err(F::StaleRelease.into());
                    }
                    // A new admission may encounter the previous committed
                    // release's journal after cleanup was interrupted. Reuse
                    // startup reconciliation under this same output lock.
                    // Acquire site before origin, as the reservation SQL does.
                    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('publishing-site|'||$1,0))")
                        .bind(context).execute(&mut *tx).await.map_err(astro_delivery_sql_failure)?;
                    let cleared = reconcile_native_publication_journal_in_tx(
                        &mut tx, &public_path, &journal_path, &journal,
                        Some((destination, root)), delivery,
                    ).await.map_err(|error| {
                        tracing::warn!(reason = %error, site_key = %scope.site_key,
                            "previous Astro publication journal could not be reconciled");
                        F::StaleRelease
                    })?;
                    if !cleared {
                        return Err(F::StaleRelease.into());
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if reserved.is_some() {
                    return Err(F::DeliveryUnavailable.into());
                }
            }
            Err(_) => return Err(F::StorageUnavailable.into()),
        }
        let renderer_journal = renderer_refresh_journal(ReleasePath::new(&public)).map_err(|_| F::StorageUnavailable)?;
        match std::fs::symlink_metadata(renderer_journal) {
            Ok(_) => return Err(F::StaleRelease.into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(F::StorageUnavailable.into()),
        }
        // Under the existing site-output lock, distinguish a new effect from
        // an already reserved one even when the caller uses a new authorized run.
        // Readback of a durable attempt must not depend on upload tooling or
        // create an output directory. The journal and SQL admission still fence
        // the exact effect; an absent journal never permits a second upload.
        let files = match reserved.as_deref() {
            Some(key) => {
                // Recover only the already staged, SQL-admitted immutable
                // release. No preparation directory or upload tooling is needed.
                let release = root.join(native_release_key(key)?);
                read_admitted_astro_deployment(
                    &release, origin, &admission.request.delivery_manifest_hash, &observations,
                ).map_err(|detail| {
                    tracing::warn!(reason = %detail, "reserved Astro delivery readback failed");
                    F::ContentMismatch
                })?
            }
            None => {
                // A new effect still requires the exact confirmed preparation.
                let files = prepared_files.take().ok_or(F::IdentityMismatch)??;
                validate_immutable_release_paths(&files).map_err(|_| F::InvalidPath)?;
                let manifest = files.iter().find(|file| file.relative_path == "alegria-static-manifest.json"
                    && file.public_route.is_empty()).ok_or(F::ContentMismatch)?;
                if publishing_content_hash(&manifest.bytes) != admission.request.delivery_manifest_hash
                    || expected_public_file_observations(&files) != observations
                {
                    return Err(F::ContentMismatch.into());
                }
                delivery.preflight().map_err(|_| F::DeliveryUnavailable)?;
                files
            }
        };
        destination.validate_public_parent(root, reserved.is_none()).map_err(|_| F::StorageUnavailable)?;
        let (key, newly_reserved): (String, bool) = sqlx::query_as(reserve)
            .bind(tenant).bind(context).bind(origin).bind(Json(admission)).bind(run)
            .fetch_one(&mut *tx).await.map_err(astro_delivery_sql_failure)?;
        if newly_reserved != reserved.is_none()
            || reserved.as_deref().is_some_and(|existing| existing != key.as_str())
            || (reconcile_only && newly_reserved)
        {
            return Err(F::IdentityMismatch.into());
        }
        if newly_reserved {
            // Validate the actual local predecessor before the reservation
            // becomes durable. A known local refusal is not an unknown
            // provider outcome and must not strand an unsent reservation.
            let previous_key: Option<String> = sqlx::query_scalar(
                "SELECT previous_delivery_key FROM pipeline.publishing_delivery_attempts_v1
                 WHERE delivery_key=$1 AND admission_key=$2 AND origin=$3",
            ).bind(&key).bind(&admission.admission_key).bind(origin)
                .fetch_one(&mut *tx).await.map_err(astro_delivery_sql_failure)?;
            let previous = previous_key.as_deref()
                .map(|key| native_release_key(key).map(|name| root.join(name))).transpose()?;
            let allow_first: bool = sqlx::query_scalar(
                "SELECT NOT EXISTS(SELECT 1 FROM site.cms_pages p JOIN site.site_scopes s
                 ON s.scope_signature=p.scope_signature WHERE s.site_key=$1 AND p.published_at IS NOT NULL)",
            ).bind(&scope.site_key).fetch_one(&mut *tx).await.map_err(astro_delivery_sql_failure)?;
            if let Err(failure) = check_astro_public_predecessor(&public_path, previous.as_deref(), allow_first) {
                tracing::warn!(site_key = %scope.site_key, reason = %failure,
                    "Astro local predecessor refused before durable reservation");
                tx.rollback().await.map_err(astro_delivery_sql_failure)?;
                return Err(failure.into());
            }
        }
        tx.commit().await.map_err(|_| F::StorageUnavailable)?;
        break (files, key, newly_reserved);
    };

    let mut tx = pool.begin().await.map_err(|_| F::StorageUnavailable)?;
    sqlx::query("SELECT pg_advisory_xact_lock(21917, hashtext($1))")
        .bind(&public).execute(&mut *tx).await.map_err(|_| F::StorageUnavailable)?;
    // Hold the existing planning/page locks and site-specific design and
    // media admission locks through the final current-state check and effect.
    // These are the same locks taken by the authored write owners.
    sqlx::query("LOCK TABLE site.site_scopes, site.page_nodes, site.cms_pages,
        site.page_route_revisions_v1 IN SHARE MODE")
        .execute(&mut *tx).await.map_err(astro_delivery_sql_failure)?;
    sqlx::query("SELECT pg_advisory_xact_lock_shared(hashtextextended('site-design|'||$1,0)),
        pg_advisory_xact_lock_shared(hashtextextended('site-media-admission|'||$1,0))")
        .bind(context).execute(&mut *tx).await.map_err(astro_delivery_sql_failure)?;
    let repeated: (String, bool) = sqlx::query_as(reserve)
        .bind(tenant).bind(context).bind(origin).bind(Json(admission)).bind(run)
        .fetch_one(&mut *tx).await.map_err(astro_delivery_sql_failure)?;
    if repeated != (key.clone(), false) {
        return Err(F::IdentityMismatch.into());
    }
    let previous_key: Option<String> = sqlx::query_scalar(
        "SELECT previous_delivery_key FROM pipeline.publishing_delivery_attempts_v1
         WHERE delivery_key=$1 AND admission_key=$2 AND origin=$3",
    ).bind(&key).bind(&admission.admission_key).bind(origin).fetch_one(&mut *tx)
        .await.map_err(|_| F::AuthorityMissing)?;
    let previous = previous_key.as_deref()
        .map(|key| native_release_key(key).map(|name| root.join(name))).transpose()?;
    let expected = PendingPublication {
        new_release: root.join(native_release_key(&key)?),
        previous,
        subject: PendingPublicationSubject::Site {
            site_context: context.to_owned(),
            manifest_hash: admission.request.delivery_manifest_hash.clone(),
        },
        artifact_key: format!("publishing-{key}"),
    };
    let allow_first: bool = if newly_reserved {
        sqlx::query_scalar(
            "SELECT NOT EXISTS(SELECT 1 FROM site.cms_pages p JOIN site.site_scopes s
             ON s.scope_signature=p.scope_signature WHERE s.site_key=$1 AND p.published_at IS NOT NULL)",
        ).bind(&scope.site_key).fetch_one(&mut *tx).await.map_err(|_| F::StorageUnavailable)?
    } else { false };
    activate_reserved_native_release(
        ReleasePath::new(&public), &journal_path, &expected, newly_reserved && !reconcile_only,
        allow_first, origin, &files, delivery,
    ).await?;
    let Json(receipt): Json<AstroDeliveryReceiptV1> = sqlx::query_scalar(
        "SELECT pipeline.record_publishing_delivery_v1($1,$2,$3,$4,$5)",
    ).bind(tenant).bind(context).bind(origin).bind(&key).bind(Json(admission))
        .fetch_one(&mut *tx).await.map_err(astro_delivery_sql_failure)?;
    if receipt.admission != *admission || receipt.delivery_key != key
        || receipt.release_key != native_release_key(&key)?
    {
        return Err(F::IdentityMismatch.into());
    }
    tx.commit().await.map_err(|_| F::StorageUnavailable)?;
    Ok(receipt)
}

#[cfg(unix)]
use seo_steps::publishing_operations::astro_manifest_pages;

/// Reconstruct the exact deployed file set from the admitted manifest and
/// observations after restart. Never re-render or send another upload.
#[cfg(unix)]
fn read_admitted_astro_deployment(
    release: &ReleasePath,
    origin: &str,
    manifest_hash: &str,
    expected: &[seo_steps::publishing_operations::PublicFileObservationV1],
) -> Result<Vec<PublicReleaseFile>, String> {
    use seo_steps::publishing_operations::publishing_content_hash;
    const MAX_FILE: u64 = 32 * 1024 * 1024;
    const MAX_TOTAL: u64 = 512 * 1024 * 1024;
    let manifest = release_file_with_limit(release, "alegria-static-manifest.json", "", Some(MAX_FILE))?;
    if publishing_content_hash(&manifest.bytes) != manifest_hash {
        return Err("Astro deployed manifest differs from admission".into());
    }
    let pages = astro_manifest_pages(&manifest.bytes, origin)?;
    let mut routes: std::collections::BTreeMap<_,_> = pages.into_iter()
        .map(|page| (page.relative_path, page.canonical_url_path)).collect();
    routes.insert("robots.txt".into(), "/robots.txt".into());
    routes.insert("sitemap.xml".into(), "/sitemap.xml".into());
    if expected.is_empty() || expected.len() > 1024 {
        return Err("Astro deployed observation count exceeds admitted budget".into());
    }
    let mut files = vec![manifest];
    let mut total = 0u64;
    for observation in expected {
        let name = &observation.relative_path;
        if observation.http_status != 200 || observation.byte_len == 0
            || observation.byte_len > MAX_FILE
            || name == "alegria-static-manifest.json"
            || name.contains('\\') || name.chars().any(char::is_control)
            || name.split('/').any(|part| matches!(part, "" | "." | ".." | ".alegria_static_site" | "_alegria-private-preview"))
        {
            return Err("Astro deployed observation invalid".into());
        }
        total = total.checked_add(observation.byte_len).ok_or("Astro deployed size overflow")?;
        if total > MAX_TOTAL {
            return Err("Astro deployed bytes exceed admitted budget".into());
        }
        let route = match routes.remove(name) {
            Some(route) => route,
            None if !name.ends_with(".html") => format!("/{name}"),
            None => return Err("Astro deployed HTML lacks page identity".into()),
        };
        let file = release_file_with_limit(release, name, &route, Some(observation.byte_len))?;
        if file.bytes.len() as u64 != observation.byte_len
            || publishing_content_hash(&file.bytes) != observation.content_hash
        {
            return Err("Astro deployed bytes differ from admitted observation".into());
        }
        files.push(file);
    }
    if !routes.is_empty() || expected_public_file_observations(&files) != expected {
        return Err("Astro deployed public file coverage differs".into());
    }
    files.sort_by(|a,b| a.relative_path.cmp(&b.relative_path));
    verify_existing_immutable_release(release, &files)?;
    Ok(files)
}

/// Independent site verification and atomic CMS finalization. Only exact
/// HTTPS readback permits a published result; no upload occurs here.
#[cfg(target_os = "linux")]
pub(crate) async fn verify_admitted_astro_release(
    pool: &PgPool,
    tenant: &str,
    context: &str,
    destination: &AstroPublicationDestination,
    root: &ReleasePath,
    run: uuid::Uuid,
    receipt: &seo_steps::publishing_operations::astro_snapshot::AstroDeliveryReceiptV1,
    delivery: &dyn PublicReleaseDelivery,
) -> Result<seo_steps::publishing_operations::astro_snapshot::AstroReleaseVerificationV1,
             seo_steps::publishing_operations::PublishingFailureV1> {
    use seo_steps::publishing_operations::{
        astro_snapshot::AstroReleaseVerificationV1,
        PublicFileObservationV1, PublishingFailureV1 as F,
    };
    receipt.validate()?;
    let admission = &receipt.admission;
    let scope = &admission.request.prepared.scope;
    let origin = destination.origin.as_str();
    if !destination.matches(tenant, context, scope) || admission.origin != origin
        || std::env::var("SEO_STATIC_RELEASE_ROOT").ok().as_deref().map(ReleasePath::new) != Some(root)
    {
        return Err(F::AuthorityMissing);
    }
    publication_origin(origin).map_err(|_| F::InvalidInput)?;
    destination.validate_public_parent(root, false).map_err(|_| F::AuthorityMissing)?;
    let public_path = destination.public_path(root);
    let public = public_path.to_str().ok_or(F::InvalidPath)?.to_owned();
    let release = root.join(native_release_key(&receipt.delivery_key)?);
    let path = pending_publication_path(ReleasePath::new(&public)).map_err(|_| F::StorageUnavailable)?;
    let mut tx = pool.begin().await.map_err(|_| F::StorageUnavailable)?;
    sqlx::query("SELECT pg_advisory_xact_lock(21917, hashtext($1))")
        .bind(&public).execute(&mut *tx).await.map_err(|_| F::StorageUnavailable)?;
    let key: String = sqlx::query_scalar(
        "SELECT pipeline.require_publishing_delivery_v1($1,$2,$3,$4)",
    ).bind(tenant).bind(context).bind(origin).bind(Json(receipt))
        .fetch_one(&mut *tx).await.map_err(astro_delivery_sql_failure)?;
    if key != admission.admission_key {
        return Err(F::IdentityMismatch);
    }
    // Use the same latest-reservation evidence as startup and next-delivery
    // reconciliation. The exact historical receipt is not a live authority
    // to verify an older release once a successor has been reserved.
    let evidence = postgres_store::cms_evidence::read_astro_journal_evidence(
        &mut tx, &receipt.delivery_key, origin, context,
        &admission.request.delivery_manifest_hash, tenant,
    ).await.map_err(astro_delivery_sql_failure)?.ok_or(F::StaleRelease)?;
    let postgres_store::cms_evidence::AstroJournalEvidence {
        observations: expected, finalized, previous_delivery_key,
    } = evidence;
    let previous = previous_delivery_key.as_deref()
        .map(|key| native_release_key(key).map(|name| root.join(name))).transpose()?;
    match std::fs::symlink_metadata(&path) {
        Ok(_) => {
            let journal = read_pending_publication(&path).map_err(|_| F::StorageUnavailable)?;
            if journal.new_release != release
                || journal.previous != previous
                || journal.artifact_key != format!("publishing-{}", receipt.delivery_key)
                || journal.subject != (PendingPublicationSubject::Site {
                    site_context: context.to_owned(),
                    manifest_hash: admission.request.delivery_manifest_hash.clone(),
                })
            {
                return Err(F::StaleRelease);
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && finalized => {}
        _ => return Err(F::AuthorityMissing),
    }
    if std::fs::read_link(&public).ok().as_deref() != Some(release.as_path()) {
        return Err(F::StaleRelease);
    }
    // Verification is an independent operation on the admitted, delivered
    // release. Reconstruct the exact immutable files under the site lock,
    // from the SQL admission and manifest, just as startup reconciliation
    // does. The private preparation/build directory is not an input here.
    let files = read_admitted_astro_deployment(
        &release, origin, &admission.request.delivery_manifest_hash, &expected,
    ).map_err(|detail| {
        tracing::warn!(reason = %detail, "admitted Astro delivery readback failed");
        F::ContentMismatch
    })?;
    let manifest = files.iter().find(|f| f.relative_path == "alegria-static-manifest.json"
        && f.public_route.is_empty()).ok_or(F::ContentMismatch)?;
    // The existing port checks every HTTP status and compares every byte.
    // Upload acknowledgement, local hashes and caller evidence are insufficient.
    let observations = observe_native_verified_bytes(origin, &files, delivery).await?;
    if observations != expected {
        return Err(F::ReadbackMismatch);
    }
    // The existing delivery port has independently verified the exact
    // immutable files AND route responses. Persist both, not just file hashes.
    #[derive(serde::Deserialize)]
    struct RouteManifest {
        route_effects: Vec<seo_steps::publishing_operations::astro_snapshot::AstroRouteEffectV1>,
    }
    #[derive(serde::Serialize)]
    struct SiteObservation<'a> {
        observations: &'a [PublicFileObservationV1],
        route_effects: &'a [seo_steps::publishing_operations::astro_snapshot::AstroRouteEffectV1],
    }
    let route_manifest: RouteManifest = serde_json::from_slice(&manifest.bytes)
        .map_err(|_| F::ContentMismatch)?;
    let observed = SiteObservation { observations: &observations, route_effects: &route_manifest.route_effects };
    let Json(proof): Json<AstroReleaseVerificationV1> = sqlx::query_scalar(
        "SELECT pipeline.record_publishing_verification_v1($1,$2,$3,$4,$5)",
    ).bind(tenant).bind(context).bind(origin).bind(Json(receipt)).bind(Json(&observed))
        .fetch_one(&mut *tx).await.map_err(astro_delivery_sql_failure)?;
    if proof.delivery_key != receipt.delivery_key
        || proof.release.release_key != receipt.release_key
        || proof.release.site_context != context
        || proof.release.admission_key != key
        || proof.release.candidate_hash != admission.request.delivery_manifest_hash
        || proof.observations != observations
        || proof.route_effects != route_manifest.route_effects
    {
        return Err(F::IdentityMismatch);
    }
    let pages = astro_manifest_pages(&manifest.bytes, origin).map_err(|detail| {
        tracing::warn!(reason = %detail, "Astro manifest page mapping rejected");
        F::ContentMismatch
    })?;
    let links = seo_steps::publishing_operations::extract_verified_release_links(
        origin, &receipt.delivery_key, &proof.release.verification_key,
        &admission.request.delivery_manifest_hash, &pages,
        files.iter().filter(|file| !file.public_route.is_empty())
            .map(|file| (file.relative_path.as_str(), file.bytes.as_slice())),
        &observations,
    )?;
    let uri = release.to_str().ok_or(F::InvalidPath)?;
    use postgres_store::cms_publication::{finalize_astro_site_in_tx, AstroFinalizationError};
    finalize_astro_site_in_tx(
        &mut tx, tenant, context, origin, receipt, &proof, &links,
        uri, &run.to_string(), finalized,
    ).await.map_err(|error| match error {
        AstroFinalizationError::Sql(error) => astro_delivery_sql_failure(error),
        AstroFinalizationError::Outbox(error) => {
            tracing::warn!(reason = %error, "Astro canonical Outbox rejected");
            F::StorageUnavailable
        }
        AstroFinalizationError::IdentityMismatch => F::IdentityMismatch,
    })?;
    tx.commit().await.map_err(astro_delivery_sql_failure)?;
    if let Err(error) = recover_astro_site_journal(pool, root, destination, delivery).await {
        tracing::warn!(reason = %error, "committed Astro publication awaits journal reconciliation");
    }
    Ok(proof)
}

#[cfg(target_os = "linux")]
fn astro_delivery_sql_failure(error: sqlx::Error) -> seo_steps::publishing_operations::PublishingFailureV1 {
    use seo_steps::publishing_operations::PublishingFailureV1 as F;
    let code = error.as_database_error().and_then(|e| e.code());
    tracing::warn!(sqlstate = code.as_deref().unwrap_or("unavailable"), "Astro delivery database refused");
    match code.as_deref() {
        Some("AV005" | "AV007") => F::StaleRelease,
        Some("AV001" | "42501") => F::AuthorityMissing,
        Some("AV003") => F::ContentMismatch,
        _ => F::StorageUnavailable,
    }
}

// The physical effect is independent of the renderer. The caller must
// already hold the publication lock and the exact durable reservation,
// and must derive both the journal identity and files from admitted state.
// An uncertain attempt can only perform readback, never another upload.
#[cfg(unix)]
async fn activate_reserved_native_release(
    public: &ReleasePath,
    journal_path: &ReleasePath,
    expected: &PendingPublication,
    newly_reserved: bool,
    allow_first: bool,
    origin: &str,
    files: &[PublicReleaseFile],
    delivery: &dyn PublicReleaseDelivery,
) -> Result<(), seo_steps::publishing_operations::PublishingFailureV1> {
    use seo_steps::publishing_operations::PublishingFailureV1 as F;
    let release = &expected.new_release;
    let exact_site_predecessor = matches!(&expected.subject, PendingPublicationSubject::Site { .. });
    match std::fs::symlink_metadata(journal_path) {
        Ok(_) => {
            let journal = read_pending_publication(journal_path).map_err(|_| F::StorageUnavailable)?;
            if journal.new_release != *release
                || journal.artifact_key != expected.artifact_key
                || journal.subject != expected.subject
                || std::fs::read_link(public).ok().as_deref() != Some(release.as_path())
                || ((exact_site_predecessor || expected.previous.is_some())
                    && journal.previous != expected.previous)
            {
                return Err(F::StaleRelease);
            }
            verify_existing_immutable_release(release, files).map_err(|_| F::ContentMismatch)?;
            if exact_site_predecessor {
                observe_native_verified_bytes(origin, files, delivery).await?;
            } else {
                delivery.verify(origin, files).await.map_err(|_| F::ReadbackMismatch)?;
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && newly_reserved => {
            // Validate the admitted predecessor before creating any immutable
            // candidate tree. A stale release must not stage another tree or
            // replace the public pointer. Only a genuine first publication
            // may remove an empty unmanaged bootstrap directory.
            let previous = prepare_public_pointer(public, allow_first && expected.previous.is_none())
                .map_err(|_| F::StorageUnavailable)?;
            if (exact_site_predecessor || expected.previous.is_some()) && previous != expected.previous {
                return Err(F::StaleRelease);
            }
            write_immutable_release(release, files).map_err(|_| F::StorageUnavailable)?;
            let pending = PendingPublication {
                new_release: release.clone(),
                previous: previous.clone(),
                subject: expected.subject.clone(),
                artifact_key: expected.artifact_key.clone(),
            };
            write_pending_publication(journal_path, &pending).map_err(|_| F::StorageUnavailable)?;
            swap_public_release(public, release).map_err(|_| F::StorageUnavailable)?;
            // An error may mean the provider committed the upload but its
            // acknowledgement was lost. For the canonical site release,
            // independently observe the exact effect in this same invocation.
            // Never resend or restore. Partial/unavailable readback retains
            // the journal and leaves the delivery outcome unresolved.
            if let Err(error) = delivery.deploy(release, previous.as_deref()) {
                tracing::warn!(reason = %error, "publication delivery acknowledgement unavailable");
                if !exact_site_predecessor {
                    return Err(F::DeliveryUnavailable);
                }
                observe_native_verified_bytes(origin, files, delivery).await?;
                tracing::info!("Astro delivery corroborated by independent public readback");
            }
        }
        _ => return Err(F::DeliveryUnavailable),
    }
    Ok(())
}

/// Private canonical finalization. The caller supplies the attested
/// operation run ID, never a caller DTO value. The native deployment
/// owner must establish the final release layout before installing routes.
#[cfg(unix)]
pub async fn finalize_native_publishing_release_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    tenant: &str,
    context: &str,
    origin: &str,
    release_root: &ReleasePath,
    run_id: &str,
    input: &seo_steps::publishing_operations::ReleaseVerifyInputV1,
    delivery: &dyn PublicReleaseDelivery,
) -> Result<seo_steps::publishing_operations::ReleaseVerificationV1,
             seo_steps::publishing_operations::PublishingFailureV1> {
    use seo_steps::publishing_operations::PublishingFailureV1 as F;
    let proof = record_native_publishing_verification_in_tx(
        tx, tenant, context, origin, release_root, input, delivery,
    ).await?;
    let release = release_root.join(&input.delivery.release_key);
    let public = std::env::var("SEO_STATIC_OUTPUT_DIR").map_err(|_| F::AuthorityMissing)?;
    if std::fs::read_link(&public).ok().as_deref() != Some(release.as_path()) {
        return Err(F::StaleRelease);
    }
    let reserved_run: uuid::Uuid = sqlx::query_scalar(
        "SELECT publication_run_id FROM pipeline.publishing_delivery_attempts_v1 WHERE delivery_key=$1",
    ).bind(&input.delivery.delivery_key).fetch_one(&mut **tx).await.map_err(|_| F::AuthorityMissing)?;
    if input.delivery.release_key != native_release_key(&input.delivery.delivery_key)? {
        return Err(F::IdentityMismatch);
    }
    let files = native_deployed_release_files(
        release_root, &input.artifact, origin, &reserved_run.to_string(),
    )?;
    verify_existing_immutable_release(&release, &files).map_err(|_| F::ContentMismatch)?;
    let identity = &input.delivery.admission.revision;
    let journal_path = pending_publication_path(ReleasePath::new(&public))
        .map_err(|_| F::StorageUnavailable)?;
    let finalized: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pipeline.publishing_finalizations_v1 WHERE delivery_key=$1)",
    ).bind(&input.delivery.delivery_key).fetch_one(&mut **tx).await.map_err(|_| F::StorageUnavailable)?;
    match std::fs::symlink_metadata(&journal_path) {
        Ok(_) => {
            let journal = read_pending_publication(&journal_path).map_err(|_| F::StorageUnavailable)?;
            if !native_journal_matches(&journal, &release, &input.delivery.delivery_key,
                &identity.page_node_key, &identity.revision_id)
            {
                return Err(F::StaleRelease);
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && finalized => {}
        _ => return Err(F::AuthorityMissing),
    }
    let private_manifest = files.iter()
        .find(|file| file.relative_path == "alegria-static-manifest.json")
        .ok_or(F::ContentMismatch)?;
    let manifest_hash = seo_steps::publishing_operations::publishing_content_hash(&private_manifest.bytes);
    let event_key = format!("cms-published-{}", input.delivery.delivery_key);
    let event = SeoCmsEventPayload {
        event_key: event_key.clone(),
        event_type: "seo_page_published".into(),
        page_node_key: identity.page_node_key.clone(),
        scope_signature: input.delivery.admission.scope_signature.clone(),
        revision_id: identity.revision_id.clone(),
        actor_role: "seo_system".into(),
        causal_step: "publishing.release.verify".into(),
        occurred_at: proof.release.verified_at.clone(),
        payload_version: "seo_cms_event@1".into(),
        metadata: HashMap::from([("verdict".into(), "published".into())]),
    };
    let envelope = cms_event_outbox(&event, run_id);
    let payload_hash = primitives::hash::blake3_hex(envelope.payload_bytes());
    let link_evidence = seo_steps::publishing_operations::extract_published_release_links(input, &proof)?;
    let manifest = json!({
        "published_release_links_v1": link_evidence,
        "native_delivery_key": input.delivery.delivery_key,
        "native_candidate_hash": input.delivery.admission.candidate_hash,
        "native_manifest_hash": manifest_hash,
        "publication_run_id": reserved_run.to_string(),
        "base_url": origin,
        "page_node_key": identity.page_node_key,
        "revision_id": identity.revision_id,
    });
    let uri = release.to_str().ok_or(F::InvalidPath)?;
    let (key, inserted): (String, bool) = sqlx::query_as(
        "SELECT * FROM pipeline.finalize_publishing_release_v1($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",
    )
    .bind(tenant).bind(context).bind(origin).bind(Json(&input.delivery))
    .bind(Json(&proof)).bind(uri).bind(Json(&manifest)).bind(run_id)
    .bind(&envelope.idempotency_key).bind(&payload_hash)
    .fetch_one(&mut **tx).await.map_err(|_| F::StorageUnavailable)?;
    if key != event_key {
        return Err(F::IdentityMismatch);
    }
    if inserted && outbox_emit_many_in_tx(tx, &[envelope]).await
        .map_err(|_| F::StorageUnavailable)? != 1
    {
        return Err(F::IdentityMismatch);
    }
    Ok(proof)
}

/// Private verification operation boundary. Never remove a pending journal
/// before the canonical transaction commits. A cleanup error retains the
/// durable receipt and journal for the ordinary startup reconciliation.
#[cfg(unix)]
pub async fn verify_and_finalize_native_publishing_release(
    pool: &PgPool,
    tenant: &str,
    context: &str,
    origin: &str,
    release_root: &ReleasePath,
    run_id: &str,
    input: &seo_steps::publishing_operations::ReleaseVerifyInputV1,
    delivery: &dyn PublicReleaseDelivery,
) -> Result<seo_steps::publishing_operations::ReleaseVerificationV1,
             seo_steps::publishing_operations::PublishingFailureV1> {
    use seo_steps::publishing_operations::PublishingFailureV1 as F;
    let mut tx = pool.begin().await.map_err(|_| F::StorageUnavailable)?;
    let proof = finalize_native_publishing_release_in_tx(
        &mut tx, tenant, context, origin, release_root, run_id, input, delivery,
    ).await?;
    tx.commit().await.map_err(|_| F::StorageUnavailable)?;
    cleanup_native_publication_journal(pool, &input.delivery.delivery_key, delivery).await;
    Ok(proof)
}

#[cfg(unix)]
async fn cleanup_native_publication_journal(
    pool: &PgPool,
    delivery_key: &str,
    delivery: &dyn PublicReleaseDelivery,
) {
    let cleanup = async {
        let public = ReleasePathBuf::from(std::env::var("SEO_STATIC_OUTPUT_DIR")
            .map_err(|_| validation_failure("native recovery output missing"))?);
        let path = pending_publication_path(&public).map_err(validation_failure)?;
        let mut tx = pool.begin().await.map_err(classify_sqlx)?;
        sqlx::query("SELECT pg_advisory_xact_lock(21917, hashtext($1))")
            .bind(public.to_string_lossy().as_ref()).execute(&mut *tx).await.map_err(classify_sqlx)?;
        match std::fs::symlink_metadata(&path) {
            Ok(_) => {
                let journal = read_pending_publication(&path).map_err(validation_failure)?;
                if journal.artifact_key == format!("publishing-{delivery_key}") {
                    reconcile_native_publication_journal_in_tx(&mut tx, &public, &path, &journal, None, delivery).await?;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(validation_failure(error.to_string())),
        }
        tx.commit().await.map_err(classify_sqlx)?;
        Ok::<(), DomainError>(())
    }.await;
    if let Err(error) = cleanup {
        tracing::warn!(reason = %error, "committed native publication journal awaits reconciliation");
    }
}

// Read-only preflight under the same output lock as the durable reservation.
// Do not remove even an empty bootstrap directory before the reservation
// commits. Activation repeats the pointer check before any external effect.
#[cfg(unix)]
fn check_astro_public_predecessor(
    public: &ReleasePath,
    expected: Option<&ReleasePath>,
    allow_first: bool,
) -> Result<(), seo_steps::publishing_operations::PublishingFailureV1> {
    use seo_steps::publishing_operations::PublishingFailureV1 as F;
    match std::fs::symlink_metadata(public) {
        Ok(meta) if meta.file_type().is_symlink() => {
            let actual = std::fs::read_link(public).map_err(|_| F::StorageUnavailable)?;
            if Some(actual.as_path()) != expected {
                return Err(F::StaleRelease);
            }
            let target = std::fs::symlink_metadata(&actual).map_err(|error| {
                if error.kind() == std::io::ErrorKind::NotFound {
                    F::StaleRelease
                } else {
                    F::StorageUnavailable
                }
            })?;
            if !target.is_dir() || target.file_type().is_symlink() {
                return Err(F::StaleRelease);
            }
            Ok(())
        }
        Ok(meta) if meta.is_dir() && allow_first && expected.is_none() => {
            let mut entries = std::fs::read_dir(public).map_err(|_| F::StorageUnavailable)?;
            match entries.next().transpose().map_err(|_| F::StorageUnavailable)? {
                None => Ok(()),
                Some(_) => Err(F::StaleRelease),
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if allow_first && expected.is_none() {
                Ok(())
            } else {
                Err(F::StaleRelease)
            }
        }
        Ok(_) => Err(F::StaleRelease),
        Err(_) => Err(F::StorageUnavailable),
    }
}

// A fresh persistent volume may contain an empty, unmanaged output directory.
// Only the first publication may remove it, and remove_dir refuses nonempty
// directories atomically. Never recursively delete or replace unknown content.
#[cfg(unix)]
fn prepare_public_pointer(
    public: &ReleasePath,
    allow_first_publication: bool,
) -> Result<Option<ReleasePathBuf>, String> {
    match std::fs::symlink_metadata(public) {
        Ok(meta) if meta.file_type().is_symlink() => std::fs::read_link(public)
            .map(Some)
            .map_err(|err| format!("read current live release: {err}")),
        Ok(meta) if meta.is_dir() && allow_first_publication => {
            std::fs::remove_dir(public)
                .map_err(|err| format!("first publication requires an empty output directory: {err}"))?;
            Ok(None)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound && allow_first_publication => Ok(None),
        Ok(_) => Err("public output must be a managed symlink or an empty first-publication directory".into()),
        Err(err) => Err(format!("inspect current live release: {err}")),
    }
}

#[cfg(unix)]
fn swap_public_release(
    public: &ReleasePath,
    release: &ReleasePath,
) -> Result<Option<ReleasePathBuf>, String> {
    use std::os::unix::fs::symlink;
    let previous = match std::fs::symlink_metadata(public) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            Some(std::fs::read_link(public).map_err(|err| format!("read live pointer: {err}"))?)
        }
        Ok(_) => return Err("public output path must be an Alegria-managed symlink, not an existing directory".into()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(format!("check public output path: {err}")),
    };
    let parent = public.parent().ok_or("public path has no parent")?;
    std::fs::create_dir_all(parent).map_err(|err| format!("create public parent: {err}"))?;
    let temp = parent.join(format!(".alegria-live-{}", uuid::Uuid::new_v4()));
    symlink(release, &temp).map_err(|err| format!("create live link: {err}"))?;
    if let Err(err) = std::fs::rename(&temp, public) {
        let _ = std::fs::remove_file(temp);
        return Err(format!("activate live release: {err}"));
    }
    Ok(previous)
}

#[cfg(unix)]
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum PendingPublicationSubject {
    Page { page_node_key: String, revision_id: String },
    Site { site_context: String, manifest_hash: String },
}

#[cfg(unix)]
#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct PendingPublication {
    new_release: ReleasePathBuf,
    previous: Option<ReleasePathBuf>,
    #[serde(flatten)]
    subject: PendingPublicationSubject,
    artifact_key: String,
}

#[cfg(unix)]
impl PendingPublication {
    fn page_identity(&self) -> Result<(&str, &str), String> {
        match &self.subject {
            PendingPublicationSubject::Page { page_node_key, revision_id } => Ok((page_node_key, revision_id)),
            PendingPublicationSubject::Site { .. } => Err("expected page publication journal".into()),
        }
    }
}

#[cfg(unix)]
fn native_journal_matches(
    journal: &PendingPublication,
    release: &ReleasePath,
    delivery_key: &str,
    page_node_key: &str,
    revision_id: &str,
) -> bool {
    journal.new_release == release
        && journal.artifact_key == format!("publishing-{delivery_key}")
        && journal.page_identity().ok() == Some((page_node_key, revision_id))
}

#[cfg(unix)]
fn pending_publication_path(public: &ReleasePath) -> Result<ReleasePathBuf, String> {
    Ok(public.parent().ok_or("public output path has no parent")?
        .join(".alegria-pending-publication.json"))
}

#[cfg(unix)]
fn write_pending_publication(
    path: &ReleasePath,
    pending: &PendingPublication,
) -> Result<(), String> {
    use std::io::Write;
    let content = serde_json::to_vec(pending)
        .map_err(|err| format!("serialize pending publication: {err}"))?;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|err| format!("pending publication must first be reconciled: {err}"))?;
    file.write_all(&content)
        .and_then(|_| file.sync_all())
        .map_err(|err| format!("persist pending publication: {err}"))?;
    Ok(())
}

#[cfg(unix)]
fn read_pending_publication(path: &ReleasePath) -> Result<PendingPublication, String> {
    let metadata = std::fs::symlink_metadata(path)
        .map_err(|err| format!("inspect pending publication: {err}"))?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err("pending publication must be a regular file".into());
    }
    serde_json::from_slice(
        &std::fs::read(path).map_err(|err| format!("read pending publication: {err}"))?,
    )
    .map_err(|err| format!("parse pending publication: {err}"))
}

#[cfg(unix)]
fn pending_first_identity_matches(
    journal: &PendingPublication,
    release: &ReleasePath,
    page_node_key: &str,
    revision_id: &str,
    artifact_key: &str,
) -> bool {
    journal.previous.is_none()
        && journal.new_release == release
        && journal.page_identity().ok() == Some((page_node_key, revision_id))
        && journal.artifact_key == artifact_key
}

// An uncommitted first deployment may already be publicly serving the exact
// approved immutable release. Establish that fact without deploying again or
// changing CMS status. Called under the existing site-wide publication lock.
#[cfg(unix)]
async fn verify_pending_first_publication(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    public: &ReleasePath,
    journal: &PendingPublication,
    delivery: &dyn PublicReleaseDelivery,
) -> Result<(), DomainError> {
    if journal.previous.is_some()
        || std::fs::read_link(public).ok().as_deref() != Some(journal.new_release.as_path())
    {
        return Err(validation_failure("first publication journal/live pointer mismatch"));
    }
    let (page_key, revision_id) = journal.page_identity().map_err(validation_failure)?;
    // Serialize with human-decision writes until this publication transaction
    // ends. An older cached approval cannot override a new review decision.
    sqlx::query("LOCK TABLE site.cms_approval_decisions IN SHARE MODE")
        .execute(&mut **tx)
        .await
        .map_err(classify_sqlx)?;
    let row: Option<(String, String)> = sqlx::query_as(
        r#"
        SELECT a.artifact_uri, a.manifest_json->>'run_id'
        FROM site.cms_pages p
        JOIN site.cms_page_revisions r ON r.revision_id = p.current_revision_id
        JOIN site.publish_artifacts a ON a.revision_id = r.revision_id
                                      AND a.page_node_key = p.page_node_key
        WHERE p.page_node_key = $1 AND r.revision_id = $2 AND a.artifact_key = $3
          AND p.current_status IN ('approved','blocked')
          AND r.revision_status IN ('approved','blocked')
          AND a.status IN ('built_pending_validation','blocked')
          AND a.manifest_json->>'run_id' IS NOT NULL
          AND NOT EXISTS (SELECT 1 FROM site.cms_pages WHERE published_at IS NOT NULL)
          AND (
            SELECT d.decision = 'approved' AND trim(d.actor_role) <> ''
                AND d.actor_role <> 'seo_system'
            FROM site.cms_approval_decisions d
            WHERE d.page_node_key = p.page_node_key AND d.revision_id = r.revision_id
            ORDER BY d.decided_at DESC NULLS LAST, d.created_at DESC
            LIMIT 1
          ) IS TRUE
        FOR UPDATE OF p, r, a
        "#,
    )
    .bind(page_key)
    .bind(revision_id)
    .bind(&journal.artifact_key)
    .fetch_optional(&mut **tx)
    .await
    .map_err(classify_sqlx)?;
    let (candidate_raw, run_id) = row
        .ok_or_else(|| validation_failure("pending first release lacks current human approval or artifact identity"))?;
    let root = std::fs::canonicalize(
        std::env::var("SEO_STATIC_RELEASE_ROOT")
            .map_err(|_| validation_failure("missing release root"))?,
    )
    .map_err(|err| validation_failure(format!("resolve release root: {err}")))?;
    let candidate = std::fs::canonicalize(&candidate_raw)
        .map_err(|err| validation_failure(format!("resolve pending candidate: {err}")))?;
    if candidate.parent() != Some(root.as_path())
        || std::fs::symlink_metadata(&candidate_raw)
            .map_err(|err| validation_failure(format!("inspect pending candidate: {err}")))?
            .file_type().is_symlink()
    {
        return Err(validation_failure("pending candidate is not a canonical release-root child"));
    }
    let expected_release = root.join(format!(
        "{}-published",
        candidate.file_name().and_then(|n| n.to_str())
            .ok_or_else(|| validation_failure("invalid pending candidate id"))?
    ));
    if journal.new_release != expected_release {
        return Err(validation_failure("pending journal does not name the persisted candidate release"));
    }
    let origin_raw = std::env::var("SEO_STATIC_BASE_URL")
        .map_err(|_| validation_failure("missing public origin"))?;
    let origin = publication_origin(&origin_raw).map_err(validation_failure)?;
    let files = publication_files(
        &candidate, page_key, revision_id, &origin_raw, &run_id,
    )
    .map_err(validation_failure)?;
    verify_existing_immutable_release(&expected_release, &files).map_err(validation_failure)?;
    delivery.verify(origin.as_str(), &files).await
        .map_err(|err| validation_failure(err.to_string()))?;
    Ok(())
}

#[cfg(unix)]
fn deploy_cloudflare_static_release(
    release: &ReleasePath,
    previous: Option<&ReleasePath>,
) -> Result<(), String> {
    deploy_cloudflare_static_release_mode(release, CloudflareDeploymentMode::Legacy { previous })
}

#[cfg(unix)]
enum CloudflareDeploymentMode<'a> {
    Legacy { previous: Option<&'a ReleasePath> },
    UploadOnly { origin: &'a str },
}

#[cfg(unix)]
fn deploy_cloudflare_static_release_mode(
    release: &ReleasePath,
    mode: CloudflareDeploymentMode<'_>,
) -> Result<(), String> {
    // Deployment is a synchronous critical section under the PostgreSQL
    // advisory lock: cancellation must not leave a detached upload running.
    // The adapter does not accept raw HTML or a candidate directory.
    let release_root = std::env::var("SEO_STATIC_RELEASE_ROOT")
        .map_err(|_| "SEO_STATIC_RELEASE_ROOT must be configured for Cloudflare publication")?;
    let script = std::env::var("SEO_STATIC_DEPLOY_SCRIPT")
        .unwrap_or_else(|_| "/app/automation/deploy_seo_static_cloudflare.py".into());
    let mut command = std::process::Command::new("python3");
    command.arg(script).arg(release)
        .arg("--release-root").arg(release_root).arg("--deploy");
    match mode {
        CloudflareDeploymentMode::Legacy { previous: Some(old) } => {
            command.arg("--previous-release").arg(old);
        }
        CloudflareDeploymentMode::Legacy { previous: None } => {}
        CloudflareDeploymentMode::UploadOnly { origin } => {
            // Child-local binding, not a mutable process environment or
            // a hostname supplied by the release content.
            command.arg("--upload-only").env("SEO_STATIC_BASE_URL", origin);
        }
    }
    let result = command.output().map_err(|err| format!("start Cloudflare deployment: {err}"))?;
    if !result.status.success() {
        // Only our fixed stage markers are exported. Never log provider CLI
        // stdout/stderr, which may contain account details or credentials.
        let stdout = String::from_utf8_lossy(&result.stdout);
        let stage = stdout.lines().filter_map(|line| {
            let value = line.strip_prefix("SEO_CLOUDFLARE_STAGE=")?;
            matches!(value, "preflight" | "prepare_assets" | "build" | "asset_gate" | "upload" | "https_readback" | "rollback")
                .then_some(value)
        }).last().unwrap_or("unknown");
        return Err(format!(
            "Cloudflare publication stage={stage} failed with status {}",
            result.status
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn require_cloudflare_publication_backend() -> Result<(), String> {
    if std::env::var("SEO_STATIC_PUBLISH_BACKEND").ok().as_deref()
        != Some("cloudflare_workers_static_assets")
    {
        return Err("SEO_STATIC_PUBLISH_BACKEND must be cloudflare_workers_static_assets".into());
    }
    // Reject missing deployment prerequisites *before* switching a live link,
    // especially for a first site with no previously deployed version.
    for name in [
        "CLOUDFLARE_ACCOUNT_ID",
        "CLOUDFLARE_API_TOKEN",
        "SEO_STATIC_RELEASE_ROOT",
    ] {
        if std::env::var(name).ok().is_none_or(|value| value.trim().is_empty()) {
            return Err(format!("required Cloudflare publication setting missing: {name}"));
        }
    }
    let script = std::env::var("SEO_STATIC_DEPLOY_SCRIPT")
        .unwrap_or_else(|_| "/app/automation/deploy_seo_static_cloudflare.py".into());
    if !ReleasePath::new(&script).is_file() {
        return Err("native Cloudflare deployment adapter is unavailable".into());
    }
    Ok(())
}

#[cfg(not(unix))]
fn require_cloudflare_publication_backend() -> Result<(), String> {
    Err("atomic static deployment requires a Unix filesystem".into())
}

/// The production binding of the narrow Publishing delivery port. No test
/// environment variable or optional Cloudflare bypass is exposed at runtime.
pub struct CloudflareStaticDelivery;

#[async_trait::async_trait]
impl PublicReleaseDelivery for CloudflareStaticDelivery {
    fn preflight(&self) -> Result<(), ReleaseDeliveryError> {
        require_cloudflare_publication_backend().map_err(|detail| ReleaseDeliveryError {
            stage: ReleaseDeliveryStage::Preflight,
            detail,
        })
    }

    #[cfg(unix)]
    fn deploy(&self, release: &ReleasePath, previous: Option<&ReleasePath>)
        -> Result<(), ReleaseDeliveryError> {
        deploy_cloudflare_static_release(release, previous).map_err(|detail| ReleaseDeliveryError {
            stage: ReleaseDeliveryStage::Upload,
            detail,
        })
    }

    #[cfg(not(unix))]
    fn deploy(&self, _release: &ReleasePath, _previous: Option<&ReleasePath>)
        -> Result<(), ReleaseDeliveryError> {
        Err(ReleaseDeliveryError {
            stage: ReleaseDeliveryStage::Upload,
            detail: "atomic static deployment requires a Unix filesystem".into(),
        })
    }

    async fn verify(&self, origin: &str, files: &[PublicReleaseFile])
        -> Result<(), ReleaseDeliveryError> {
        let origin = publication_origin(origin).map_err(|detail| ReleaseDeliveryError {
            stage: ReleaseDeliveryStage::Readback,
            detail,
        })?;
        verify_live_release(&origin, files).await.map_err(|detail| ReleaseDeliveryError {
            stage: ReleaseDeliveryStage::Readback,
            detail,
        })
    }
}

/// The native transport is restricted to the dedicated static Worker
/// namespace, never the MCP Worker or another account. Resolve the name
/// from the exact installed origin, not from caller content.
#[cfg(unix)]
fn native_static_worker_name(origin: &str) -> Result<&str, String> {
    let name = origin.strip_prefix("https://")
        .and_then(|value| value.strip_suffix(".alegria-site.workers.dev"))
        .ok_or("origin must belong to the dedicated static Worker namespace")?;
    let slug = name.strip_prefix("alegria-seo-")
        .ok_or("origin must identify a dedicated static Worker")?;
    if slug.is_empty() || name.len() > 63
        || !slug.as_bytes()[0].is_ascii_alphanumeric()
        || !slug.as_bytes()[slug.len()-1].is_ascii_alphanumeric()
        || !slug.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err("invalid static Worker name".into());
    }
    Ok(name)
}

#[cfg(unix)]
fn require_native_static_destination(origin: &str) -> Result<(), String> {
    require_cloudflare_publication_backend()?;
    native_static_worker_name(origin)?;
    if std::env::var("CLOUDFLARE_ACCOUNT_ID").ok().as_deref()
        != Some("78e5fcb3762c1473113d51838556da74")
    {
        return Err("native static deployment requires the dedicated account".into());
    }
    // Fail before reservation or local activation if the actual installed
    // provider CLI is missing. The command itself rechecks its destination.
    let script = std::env::var("SEO_STATIC_DEPLOY_SCRIPT")
        .unwrap_or_else(|_| "/app/automation/deploy_seo_static_cloudflare.py".into());
    let source = ReleasePath::new(&script).parent().and_then(ReleasePath::parent)
        .ok_or("invalid installed deployment script locator")?;
    if !source.join("infra/cloudflare/seo-static/node_modules/.bin/cf").is_file() {
        return Err("pinned native Cloudflare CLI missing".into());
    }
    Ok(())
}

/// Native independent Publishing binding. Upload acknowledgement is not
/// HTTPS proof. Never delegate an implicit rollback to the provider adapter.
#[cfg(unix)]
pub struct NativeCloudflareStaticDelivery<'a> {
    origin: &'a str,
}

#[cfg(unix)]
impl<'a> NativeCloudflareStaticDelivery<'a> {
    pub fn new(origin: &'a str) -> Self {
        Self { origin }
    }
}

#[cfg(unix)]
#[async_trait::async_trait]
impl PublicReleaseDelivery for NativeCloudflareStaticDelivery<'_> {
    fn preflight(&self) -> Result<(), ReleaseDeliveryError> {
        require_native_static_destination(self.origin).map_err(|detail| ReleaseDeliveryError {
            stage: ReleaseDeliveryStage::Preflight,
            detail,
        })
    }

    fn deploy(&self, release: &ReleasePath, _previous: Option<&ReleasePath>)
        -> Result<(), ReleaseDeliveryError> {
        deploy_cloudflare_static_release_mode(release, CloudflareDeploymentMode::UploadOnly { origin: self.origin })
            .map_err(|detail| ReleaseDeliveryError {
                stage: ReleaseDeliveryStage::Upload,
                detail,
            })
    }

    async fn verify(&self, origin: &str, files: &[PublicReleaseFile])
        -> Result<(), ReleaseDeliveryError> {
        if origin != self.origin {
            return Err(ReleaseDeliveryError {
                stage: ReleaseDeliveryStage::Readback,
                detail: "native delivery destination differs from installed origin".into(),
            });
        }
        CloudflareStaticDelivery.verify(origin, files).await
    }
}

/// Reconcile a native journal under the existing site publication lock.
/// Only a committed exact finalization and independent readback permit
/// deletion. Never upload, restore, or manufacture a delivery receipt here.
#[cfg(unix)]
async fn reconcile_native_publication_journal_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    public: &ReleasePath,
    journal_path: &ReleasePath,
    journal: &PendingPublication,
    site: Option<(&AstroPublicationDestination, &ReleasePath)>,
    delivery: &dyn PublicReleaseDelivery,
) -> Result<bool, DomainError> {
    use seo_steps::publishing_operations::{publishing_content_hash, PublicFileObservationV1};
    let key = journal.artifact_key.strip_prefix("publishing-")
        .ok_or_else(|| validation_failure("not a native publishing journal"))?;
    let release_name = native_release_key(key).map_err(|err| validation_failure(err.to_string()))?;
    let (origin, root) = match site {
        Some((destination, root)) => (destination.origin.clone(), root.to_path_buf()),
        None => (
            std::env::var("SEO_STATIC_BASE_URL")
                .map_err(|_| validation_failure("native recovery origin missing"))?,
            ReleasePathBuf::from(std::env::var("SEO_STATIC_RELEASE_ROOT")
                .map_err(|_| validation_failure("native recovery root missing"))?),
        ),
    };
    publication_origin(&origin).map_err(validation_failure)?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('publishing-origin|'||$1,0))")
        .bind(&origin).execute(&mut **tx).await.map_err(classify_sqlx)?;
    let release = root.join(release_name);
    if journal.new_release != release {
        return Err(validation_failure("native recovery journal locator differs"));
    }
    if let PendingPublicationSubject::Site { site_context, manifest_hash } = &journal.subject {
        let (destination, _) = site.ok_or_else(|| validation_failure("installed site recovery binding missing"))?;
        if site_context != &format!("site|{}", destination.scope.site_key)
            || public != destination.public_path(&root).as_path()
        {
            return Err(validation_failure("Astro recovery site identity differs"));
        }
        let evidence = postgres_store::cms_evidence::read_astro_journal_evidence(
            &mut **tx, key, &origin, site_context, manifest_hash, &destination.scope.tenant_id,
        ).await.map_err(classify_sqlx)?
            .ok_or_else(|| validation_failure("Astro recovery reservation differs"))?;
        let postgres_store::cms_evidence::AstroJournalEvidence {
            observations: expected, finalized, previous_delivery_key: previous_key,
        } = evidence;
        let previous = previous_key.as_deref()
            .map(|key| native_release_key(key).map(|name| root.join(name)))
            .transpose().map_err(|error| validation_failure(error.to_string()))?;
        if journal.previous != previous {
            return Err(validation_failure("Astro recovery predecessor differs"));
        }
        if !finalized {
            tracing::warn!(delivery_key = key, "Astro publication awaits independent finalization");
            return Ok(false);
        }
        if std::fs::read_link(public).ok().as_deref() != Some(release.as_path()) {
            return Err(validation_failure("Astro finalized site or live pointer differs"));
        }
        let uri = release.to_str().ok_or_else(|| validation_failure("Astro release path encoding"))?;
        let exact = postgres_store::cms_evidence::astro_finalization_matches_current_state(
            &mut **tx, key, uri,
        ).await.map_err(classify_sqlx)?;
        if !exact {
            return Err(validation_failure("Astro finalized CMS or proof differs"));
        }
        let files = read_admitted_astro_deployment(&release, &origin, manifest_hash, &expected)
            .map_err(validation_failure)?;
        delivery.verify(&origin, &files).await.map_err(|err| validation_failure(err.to_string()))?;
        std::fs::remove_file(journal_path)
            .map_err(|err| validation_failure(format!("clear finalized Astro journal: {err}")))?;
        return Ok(true);
    }
    if site.is_some() {
        return Err(validation_failure("site journal cannot impersonate a page release"));
    }
    let (page_key, revision_id) = journal.page_identity().map_err(validation_failure)?;
    let rollback_reserved: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pipeline.publishing_rollback_attempts_v1 WHERE delivery_key=$1)",
    ).bind(key).fetch_one(&mut **tx).await.map_err(classify_sqlx)?;
    if rollback_reserved {
        return Err(validation_failure(
            "retired native rollback journal requires explicit reconciliation; no automatic deployment",
        ));
    }
    // A native pending attempt must exist. Without finalization retain the
    // journal for the original authenticated operation's reconciliation.
    let row: Option<(String, String, String, uuid::Uuid, Json<Vec<PublicFileObservationV1>>, bool)> = sqlx::query_as(
        "SELECT a.page_node_key,a.revision_id,a.materialization_key,d.publication_run_id,a.expected_observations, f.delivery_key IS NOT NULL
         FROM pipeline.publishing_delivery_attempts_v1 d
         JOIN pipeline.publishing_release_admissions_v1 a ON a.admission_key=d.admission_key
         LEFT JOIN pipeline.publishing_finalizations_v1 f ON f.delivery_key=d.delivery_key
         WHERE d.delivery_key=$1 AND d.origin=$2 AND a.origin=$2",
    ).bind(key).bind(&origin).fetch_optional(&mut **tx).await.map_err(classify_sqlx)?;
    let Some((page, revision, materialization, run, Json(expected), finalized)) = row else {
        return Err(validation_failure("native recovery reservation missing"));
    };
    if page != page_key || revision != revision_id {
        return Err(validation_failure("native recovery journal identity differs"));
    }
    if !finalized {
        tracing::warn!(delivery_key = key, "native publishing outcome remains unresolved");
        return Ok(false);
    }
    let manifest_hash: String = sqlx::query_scalar(
        "SELECT pa.manifest_json->>'native_manifest_hash'
         FROM pipeline.publishing_finalizations_v1 f
         JOIN pipeline.publishing_verification_receipts_v1 v ON v.delivery_key=f.delivery_key
         JOIN pipeline.publishing_delivery_attempts_v1 d ON d.delivery_key=f.delivery_key
         JOIN pipeline.publishing_release_admissions_v1 a ON a.admission_key=d.admission_key
         JOIN site.cms_pages p ON p.page_node_key=a.page_node_key AND p.current_revision_id=a.revision_id
         JOIN site.cms_page_revisions r ON r.revision_id=a.revision_id AND r.page_node_key=a.page_node_key
         JOIN site.publish_artifacts pa ON pa.revision_id=r.revision_id AND pa.page_node_key=p.page_node_key
         WHERE f.delivery_key=$1 AND pa.artifact_key=$2 AND pa.artifact_uri=$3 AND pa.status='ready'
           AND p.current_status='published' AND r.revision_status='published'
           AND pa.manifest_json->>'native_delivery_key'=d.delivery_key
           AND pa.manifest_json->>'native_candidate_hash'=a.candidate_hash
           AND pa.manifest_json->>'publication_run_id'=d.publication_run_id::text
           AND v.result_payload->'observations'=a.expected_observations
           AND NOT EXISTS(SELECT 1 FROM pipeline.publishing_delivery_attempts_v1 newer
              WHERE newer.origin=d.origin AND (newer.reserved_at,newer.delivery_key)>(d.reserved_at,d.delivery_key))",
    ).bind(key).bind(&journal.artifact_key).bind(release.to_str().ok_or_else(|| validation_failure("native release path encoding"))?)
        .fetch_one(&mut **tx).await.map_err(classify_sqlx)?;
    if std::fs::read_link(public).ok().as_deref() != Some(release.as_path()) {
        return Err(validation_failure("finalized native release pointer differs"));
    }
    // The stored locator is deterministic; reject malformed private rows
    // before ever reading a path derived from them.
    let candidate_hash = materialization.strip_prefix("candidate-")
        .ok_or_else(|| validation_failure("native recovery materialization locator invalid"))?;
    native_release_key(candidate_hash).map_err(|err| validation_failure(err.to_string()))?;
    let files = publication_files(&root.join(&materialization), &page, &revision, &origin, &run.to_string())
        .map_err(validation_failure)?;
    if expected_public_file_observations(&files) != expected {
        return Err(validation_failure("native recovery expected public bytes differ"));
    }
    let manifest = files.iter().find(|f| f.relative_path == "alegria-static-manifest.json")
        .ok_or_else(|| validation_failure("native recovery manifest absent"))?;
    if publishing_content_hash(&manifest.bytes) != manifest_hash {
        return Err(validation_failure("native recovery private manifest differs"));
    }
    verify_existing_immutable_release(&release, &files).map_err(validation_failure)?;
    delivery.verify(&origin, &files).await.map_err(|err| validation_failure(err.to_string()))?;
    std::fs::remove_file(journal_path)
        .map_err(|err| validation_failure(format!("clear finalized native journal: {err}")))?;
    Ok(true)
}

#[cfg(unix)]
pub(crate) async fn recover_astro_site_journal(
    pool: &PgPool,
    root: &ReleasePath,
    destination: &AstroPublicationDestination,
    delivery: &dyn PublicReleaseDelivery,
) -> Result<(), DomainError> {
    let public = destination.public_path(root);
    let parent = public.parent().ok_or_else(|| validation_failure("Astro site output parent missing"))?;
    match std::fs::symlink_metadata(parent) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        _ => destination.validate_public_parent(root, false).map_err(validation_failure)?,
    }
    let path = pending_publication_path(&public).map_err(validation_failure)?;
    let mut tx = pool.begin().await.map_err(classify_sqlx)?;
    sqlx::query("SELECT pg_advisory_xact_lock(21917, hashtext($1))")
        .bind(public.to_str().ok_or_else(|| validation_failure("Astro public path encoding"))?)
        .execute(&mut *tx).await.map_err(classify_sqlx)?;
    match std::fs::symlink_metadata(&path) {
        Ok(_) => {
            let journal = read_pending_publication(&path).map_err(validation_failure)?;
            reconcile_native_publication_journal_in_tx(&mut tx, &public, &path, &journal,
                Some((destination, root)), delivery).await?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(validation_failure(error.to_string())),
    }
    tx.commit().await.map_err(classify_sqlx)
}

#[cfg(unix)]
pub async fn recover_pending_publication(pool: &PgPool) -> Result<(), DomainError> {
    recover_pending_publication_with_delivery(pool, &CloudflareStaticDelivery).await
}

#[cfg(unix)]
pub async fn recover_pending_publication_with_delivery(
    pool: &PgPool,
    delivery: &dyn PublicReleaseDelivery,
) -> Result<(), DomainError> {
    let public = ReleasePathBuf::from(std::env::var("SEO_STATIC_OUTPUT_DIR")
        .unwrap_or_else(|_| "app/rust/dist/static-site".to_string()));
    let journal_path = pending_publication_path(&public).map_err(validation_failure)?;
    if !journal_path.exists() {
        return Ok(());
    }
    let mut tx = pool.begin().await.map_err(classify_sqlx)?;
    sqlx::query("SELECT pg_advisory_xact_lock(21917, hashtext($1))")
        .bind(public.to_string_lossy().as_ref())
        .execute(&mut *tx)
        .await
        .map_err(classify_sqlx)?;
    if !journal_path.exists() {
        tx.commit().await.map_err(classify_sqlx)?;
        return Ok(());
    }
    let journal = read_pending_publication(&journal_path).map_err(validation_failure)?;
    if journal.artifact_key.starts_with("publishing-") {
        reconcile_native_publication_journal_in_tx(&mut tx, &public, &journal_path, &journal, None, delivery).await?;
        tx.commit().await.map_err(classify_sqlx)?;
        return Ok(());
    }
    let (page_key, revision_id) = journal.page_identity().map_err(validation_failure)?;
    require_legacy_publication_owner_in_tx(
        &mut tx, &std::env::var("SEO_STATIC_BASE_URL").unwrap_or_default(),
    ).await?;
    // Both database state and the file pointer must agree. Never infer
    // commitment from the presence of a ready-looking release directory.
    let committed: bool = sqlx::query_scalar(
        r#"
        SELECT EXISTS(
          SELECT 1 FROM site.cms_pages p
          JOIN site.cms_page_revisions r ON r.revision_id = p.current_revision_id
          JOIN site.publish_artifacts a ON a.revision_id = r.revision_id
          WHERE p.page_node_key = $1 AND p.current_revision_id = $2
            AND p.current_status = 'published'
            AND r.revision_status = 'published'
            AND a.artifact_key = $3 AND a.status = 'ready'
        )
        "#,
    )
    .bind(page_key)
    .bind(revision_id)
    .bind(&journal.artifact_key)
    .fetch_one(&mut *tx)
    .await
    .map_err(classify_sqlx)?;
    let live = match std::fs::read_link(&public) {
        Ok(target) => Some(target),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(validation_failure(format!("read live publication pointer: {err}"))),
    };
    delivery.preflight().map_err(|err| validation_failure(err.to_string()))?;
    use seo_domain::publishing::{LiveReleasePointer, RecoveryAction, RecoveryRefusal};
    let pointer = if live.as_deref() == Some(journal.new_release.as_path()) {
        LiveReleasePointer::Candidate
    } else if live.as_deref() == journal.previous.as_deref() {
        LiveReleasePointer::Previous
    } else {
        LiveReleasePointer::Unknown
    };
    let recovery = seo_domain::publishing::plan_recovery(
        committed, pointer, journal.previous.is_some(),
    ).map_err(|refusal| match refusal {
        RecoveryRefusal::CommittedPointerMismatch =>
            validation_failure("committed publication no longer matches live pointer"),
        RecoveryRefusal::UnknownLivePointer =>
            validation_failure("pending publication has unknown live pointer; manual recovery required"),
    })?;
    match recovery {
        RecoveryAction::ReassertCommitted => {
            // A local symlink is insufficient after a worker crash. Restore the
            // committed Cloudflare version; verify public bytes independently.
            // The journal remains until both external effects are proven.
            delivery.deploy(&journal.new_release, None)
                .map_err(|err| validation_failure(err.to_string()))?;
            let persisted: (String, Json<serde_json::Value>) = sqlx::query_as(
                "SELECT artifact_uri, manifest_json FROM site.publish_artifacts \
                 WHERE artifact_key=$1 AND page_node_key=$2 AND revision_id=$3 AND status='ready'",
            )
            .bind(&journal.artifact_key)
            .bind(page_key)
            .bind(revision_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(classify_sqlx)?;
            let artifact = PublishArtifact {
                artifact_key: journal.artifact_key.clone(),
                artifact_uri: persisted.0,
                manifest_json: persisted.1.0.to_string(),
                ..Default::default()
            };
            verify_committed_release(&artifact, page_key, revision_id, delivery)
                .await.map_err(validation_failure)?;
        }
        RecoveryAction::VerifyPendingFirst => {
            // No safe predecessor: do not claim a release or clear its journal.
            // The original finalizer alone may commit after public readback.
            verify_pending_first_publication(&mut tx, &public, &journal, delivery).await?;
            tx.commit().await.map_err(classify_sqlx)?;
            tracing::info!(
                revision_id = %revision_id,
                "verified pending first release; awaiting canonical finalization"
            );
            return Ok(());
        }
        RecoveryAction::RestorePrevious => {
            let previous = journal.previous.as_deref().ok_or_else(||
                validation_failure("pending publication has no previous release")
            )?;
            delivery.deploy(previous, None)
                .map_err(|err| validation_failure(err.to_string()))?;
            if live.as_deref() == Some(journal.new_release.as_path()) {
                restore_public_release(&public, Some(previous))
                    .map_err(validation_failure)?;
            }
        }
    }
    std::fs::remove_file(&journal_path)
        .map_err(|err| validation_failure(format!("clear reconciled publication journal: {err}")))?;
    tx.commit().await.map_err(classify_sqlx)?;
    Ok(())
}

#[cfg(unix)]
fn restore_public_release(
    public: &ReleasePath,
    previous: Option<&ReleasePath>,
) -> Result<(), String> {
    use std::os::unix::fs::symlink;
    if let Some(previous) = previous {
        let parent = public.parent().ok_or("public path has no parent")?;
        let temp = parent.join(format!(".alegria-rollback-{}", uuid::Uuid::new_v4()));
        symlink(previous, &temp).map_err(|err| format!("create rollback link: {err}"))?;
        std::fs::rename(&temp, public).map_err(|err| format!("restore prior live release: {err}"))
    } else {
        std::fs::remove_file(public).map_err(|err| format!("remove unverified first release: {err}"))
    }
}

async fn verify_live_release(
    origin: &reqwest::Url,
    files: &[ReleaseArtifact],
) -> Result<(), String> {
    observe_live_release(origin, files).await.map(|_| ())
}

fn compare_readback_chunk(expected: &[u8], offset: usize, chunk: &[u8]) -> Result<usize, String> {
    let end = offset.checked_add(chunk.len()).ok_or("public HTTPS content exceeds expected size")?;
    if expected.get(offset..end) != Some(chunk) {
        return Err("public HTTPS content differs from immutable release".into());
    }
    Ok(end)
}

// A route effect is independently observed, never inferred from the
// deployment acknowledgement or the absence of an HTML file.
async fn observe_route_response(
    client: &reqwest::Client,
    url: &reqwest::Url,
    status: reqwest::StatusCode,
    location: Option<&reqwest::Url>,
) -> Result<(), String> {
    let response = client.get(url.clone())
        .header(reqwest::header::ACCEPT_ENCODING, "identity")
        .send().await.map_err(|err| format!("route readback request: {err}"))?;
    if response.url() != url || response.status() != status {
        return Err(format!("route readback mismatch: {} expected {} observed {}",
            url.path(), status.as_u16(), response.status().as_u16()));
    }
    let mut values = response.headers().get_all(reqwest::header::LOCATION).iter();
    match (location, values.next(), values.next()) {
        (None, None, None) => Ok(()),
        (Some(expected), Some(actual), None) if actual.as_bytes() == expected.as_str().as_bytes() => Ok(()),
        _ => Err(format!("route readback Location mismatch: {}", url.path())),
    }
}

// Read the typed projection from the already hash-bound private manifest.
// Older ordinary releases have no route effects. No effect is ever accepted
// from a caller or inferred from a missing file.
async fn observe_manifest_route_effects(
    client: &reqwest::Client,
    origin: &reqwest::Url,
    files: &[ReleaseArtifact],
) -> Result<(), String> {
    use seo_steps::publishing_operations::astro_snapshot::AstroRouteEffectV1;
    #[derive(serde::Deserialize)]
    struct Manifest {
        base_url: String,
        #[serde(default)]
        route_effects: Vec<AstroRouteEffectV1>,
    }
    let mut manifests = files.iter().filter(|file| file.relative_path == "alegria-static-manifest.json");
    let Some(file) = manifests.next() else { return Ok(()); };
    if manifests.next().is_some() || !file.public_route.is_empty() {
        return Err("duplicate or public route effect manifest".into());
    }
    let manifest: Manifest = serde_json::from_slice(&file.bytes)
        .map_err(|err| format!("route effect manifest decode: {err}"))?;
    if manifest.route_effects.is_empty() {
        return Ok(());
    }
    if manifest.base_url != origin.as_str().trim_end_matches('/') || manifest.route_effects.len() > 1024 {
        return Err("route effect origin or count differs".into());
    }
    let checked_url = |path: &str| -> Result<reqwest::Url, String> {
        if !path.starts_with('/') || path.contains("//") || path.contains(['?', '#', '%', '\\'])
            || path.chars().any(|c| c.is_control() || c.is_whitespace())
            || (path != "/" && path.ends_with('/'))
            || path.split('/').any(|part| matches!(part, "." | ".."))
        {
            return Err("invalid canonical route effect path".into());
        }
        let url = origin.join(path).map_err(|err| format!("route effect URL: {err}"))?;
        if url.origin() != origin.origin() || url.query().is_some() || url.fragment().is_some() {
            return Err("foreign route effect URL".into());
        }
        Ok(url)
    };
    let live_paths: std::collections::BTreeSet<_> = files.iter()
        .filter(|file| !file.public_route.is_empty())
        .map(|file| file.public_route.to_lowercase()).collect();
    let mut seen = std::collections::BTreeSet::new();
    for effect in &manifest.route_effects {
        let (source, status, destination) = match effect {
            AstroRouteEffectV1::PermanentRedirect { from_path, to_path } => {
                if !files.iter().any(|file| file.relative_path.ends_with("index.html")
                    && file.public_route == *to_path) {
                    return Err("route effect destination is not a live document".into());
                }
                (from_path, reqwest::StatusCode::MOVED_PERMANENTLY, Some(checked_url(to_path)?))
            }
            AstroRouteEffectV1::Gone { path } => (path, reqwest::StatusCode::GONE, None),
        };
        let key = source.to_lowercase();
        if live_paths.contains(&key) || !seen.insert(key) {
            return Err("route effect source conflicts with live or retired route".into());
        }
        let url = checked_url(source)?;
        observe_route_response(client, &url, status, destination.as_ref()).await?;
        // Directory-style incoming links from older releases must have the
        // same exact effect, without a second redirect or a synthetic 404.
        if source != "/" {
            let alias = origin.join(&format!("{source}/"))
                .map_err(|err| format!("route effect alias: {err}"))?;
            observe_route_response(client, &alias, status, destination.as_ref()).await?;
        }
    }
    Ok(())
}

async fn observe_live_release(
    origin: &reqwest::Url,
    files: &[ReleaseArtifact],
) -> Result<Vec<seo_steps::publishing_operations::PublicFileObservationV1>, String> {
    use seo_steps::publishing_operations::{publishing_content_hash, PublicFileObservationV1};
    let client = reqwest::Client::builder()
        // A canonical public document must itself return 200. Following even
        // a same-origin redirect would prove another route, not this one.
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(20))
        .build().map_err(|err| format!("configure HTTPS readback: {err}"))?;
    let mut observations = Vec::new();
    let mut routes = std::collections::BTreeSet::new();
    for file in files.iter().filter(|item| !item.public_route.is_empty()) {
        if !routes.insert(&file.public_route) {
            return Err("duplicate public readback route".into());
        }
        let url = origin.join(file.public_route.trim_start_matches('/'))
            .map_err(|err| format!("readback URL: {err}"))?;
        if url.origin() != origin.origin() {
            return Err("public readback escaped configured origin".into());
        }
        let mut response = client.get(url.clone())
            .header(reqwest::header::ACCEPT_ENCODING, "identity")
            .send().await.map_err(|err| format!("HTTPS readback request: {err}"))?;
        if response.status() != reqwest::StatusCode::OK {
            return Err(format!("HTTPS readback failed: {} status {}", file.public_route, response.status()));
        }
        if response.url() != &url {
            return Err("public HTTPS response URL differs from canonical route".into());
        }
        let status = response.status().as_u16();
        let mut offset = 0;
        while let Some(chunk) = response.chunk().await.map_err(|err| format!("read public bytes: {err}"))? {
            offset = compare_readback_chunk(&file.bytes, offset, &chunk)
                .map_err(|err| format!("{err}: {}", file.public_route))?;
        }
        if offset != file.bytes.len() {
            return Err(format!("public HTTPS content truncated: {}", file.public_route));
        }
        // Every observed byte has been compared; this digest is therefore
        // exactly the digest of the actual response, not a presumed upload.
        observations.push(PublicFileObservationV1 {
            relative_path: file.relative_path.clone(),
            content_hash: publishing_content_hash(&file.bytes),
            byte_len: offset as u64,
            http_status: status,
        });
    }
    if observations.is_empty() {
        return Err("public readback contains no public files".into());
    }
    observations.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
    observe_manifest_route_effects(&client, origin, files).await?;
    Ok(observations)
}

// The activation guard restores the prior release if DB finalization fails.
// Only a committed DB transaction may disarm it.
struct PublicationActivation<'a> {
    #[cfg(unix)]
    delivery: &'a dyn PublicReleaseDelivery,
    #[cfg(not(unix))]
    _lifetime: std::marker::PhantomData<&'a ()>,
    #[cfg(unix)]
    public_path: ReleasePathBuf,
    #[cfg(unix)]
    previous: Option<ReleasePathBuf>,
    #[cfg(unix)]
    journal_path: ReleasePathBuf,
    #[cfg(unix)]
    remote_activated: bool,
    armed: bool,
}

impl PublicationActivation<'_> {
    // COMMIT may have succeeded even when the database connection drops or the
    // activity is cancelled. Once COMMIT begins, leave the on-disk journal and
    // public pointer intact until the next database-aware reconciliation.
    fn defer_to_recovery(&mut self) {
        self.armed = false;
    }

    fn confirm(&mut self) {
        self.armed = false;
        #[cfg(unix)]
        if let Err(err) = std::fs::remove_file(&self.journal_path) {
            tracing::error!(reason = %err, "committed publication journal awaits startup reconciliation");
        }
    }
}

#[cfg(unix)]
impl Drop for PublicationActivation<'_> {
    fn drop(&mut self) {
        if self.armed {
            if self.remote_activated {
                if let Some(previous) = self.previous.as_deref() {
                    if let Err(err) = self.delivery.deploy(previous, None) {
                        tracing::error!(reason = %err, "remote rollback failed; journal retained for recovery");
                        return;
                    }
                } else {
                    // A first release has no remote predecessor; do not clear
                    // its journal or declare a successful rollback.
                    tracing::error!("first Cloudflare publication has no prior release; manual recovery required");
                    return;
                }
            }
            match restore_public_release(&self.public_path, self.previous.as_deref()) {
                Ok(()) => {
                    if let Err(err) = std::fs::remove_file(&self.journal_path) {
                        tracing::error!(reason = %err, "failed to clear rolled-back publication journal");
                    }
                }
                Err(err) => tracing::error!(reason = %err, "failed to restore prior release after DB failure"),
            }
        }
    }
}

// An uncertain COMMIT may cause the same canonical workflow to retry. The
// committed revision is idempotent only when its immutable files, live pointer
// and public HTTP bytes still match; no new DB event or upload is needed.
#[cfg(unix)]
async fn verify_committed_release(
    artifact: &PublishArtifact,
    page_node_key: &str,
    revision_id: &str,
    delivery: &dyn PublicReleaseDelivery,
) -> Result<(), String> {
    let meta: serde_json::Value = serde_json::from_str(&artifact.manifest_json)
        .map_err(|err| format!("persisted committed metadata: {err}"))?;
    let candidate_raw = meta.get("candidate_output_dir").and_then(|v| v.as_str())
        .ok_or("missing committed candidate path")?;
    let origin_raw = meta.get("base_url").and_then(|v| v.as_str())
        .ok_or("missing committed public origin")?;
    let run_id = meta.get("run_id").and_then(|v| v.as_str())
        .ok_or("missing committed run_id")?;
    if meta.get("page_node_key").and_then(|v| v.as_str()) != Some(page_node_key)
        || meta.get("revision_id").and_then(|v| v.as_str()) != Some(revision_id)
        || artifact.artifact_uri != candidate_raw
    {
        return Err("committed artifact identity mismatch".into());
    }
    publication_origin(origin_raw)?;
    if std::env::var("SEO_STATIC_BASE_URL").ok().as_deref() != Some(origin_raw) {
        return Err("committed public origin differs from configuration".into());
    }
    let candidate = std::fs::canonicalize(candidate_raw)
        .map_err(|err| format!("resolve committed candidate: {err}"))?;
    let files = publication_files(&candidate, page_node_key, revision_id, origin_raw, run_id)?;
    let name = candidate.file_name().and_then(|x| x.to_str())
        .ok_or("invalid committed candidate name")?;
    let release = candidate.with_file_name(format!("{name}-published"));
    verify_existing_immutable_release(&release, &files)?;
    let public = ReleasePathBuf::from(std::env::var("SEO_STATIC_OUTPUT_DIR")
        .unwrap_or_else(|_| "app/rust/dist/static-site".into()));
    if std::fs::read_link(&public).ok().as_deref() != Some(release.as_path()) {
        return Err("committed release no longer matches the public pointer".into());
    }
    delivery.verify(origin_raw, &files).await.map_err(|err| err.to_string())
}

#[cfg(not(unix))]
async fn verify_committed_release(
    _artifact: &PublishArtifact,
    _page_node_key: &str,
    _revision_id: &str,
    _delivery: &dyn PublicReleaseDelivery,
) -> Result<(), String> {
    Err("atomic static deployment requires a Unix filesystem".into())
}

#[cfg(unix)]
async fn promote_and_verify_public_release<'a>(
    artifact: &PublishArtifact,
    page_node_key: &str,
    revision_id: &str,
    allow_first_publication: bool,
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    delivery: &'a dyn PublicReleaseDelivery,
) -> Result<PublicationActivation<'a>, String> {
    let meta: serde_json::Value = serde_json::from_str(&artifact.manifest_json)
        .map_err(|err| format!("persisted candidate metadata: {err}"))?;
    let candidate_raw = meta.get("candidate_output_dir")
        .and_then(|v| v.as_str()).ok_or("missing candidate release path")?;
    let public_raw = meta.get("public_output_dir")
        .and_then(|v| v.as_str()).ok_or("missing public output path")?;
    let origin_raw = meta.get("base_url")
        .and_then(|v| v.as_str()).ok_or("missing public origin")?;
    let run_id = meta.get("run_id")
        .and_then(|v| v.as_str()).ok_or("missing canonical publication run_id")?;
    if meta.get("page_node_key").and_then(|v| v.as_str()) != Some(page_node_key)
        || meta.get("revision_id").and_then(|v| v.as_str()) != Some(revision_id)
        || artifact.artifact_uri != candidate_raw
        || artifact.status != "built_pending_validation"
    {
        return Err("candidate artifact does not match approved page/revision".into());
    }
    let origin = publication_origin(origin_raw)?;
    // No implicit deploy to an unconfigured origin, and never to a placeholder.
    if std::env::var("SEO_STATIC_BASE_URL").ok().as_deref() != Some(origin_raw) {
        return Err("SEO_STATIC_BASE_URL must explicitly name the public HTTPS origin".into());
    }
    // Fail before writing a pending journal when deployment is not configured.
    delivery.preflight().map_err(|err| err.to_string())?;
    let public = ReleasePathBuf::from(public_raw);
    let configured_public = std::env::var("SEO_STATIC_OUTPUT_DIR")
        .unwrap_or_else(|_| "app/rust/dist/static-site".to_string());
    if ReleasePath::new(&configured_public) != public {
        return Err("candidate public output path must equal the configured worker path".into());
    }
    if public.as_os_str().is_empty() {
        return Err("public output path is empty".into());
    }
    let candidate = std::fs::canonicalize(candidate_raw)
        .map_err(|err| format!("candidate release does not exist: {err}"))?;
    if !candidate.is_dir() || public == candidate {
        return Err("candidate must be isolated from live output".into());
    }
    let files = publication_files(&candidate, page_node_key, revision_id, origin_raw, run_id)?;
    let release = create_immutable_release(&candidate, &files)?;
    let journal_path = pending_publication_path(&public)?;
    // A durable first-upload journal can be resumed only by its exact
    // approved candidate. Do not deploy a second version: prove live bytes
    // again under the transaction and let the normal finalizer commit.
    match std::fs::symlink_metadata(&journal_path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => (),
        Ok(_) => {
            let journal = read_pending_publication(&journal_path)?;
            if !allow_first_publication
                || !pending_first_identity_matches(
                    &journal, &release, page_node_key, revision_id, &artifact.artifact_key,
                )
            {
                return Err("pending publication must first be reconciled".into());
            }
            verify_pending_first_publication(tx, &public, &journal, delivery).await
                .map_err(|err| err.to_string())?;
            return Ok(PublicationActivation {
                delivery,
                public_path: public,
                previous: None,
                journal_path,
                remote_activated: true,
                armed: true,
            });
        }
        Err(err) => return Err(format!("inspect pending publication: {err}")),
    }
    let activation = activate_prepared_public_release(
        public, release, journal_path, page_node_key, revision_id,
        &artifact.artifact_key, allow_first_publication, delivery,
    )?;
    delivery.verify(origin.as_str(), &files).await.map_err(|err| err.to_string())?;
    Ok(activation)
}

/// Transport only. The caller holds the existing site publication lock,
/// has independently authenticated the exact candidate and confirmed there
/// is no unresolved journal. Returning an armed guard is not a durable
/// delivery receipt; a future independent owner must commit that state.
#[cfg(unix)]
fn activate_prepared_public_release<'a>(
    public: ReleasePathBuf,
    release: ReleasePathBuf,
    journal_path: ReleasePathBuf,
    page_node_key: &str,
    revision_id: &str,
    artifact_key: &str,
    allow_first_publication: bool,
    delivery: &'a dyn PublicReleaseDelivery,
) -> Result<PublicationActivation<'a>, String> {
    let previous = prepare_public_pointer(&public, allow_first_publication)?;
    let pending = PendingPublication {
        new_release: release.clone(),
        previous: previous.clone(),
        subject: PendingPublicationSubject::Page {
            page_node_key: page_node_key.to_string(),
            revision_id: revision_id.to_string(),
        },
        artifact_key: artifact_key.to_owned(),
    };
    write_pending_publication(&journal_path, &pending)?;
    if let Err(err) = swap_public_release(&public, &release) {
        let _ = std::fs::remove_file(&journal_path);
        return Err(err);
    }
    // Construct the rollback guard before the HTTPS await. The journal also
    // survives a worker/process crash until startup reconciliation.
    let mut activation = PublicationActivation {
        delivery,
        public_path: public,
        previous,
        journal_path,
        remote_activated: false,
        armed: true,
    };
    // Only the explicitly configured native Cloudflare deployment may
    // promote files to the public origin. A local symlink is not deployment.
    activation.remote_activated = true;
    delivery.deploy(&release, activation.previous.as_deref())
        .map_err(|err| err.to_string())?;
    Ok(activation)
}

#[cfg(not(unix))]
async fn promote_and_verify_public_release<'a>(
    _artifact: &PublishArtifact,
    _page_node_key: &str,
    _revision_id: &str,
    _allow_first_publication: bool,
    _tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    _delivery: &'a dyn PublicReleaseDelivery,
) -> Result<PublicationActivation<'a>, String> {
    Err("atomic static deployment requires a Unix filesystem".into())
}

#[cfg(test)]
mod publication_release_tests {
    use super::*;

    // Invoked only by the existing isolated PG/Temporal site-planning E2E,
    // with an exact signed preparation and admission from that fixture.
    // The test executable, not the installed owner, supplies the HTTP port.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    #[ignore = "requires the existing PG site planning acceptance fixture"]
    async fn astro_site_delivery_joint_pg_http() {
        use seo_steps::publishing_operations::{
            astro_snapshot::{AstroDeliveryReceiptV1, AstroReleaseAdmissionV1, AstroRouteEffectV1, PreparedAstroReleaseV1},
            PublishingFailureV1 as F,
        };
        use std::sync::{Arc, Mutex, atomic::{AtomicBool, AtomicUsize, Ordering}};
        use hyper::{Request, Response, StatusCode, body::Incoming, service::service_fn};
        use http_body_util::Full;
        use bytes::Bytes;

        let root = ReleasePathBuf::from(std::env::var_os("SEO_STATIC_RELEASE_ROOT").unwrap());
        let tenant = std::env::var("ALEGRIA_TEST_ASTRO_TENANT").unwrap();
        let context = std::env::var("ALEGRIA_TEST_ASTRO_CONTEXT").unwrap();
        let admission: AstroReleaseAdmissionV1 = serde_json::from_str(
            &std::env::var("ALEGRIA_TEST_ASTRO_ADMISSION").unwrap()).unwrap();
        let prepared: PreparedAstroReleaseV1 = serde_json::from_str(
            &std::env::var("ALEGRIA_TEST_ASTRO_PREPARED").unwrap()).unwrap();
        let run = uuid::Uuid::parse_str(&std::env::var("ALEGRIA_TEST_ASTRO_RUN").unwrap()).unwrap();
        let destination = AstroPublicationDestination {
            scope: admission.request.prepared.scope.clone(),
            origin: admission.origin.clone(),
        };
        assert!(destination.matches(&tenant, &context, &prepared.selection.scope));
        let work = crate::adapters::astro_build_adapter::private_work(
            &root, &admission.request.prepared.dispatch_key).unwrap();
        let files = crate::adapters::astro_build_adapter::verified_delivery_files(
            &work, &tenant, &prepared).unwrap();
        let pool = PgPool::connect(&std::env::var("ALEGRIA_TEST_ASTRO_DATABASE_URL").unwrap()).await.unwrap();
        let public = destination.public_path(&root);
        let journal = pending_publication_path(&public).unwrap();
        let origin = &destination.origin;

        if std::env::var("ALEGRIA_TEST_ASTRO_MODE").unwrap() == "seed_predecessor" {
            // The first release is the existing SQL acceptance fixture. Give
            // that already committed proof its exact physical predecessor.
            // This branch is explicitly fixture setup, NOT a delivery proof.
            let Json(receipt): Json<AstroDeliveryReceiptV1> = sqlx::query_scalar(
                "SELECT r.result_payload FROM pipeline.publishing_delivery_receipts_v1 r
                 JOIN pipeline.publishing_delivery_attempts_v1 d USING(delivery_key)
                 WHERE d.admission_key=$1",
            ).bind(&admission.admission_key).fetch_one(&pool).await.unwrap();
            let release = root.join(native_release_key(&receipt.delivery_key).unwrap());
            let mut connection = pool.acquire().await.unwrap();
            assert!(postgres_store::cms_evidence::astro_finalization_matches_current_state(
                &mut connection, &receipt.delivery_key, release.to_str().unwrap(),
            ).await.unwrap());
            destination.validate_public_parent(&root, true).unwrap();
            assert!(std::fs::symlink_metadata(&public).is_err());
            assert!(!journal.exists());
            write_immutable_release(&release, &files).unwrap();
            assert!(swap_public_release(&public, &release).unwrap().is_none());
            eprintln!("CI_ASTRO_PHYSICAL_PREDECESSOR_FIXTURE=PASS");
            return;
        }
        assert_eq!(std::env::var("ALEGRIA_TEST_ASTRO_MODE").unwrap(), "deliver_verify");
        let previous = std::fs::read_link(&public).unwrap();
        let previous_manifest = std::fs::read(previous.join("alegria-static-manifest.json")).unwrap();

        // Independent local provider storage and real loopback HTTP. Only the
        // private manifest's origin is translated for the production HTTP
        // observer; all public file bytes and route effects are unchanged.
        type Responses = std::collections::BTreeMap<String, (StatusCode, Option<String>, Vec<u8>)>;
        struct HttpPort {
            responses: Arc<Mutex<Responses>>,
            fail_next: Arc<AtomicBool>,
            uploads: AtomicUsize,
            preflights: AtomicUsize,
            loopback: reqwest::Url,
            expected_origin: String,
            routes: Vec<(String, String)>,
        }
        #[async_trait::async_trait]
        impl PublicReleaseDelivery for HttpPort {
            fn preflight(&self) -> Result<(), ReleaseDeliveryError> {
                self.preflights.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
            fn deploy(&self, release: &ReleasePath, _previous: Option<&ReleasePath>)
                -> Result<(), ReleaseDeliveryError> {
                assert_eq!(self.uploads.fetch_add(1, Ordering::SeqCst), 0);
                let mut responses = Responses::new();
                for (relative, route) in &self.routes {
                    responses.insert(route.clone(), (StatusCode::OK, None,
                        std::fs::read(release.join(relative)).unwrap()));
                }
                let manifest: serde_json::Value = serde_json::from_slice(
                    &std::fs::read(release.join("alegria-static-manifest.json")).unwrap()).unwrap();
                let effects: Vec<AstroRouteEffectV1> = serde_json::from_value(manifest["route_effects"].clone()).unwrap();
                for effect in effects {
                    let (path, status, location) = match effect {
                        AstroRouteEffectV1::PermanentRedirect { from_path, to_path } =>
                            (from_path, StatusCode::MOVED_PERMANENTLY, Some(self.loopback.join(&to_path).unwrap().to_string())),
                        AstroRouteEffectV1::Gone { path } => (path, StatusCode::GONE, None),
                    };
                    assert!(responses.insert(path.clone(), (status, location.clone(), Vec::new())).is_none());
                    if path != "/" {
                        assert!(responses.insert(format!("{path}/"), (status, location, Vec::new())).is_none());
                    }
                }
                *self.responses.lock().unwrap() = responses;
                // The provider accepted the bytes but its acknowledgement
                // was lost, and the first independent read is unavailable.
                self.fail_next.store(true, Ordering::SeqCst);
                Err(ReleaseDeliveryError { stage: ReleaseDeliveryStage::Upload, detail: "fixture lost acknowledgement".into() })
            }
            async fn verify(&self, origin: &str, files: &[PublicReleaseFile]) -> Result<(), ReleaseDeliveryError> {
                assert_eq!(origin, self.expected_origin);
                let mut local = files.to_vec();
                let manifest = local.iter_mut().find(|f| f.relative_path=="alegria-static-manifest.json").unwrap();
                assert!(manifest.public_route.is_empty());
                let mut value: serde_json::Value = serde_json::from_slice(&manifest.bytes).unwrap();
                assert_eq!(value["base_url"], origin);
                value["base_url"] = serde_json::json!(self.loopback.as_str().trim_end_matches('/'));
                manifest.bytes = serde_json::to_vec(&value).unwrap();
                verify_live_release(&self.loopback, &local).await.map_err(|detail| ReleaseDeliveryError {
                    stage: ReleaseDeliveryStage::Readback, detail,
                })
            }
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let loopback = reqwest::Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let responses = Arc::new(Mutex::new(Responses::new()));
        let fail_next = Arc::new(AtomicBool::new(false));
        let server_responses = responses.clone();
        let server_fault = fail_next.clone();
        let server = tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                let responses = server_responses.clone();
                let fault = server_fault.clone();
                tokio::spawn(async move {
                    let service = service_fn(move |request: Request<Incoming>| {
                        let response = if fault.swap(false, Ordering::SeqCst) {
                            (StatusCode::SERVICE_UNAVAILABLE, None, Vec::new())
                        } else {
                            responses.lock().unwrap().get(request.uri().path()).cloned()
                                .unwrap_or((StatusCode::NOT_FOUND, None, Vec::new()))
                        };
                        async move {
                            let (status, location, body) = response;
                            let mut builder = Response::builder().status(status);
                            if let Some(location) = location {
                                builder = builder.header(hyper::header::LOCATION, location);
                            }
                            Ok::<_, std::convert::Infallible>(builder.body(Full::new(Bytes::from(body))).unwrap())
                        }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util::rt::TokioIo::new(stream), service).await;
                });
            }
        });
        let port = HttpPort {
            responses, fail_next, uploads: AtomicUsize::new(0), preflights: AtomicUsize::new(0),
            loopback, expected_origin: origin.clone(),
            routes: files.iter().filter(|f| !f.public_route.is_empty())
                .map(|f| (f.relative_path.clone(), f.public_route.clone())).collect(),
        };

        // Known local refusal must leave no committed reservation. Restore
        // only the deliberately displaced fixture link, never a provider effect.
        let foreign = root.join("fixture-foreign-predecessor");
        std::fs::create_dir(&foreign).unwrap();
        swap_public_release(&public, &foreign).unwrap();
        let refused = deliver_admitted_astro_release::<F>(&pool, &tenant, &context, &destination, &root,
            run, &admission, async { Ok(files.clone()) }, &port, false).await;
        assert_eq!(refused.unwrap_err(), F::StaleRelease);
        let attempts: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pipeline.publishing_delivery_attempts_v1 WHERE admission_key=$1",
        ).bind(&admission.admission_key).fetch_one(&pool).await.unwrap();
        assert_eq!(attempts, 0);
        assert_eq!(port.uploads.load(Ordering::SeqCst), 0);
        assert!(!journal.exists());
        assert_eq!(std::fs::read_link(&public).unwrap(), foreign);
        swap_public_release(&public, &previous).unwrap();
        std::fs::remove_dir(&foreign).unwrap();

        let lost = deliver_admitted_astro_release::<F>(&pool, &tenant, &context, &destination, &root,
            run, &admission, async { Ok(files) }, &port, false).await;
        assert_eq!(lost.unwrap_err(), F::ReadbackMismatch);
        let pending = read_pending_publication(&journal).unwrap();
        assert_eq!(pending.previous.as_ref(), Some(&previous));
        let key = pending.artifact_key.strip_prefix("publishing-").unwrap();
        let counts = || sqlx::query_as::<_, (i64,i64,i64)>(
            "SELECT (SELECT count(*) FROM pipeline.publishing_delivery_attempts_v1 WHERE delivery_key=$1),
                    (SELECT count(*) FROM pipeline.publishing_delivery_receipts_v1 WHERE delivery_key=$1),
                    (SELECT count(*) FROM pipeline.publishing_finalizations_v1 WHERE delivery_key=$1)",
        ).bind(key).fetch_one(&pool);
        assert_eq!(counts().await.unwrap(), (1,0,0));
        recover_astro_site_journal(&pool, &root, &destination, &port).await.unwrap();
        assert!(journal.exists());
        assert_eq!(port.uploads.load(Ordering::SeqCst), 1);

        // A reconciliation invocation has no private-file loader or upload
        // capability. Its exact durable tree and public bytes suffice.
        let receipt = deliver_admitted_astro_release::<F>(&pool, &tenant, &context, &destination, &root,
            run, &admission, async { panic!("reconciliation must not load preparation") }, &port, true).await.unwrap();
        assert_eq!(counts().await.unwrap(), (1,1,0));
        assert_eq!(receipt.delivery_key, key);
        port.fail_next.store(true, Ordering::SeqCst);
        assert_eq!(verify_admitted_astro_release(&pool, &tenant, &context, &destination, &root,
            run, &receipt, &port).await.unwrap_err(), F::ReadbackMismatch);
        assert_eq!(counts().await.unwrap(), (1,1,0));
        assert!(journal.exists());
        let proof = verify_admitted_astro_release(&pool, &tenant, &context, &destination, &root,
            run, &receipt, &port).await.unwrap();
        assert_eq!(counts().await.unwrap(), (1,1,1));
        assert_eq!(port.uploads.load(Ordering::SeqCst), 1);
        assert_eq!(port.preflights.load(Ordering::SeqCst), 2);
        assert!(!journal.exists());
        assert_eq!(std::fs::read_link(&public).unwrap(), pending.new_release);
        assert_eq!(std::fs::read(previous.join("alegria-static-manifest.json")).unwrap(), previous_manifest);
        let replay = verify_admitted_astro_release(&pool, &tenant, &context, &destination, &root,
            run, &receipt, &port).await.unwrap();
        assert_eq!(replay, proof);
        assert_eq!(port.uploads.load(Ordering::SeqCst), 1);
        assert!(!journal.exists());
        let mut connection = pool.acquire().await.unwrap();
        assert!(postgres_store::cms_evidence::astro_finalization_matches_current_state(
            &mut connection, key, pending.new_release.to_str().unwrap()).await.unwrap());
        assert_eq!(postgres_store::cms_evidence::read_committed_astro_verification(
            &mut connection, &tenant, &context, origin, &run.to_string(), &receipt,
        ).await.unwrap(), Some(proof));
        server.abort();
        eprintln!("CI_ASTRO_JOINT_PG_HTTP=PASS local_refusal lost_ack readback_denial single_upload committed_cms journal_cleanup replay");
    }

    #[cfg(unix)]
    #[test]
    fn native_journal_requires_exact_release_and_canonical_identity() {
        let key = "a".repeat(64);
        let release = ReleasePathBuf::from(format!("/releases/release-{key}-published"));
        let journal = PendingPublication {
            new_release: release.clone(), previous: None,
            subject: PendingPublicationSubject::Page {
                page_node_key: "page".into(), revision_id: "revision".into(),
            },
            artifact_key: format!("publishing-{key}"),
        };
        assert!(native_journal_matches(&journal, &release, &key, "page", "revision"));
        assert!(!native_journal_matches(&journal, &release, &key, "other", "revision"));
        assert!(!native_journal_matches(&journal, &release, &key, "page", "other"));
        assert!(!native_journal_matches(&journal, &release, &"b".repeat(64), "page", "revision"));
        assert!(!native_journal_matches(&journal, ReleasePath::new("/other"), &key, "page", "revision"));
    }

    #[cfg(unix)]
    #[test]
    fn site_journal_never_impersonates_a_page() {
        let key = "a".repeat(64);
        let release = ReleasePathBuf::from(native_release_key(&key).unwrap());
        let journal = PendingPublication {
            new_release: release.clone(), previous: None,
            subject: PendingPublicationSubject::Site {
                site_context: "site|one".into(), manifest_hash: "b".repeat(64),
            },
            artifact_key: format!("publishing-{key}"),
        };
        let bytes = serde_json::to_vec(&journal).unwrap();
        let decoded: PendingPublication = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(decoded.subject, journal.subject);
        assert!(decoded.page_identity().is_err());
        assert!(!native_journal_matches(&decoded, &release, &key, "site|one", &"b".repeat(64)));
    }

    #[cfg(unix)]
    #[test]
    fn astro_site_destinations_isolate_scope_origin_and_journals() {
        let raw = json!([
            {"scope":{"tenant_id":"tenant","site_key":"travel"},
                "origin":"https://alegria-seo-travel.alegria-site.workers.dev"},
            {"scope":{"tenant_id":"tenant","site_key":"catalog"},
                "origin":"https://alegria-seo-catalog.alegria-site.workers.dev"}
        ]);
        let bindings = parse_astro_destinations(&raw.to_string()).unwrap();
        let travel = &bindings[0];
        let catalog = &bindings[1];
        assert!(travel.matches("tenant", "site|travel", &travel.scope));
        assert!(!travel.matches("tenant", "site|catalog", &catalog.scope));
        assert!(!travel.matches("foreign", "site|travel", &travel.scope));
        let root = ReleasePath::new("/var/lib/alegria/releases");
        assert_ne!(travel.public_path(root), catalog.public_path(root));
        assert_ne!(
            pending_publication_path(&travel.public_path(root)).unwrap(),
            pending_publication_path(&catalog.public_path(root)).unwrap()
        );
        let mut duplicate = raw.clone();
        duplicate[1]["origin"] = duplicate[0]["origin"].clone();
        assert!(parse_astro_destinations(&duplicate.to_string()).is_err());
        let mut duplicate_site = raw.clone();
        duplicate_site[1]["scope"]["site_key"] = json!("travel");
        assert!(parse_astro_destinations(&duplicate_site.to_string()).is_err());
        let mut foreign = raw;
        foreign[1]["origin"] = json!("https://site-architect-mcp.alegria-site.workers.dev");
        assert!(parse_astro_destinations(&foreign.to_string()).is_err());
        assert!(parse_astro_destinations("[]").unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn native_static_destination_requires_exact_dedicated_worker_namespace() {
        for name in ["alegria-seo-staging", "alegria-seo-second-site"] {
            let origin = format!("https://{name}.alegria-site.workers.dev");
            assert_eq!(native_static_worker_name(&origin).unwrap(), name);
        }
        for origin in [
            "",
            "http://alegria-seo-staging.alegria-site.workers.dev",
            "https://site-architect-mcp.alegria-site.workers.dev",
            "https://alegria-seo-staging.other.workers.dev",
            "https://alegria-seo-staging.alegria-site.workers.dev/",
            "https://alegria-seo-staging.alegria-site.workers.dev:443",
            "https://alegria-seo--invalid.alegria-site.workers.dev",
            "https://alegria-seo-UPPER.alegria-site.workers.dev",
        ] {
            assert!(native_static_worker_name(origin).is_err(), "{origin}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn astro_restart_reconstructs_exact_public_tree_and_refuses_tampering() {
        let root = std::env::temp_dir().join(format!("alegria-astro-recovery-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let release = root.join(native_release_key(&"a".repeat(64)).unwrap());
        let origin = "https://example.test";
        let manifest = serde_json::to_vec(&json!({
            "base_url": origin, "page_count": 2,
            "pages": [
                {"page_node_key":"home","revision_id":"r1","canonical_url_path":"/","status":"published"},
                {"page_node_key":"other","revision_id":"r2","canonical_url_path":"/other","status":"published"}
            ]
        })).unwrap();
        let hash = seo_steps::publishing_operations::publishing_content_hash(&manifest);
        let mut files = vec![
            ReleaseArtifact { relative_path: "alegria-static-manifest.json".into(), public_route: "".into(), bytes: manifest },
            ReleaseArtifact { relative_path: "index.html".into(), public_route: "/".into(), bytes: b"<h1>Home</h1>".to_vec() },
            ReleaseArtifact { relative_path: "other/index.html".into(), public_route: "/other".into(), bytes: b"<h1>Other</h1>".to_vec() },
            ReleaseArtifact { relative_path: "robots.txt".into(), public_route: "/robots.txt".into(), bytes: b"User-agent: *".to_vec() },
            ReleaseArtifact { relative_path: "sitemap.xml".into(), public_route: "/sitemap.xml".into(), bytes: b"<urlset/>".to_vec() },
            ReleaseArtifact { relative_path: "_astro/main.css".into(), public_route: "/_astro/main.css".into(), bytes: b"body{color:red}".to_vec() },
            ReleaseArtifact { relative_path: "media/photo.png".into(), public_route: "/media/photo.png".into(), bytes: vec![0x89,0x50,0x4e,0x47,0xff] },
        ];
        files.sort_by(|a,b| a.relative_path.cmp(&b.relative_path));
        let expected = expected_public_file_observations(&files);
        write_immutable_release(&release,&files).unwrap();
        assert_eq!(read_admitted_astro_deployment(&release,origin,&hash,&expected).unwrap(),files);
        assert!(read_admitted_astro_deployment(&release,"https://other.test",&hash,&expected).is_err());
        assert!(read_admitted_astro_deployment(&release,origin,&"b".repeat(64),&expected).is_err());
        let mut incomplete = expected.clone();
        incomplete.retain(|file| file.relative_path!="other/index.html");
        assert!(read_admitted_astro_deployment(&release,origin,&hash,&incomplete).is_err());
        std::fs::write(release.join("_alegria-private-preview"),b"private").unwrap();
        assert!(read_admitted_astro_deployment(&release,origin,&hash,&expected).is_err());
        std::fs::remove_file(release.join("_alegria-private-preview")).unwrap();
        std::fs::write(release.join("media/photo.png"),[0x89,0x50,0x4e,0x47,0x00]).unwrap();
        assert!(read_admitted_astro_deployment(&release,origin,&hash,&expected).is_err());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn native_release_locator_matches_existing_deployer_and_rejects_forged_paths() {
        let key = "a".repeat(64);
        assert_eq!(native_release_key(&key).unwrap(), format!("release-{key}-published"));
        assert!(native_release_key("../outside").is_err());
        assert!(native_release_key(&"A".repeat(64)).is_err());
    }

    #[test]
    fn public_readback_checks_every_chunk_and_bounds_bytes() {
        let expected = b"abcdef";
        assert_eq!(compare_readback_chunk(expected, 0, b"abc").unwrap(), 3);
        assert_eq!(compare_readback_chunk(expected, 3, b"def").unwrap(), 6);
        assert!(compare_readback_chunk(expected, 3, b"deg").is_err());
        assert!(compare_readback_chunk(expected, 3, b"defg").is_err());
        assert!(compare_readback_chunk(expected, usize::MAX, b"x").is_err());
    }

    #[tokio::test]
    async fn canonical_readback_never_accepts_redirect_or_gone_as_document() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;

        for (status, headers, body) in [
            ("200 OK", "", "exact"),
            ("301 Moved Permanently", "Location: /another\r\n", "exact"),
            ("410 Gone", "", "exact"),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let origin = reqwest::Url::parse(&format!("http://{}/", listener.local_addr().unwrap()))
                .unwrap();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                    .unwrap();
                let mut reader = BufReader::new(&stream);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert!(line.starts_with("GET /topic "));
                loop {
                    line.clear();
                    assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                }
                drop(reader);
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            });
            let file = ReleaseArtifact {
                relative_path: "topic/index.html".into(),
                public_route: "/topic".into(),
                bytes: b"exact".to_vec(),
            };
            let result = observe_live_release(&origin, &[file]).await;
            server.join().unwrap();
            if status.starts_with("200") {
                assert_eq!(result.unwrap()[0].http_status, 200);
            } else {
                assert!(
                    result.unwrap_err().contains(&status[..3]),
                    "the original response status must be observed"
                );
            }
        }
    }

    #[tokio::test]
    async fn route_readback_requires_exact_status_and_single_location() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;

        for (status, location, expected_status, expected_location, valid) in [
            ("301 Moved Permanently", "/guide", reqwest::StatusCode::MOVED_PERMANENTLY, true, true),
            ("301 Moved Permanently", "/wrong", reqwest::StatusCode::MOVED_PERMANENTLY, true, false),
            ("302 Found", "/guide", reqwest::StatusCode::MOVED_PERMANENTLY, true, false),
            ("301 Moved Permanently", "", reqwest::StatusCode::MOVED_PERMANENTLY, true, false),
            ("410 Gone", "", reqwest::StatusCode::GONE, false, true),
            ("404 Not Found", "", reqwest::StatusCode::GONE, false, false),
            ("410 Gone", "/guide", reqwest::StatusCode::GONE, false, false),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let origin = reqwest::Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
            let url = origin.join("old").unwrap();
            let destination = origin.join("guide").unwrap();
            let header = if location.is_empty() { String::new() }
                else { format!("Location: {}\r\n", origin.join(location).unwrap()) };
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
                let mut reader = BufReader::new(&stream);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert!(line.starts_with("GET /old "));
                loop {
                    line.clear();
                    assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                    if line == "\r\n" { break; }
                }
                drop(reader);
                write!(stream, "HTTP/1.1 {status}\r\n{header}Content-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            });
            let client = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(std::time::Duration::from_secs(5)).build().unwrap();
            let result = observe_route_response(&client, &url, expected_status,
                expected_location.then_some(&destination)).await;
            server.join().unwrap();
            assert_eq!(result.is_ok(), valid, "{status} {location}: {result:?}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn astro_public_readback_requires_complete_files_and_route_aliases() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicUsize, Ordering};

        // Test-only provider boundary: persist a copy of the actual activated
        // bytes, separate from the local immutable tree. Verification uses
        // the production HTTP implementation rather than a successful stub.
        struct LoopbackDelivery {
            provider: ReleasePathBuf,
            uploads: AtomicUsize,
        }

        #[async_trait::async_trait]
        impl PublicReleaseDelivery for LoopbackDelivery {
            fn preflight(&self) -> Result<(), ReleaseDeliveryError> {
                Ok(())
            }

            fn deploy(&self, release: &ReleasePath, _previous: Option<&ReleasePath>)
                -> Result<(), ReleaseDeliveryError> {
                self.uploads.fetch_add(1, Ordering::SeqCst);
                for name in ["guide/index.html", "media/photo.png", "robots.txt", "sitemap.xml"] {
                    let target = self.provider.join(name);
                    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
                    std::fs::copy(release.join(name), target).unwrap();
                }
                Ok(())
            }

            async fn verify(&self, origin: &str, files: &[PublicReleaseFile])
                -> Result<(), ReleaseDeliveryError> {
                let origin = reqwest::Url::parse(origin).unwrap();
                verify_live_release(&origin, files).await.map_err(|detail| ReleaseDeliveryError {
                    stage: ReleaseDeliveryStage::Readback,
                    detail,
                })
            }
        }

        // Each attempt is an independent physical HTTP observation of one
        // immutable site release. Never infer completeness from upload ACK,
        // the first successful page, or the canonical route alone.
        for fault in ["missing_asset", "short_asset", "stale_asset", "wrong_alias", "none"] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let origin = reqwest::Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
            let root = std::env::temp_dir().join(format!("alegria-astro-observe-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&root).unwrap();
            let public = root.join("public");
            let journal_path = pending_publication_path(&public).unwrap();
            let delivery = LoopbackDelivery {
                provider: root.join("fixture-provider"),
                uploads: AtomicUsize::new(0),
            };
            let mut predecessor = None;
            let versions = if fault == "none" { 2 } else { 1 };
            for version in 1..=versions {
                let manifest = json!({
                    "base_url": origin.as_str().trim_end_matches('/'),
                    "page_count": 1,
                    "pages": [
                        {"page_node_key":"guide","revision_id":format!("r{version}"),"canonical_url_path":"/guide","status":"published"}
                    ],
                    "route_effects": [
                        {"kind":"permanent_redirect","from_path":"/old","to_path":"/guide"},
                        {"kind":"gone","path":"/retired"}
                    ]
                });
                let files = vec![
                    ReleaseArtifact {
                        relative_path: "guide/index.html".into(),
                        public_route: "/guide".into(),
                        bytes: format!("<h1>Guide revision {version}</h1>").into_bytes(),
                    },
                    ReleaseArtifact {
                        relative_path: "media/photo.png".into(),
                        public_route: "/media/photo.png".into(),
                        bytes: vec![0x89, 0x50, 0x4e, 0x47, version as u8],
                    },
                    ReleaseArtifact {
                        relative_path: "robots.txt".into(),
                        public_route: "/robots.txt".into(),
                        bytes: b"User-agent: *".to_vec(),
                    },
                    ReleaseArtifact {
                        relative_path: "sitemap.xml".into(),
                        public_route: "/sitemap.xml".into(),
                        bytes: b"<urlset/>".to_vec(),
                    },
                    ReleaseArtifact {
                        relative_path: "alegria-static-manifest.json".into(),
                        public_route: String::new(),
                        bytes: serde_json::to_vec(&manifest).unwrap(),
                    },
                ];
                let expected = expected_public_file_observations(&files);
                let key = if version == 1 { "a" } else { "b" }.repeat(64);
                let release = root.join(native_release_key(&key).unwrap());
                let manifest_hash = seo_steps::publishing_operations::publishing_content_hash(
                    &files.last().unwrap().bytes,
                );
                let pending = PendingPublication {
                    new_release: release.clone(),
                    previous: predecessor.clone(),
                    subject: PendingPublicationSubject::Site {
                        site_context: "site|test".into(),
                        manifest_hash: manifest_hash.clone(),
                    },
                    artifact_key: format!("publishing-{key}"),
                };
                activate_reserved_native_release(
                    &public, &journal_path, &pending, true, version == 1,
                    origin.as_str(), &files, &delivery,
                ).await.unwrap();
                assert_eq!(delivery.uploads.load(Ordering::SeqCst), version);
                assert_eq!(std::fs::read_link(&public).unwrap(), release);
                assert_eq!(read_pending_publication(&journal_path).unwrap().previous, predecessor);
                let deployed = read_admitted_astro_deployment(
                    &release, origin.as_str().trim_end_matches('/'), &manifest_hash, &expected,
                ).unwrap();
                let location = format!("Location: {}\r\n", origin.join("guide").unwrap());
                let provider_bytes = |index: usize| std::fs::read(
                    delivery.provider.join(&files[index].relative_path)
                ).unwrap();
                let mut responses = vec![
                    ("/guide", "200 OK", String::new(), provider_bytes(0)),
                    ("/media/photo.png", "200 OK", String::new(), provider_bytes(1)),
                ];
                match fault {
                    "missing_asset" => responses[1].1 = "404 Not Found",
                    "short_asset" => { responses[1].3.pop(); }
                    "stale_asset" => responses[1].3[4] = 0,
                    _ => {
                        responses.push(("/robots.txt", "200 OK", String::new(), provider_bytes(2)));
                        responses.push(("/sitemap.xml", "200 OK", String::new(), provider_bytes(3)));
                        responses.push(("/old", "301 Moved Permanently", location.clone(), Vec::new()));
                        if fault == "wrong_alias" {
                            responses.push(("/old/", "404 Not Found", String::new(), Vec::new()));
                        } else {
                            responses.push(("/old/", "301 Moved Permanently", location, Vec::new()));
                            responses.push(("/retired", "410 Gone", String::new(), Vec::new()));
                            responses.push(("/retired/", "410 Gone", String::new(), Vec::new()));
                        }
                    }
                }

                // Use the existing readback implementation against real loopback
                // HTTP, not a delivery mock returning success. Shutdown is tied
                // to the expected requests, with a bounded join on failure.
                let listener = tokio::net::TcpListener::from_std({
                    let socket = listener.try_clone().unwrap();
                    socket.set_nonblocking(true).unwrap();
                    socket
                }).unwrap();
                let server = tokio::spawn(async move {
                    for (path, status, headers, body) in responses {
                        let (stream, _) = tokio::time::timeout(
                            std::time::Duration::from_secs(5), listener.accept(),
                        ).await.expect("expected readback request").unwrap();
                        tokio::task::spawn_blocking(move || {
                            let mut stream = stream.into_std().unwrap();
                            stream.set_nonblocking(false).unwrap();
                            stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
                            let mut reader = BufReader::new(&stream);
                            let mut line = String::new();
                            reader.read_line(&mut line).unwrap();
                            assert!(line.starts_with(&format!("GET {path} ")), "{line}");
                            loop {
                                line.clear();
                                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                                if line == "\r\n" { break; }
                            }
                            drop(reader);
                            write!(stream, "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
                            stream.write_all(&body).unwrap();
                        }).await.unwrap();
                    }
                });
                // Observe the recovered delivery tree, not the preparation
                // fixture. Missing/short/stale responses must still fail.
                let observed = observe_native_verified_bytes(origin.as_str(), &deployed, &delivery).await;
                server.await.unwrap();
                assert!(journal_path.is_file());
                assert_eq!(delivery.uploads.load(Ordering::SeqCst), version);
                if fault == "none" {
                    assert_eq!(observed.unwrap(), expected);
                    if let Some(previous) = &predecessor {
                        assert_eq!(std::fs::read(previous.join("guide/index.html")).unwrap(),
                            b"<h1>Guide revision 1</h1>");
                    }
                    // Represent a completed SQL finalization for this narrow
                    // physical boundary test. Actual CMS commit and journal
                    // cleanup are not certified by deleting this fixture file.
                    std::fs::remove_file(&journal_path).unwrap();
                    predecessor = Some(release);
                } else {
                    assert!(observed.is_err(), "incomplete site accepted: {fault}");
                }
            }
            std::fs::remove_dir_all(&root).unwrap();
        }
    }

    #[test]
    fn rejects_placeholder_and_unsafe_origins() {
        for origin in [
            "https://example.com", "https://site.test", "http://real.example.org",
            "https://localhost", "https://127.0.0.1",
            "https://user:password@staging.alegria.by", "https://staging.alegria.by/path",
        ] {
            assert!(publication_origin(origin).is_err(), "{origin}");
        }
        assert!(publication_origin("https://staging.alegria.by").is_ok());
    }

    #[test]
    fn candidate_rejects_unapproved_and_missing_pages() {
        let root = std::env::temp_dir().join(format!("alegria-candidate-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("index.html"), b"page").unwrap();
        std::fs::write(root.join("sitemap.xml"), b"sitemap").unwrap();
        std::fs::write(root.join("robots.txt"), b"robots").unwrap();
        let manifest = serde_json::json!({
            "base_url": "https://staging.alegria.by",
            "page_count": 1,
            "pages": [{
                "page_node_key": "page", "revision_id": "revision", "status": "approved",
                "canonical_url_path": "/"
            }]
        });
        std::fs::write(root.join("alegria-static-manifest.json"), manifest.to_string()).unwrap();
        let files = publication_files(
            &root, "page", "revision", "https://staging.alegria.by",
            "9c337079-ae0b-4cb4-b052-bb3a0ca623c1",
        ).unwrap();
        let release_manifest: serde_json::Value = serde_json::from_slice(
            &files.iter().find(|f| f.relative_path == "alegria-static-manifest.json")
                .unwrap().bytes
        ).unwrap();
        assert_eq!(
            release_manifest["publication_run_id"],
            "9c337079-ae0b-4cb4-b052-bb3a0ca623c1",
        );
        assert_eq!(release_manifest["publication_page_node_key"], "page");
        assert_eq!(release_manifest["publication_revision_id"], "revision");
        assert!(publication_files(
            &root, "page", "revision", "https://staging.alegria.by", "not-a-run-id"
        ).is_err());
        assert!(publication_files(&root, "page", "wrong", "https://staging.alegria.by", "9c337079-ae0b-4cb4-b052-bb3a0ca623c1").is_err());
        let mut wrong = manifest;
        wrong["pages"][0]["canonical_url_path"] = serde_json::json!("/missing");
        std::fs::write(root.join("alegria-static-manifest.json"), wrong.to_string()).unwrap();
        assert!(publication_files(&root, "page", "revision", "https://staging.alegria.by", "9c337079-ae0b-4cb4-b052-bb3a0ca623c1").is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn candidate_manifest_cannot_be_an_external_symlink() {
        use std::os::unix::fs::symlink;
        let root = std::env::temp_dir().join(format!(
            "alegria-candidate-manifest-{}",
            uuid::Uuid::new_v4()
        ));
        let candidate = root.join("candidate");
        std::fs::create_dir_all(&candidate).unwrap();
        let outside = root.join("outside.json");
        std::fs::write(
            &outside,
            serde_json::json!({
                "base_url":"https://staging.alegria.by",
                "page_count":1,
                "pages":[{
                    "page_node_key":"page",
                    "revision_id":"revision",
                    "status":"approved",
                    "canonical_url_path":"/"
                }]
            }).to_string(),
        ).unwrap();
        std::fs::write(candidate.join("index.html"), b"page").unwrap();
        std::fs::write(candidate.join("sitemap.xml"), b"sitemap").unwrap();
        std::fs::write(candidate.join("robots.txt"), b"robots").unwrap();
        symlink(&outside, candidate.join("alegria-static-manifest.json")).unwrap();
        assert!(publication_files(
            &candidate,
            "page",
            "revision",
            "https://staging.alegria.by",
            "9c337079-ae0b-4cb4-b052-bb3a0ca623c1",
        ).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn candidate_artifact_rejects_symlinked_parent_directory() {
        use std::os::unix::fs::symlink;
        let root = std::env::temp_dir().join(format!(
            "alegria-candidate-parent-{}",
            uuid::Uuid::new_v4()
        ));
        let candidate = root.join("candidate");
        let outside = root.join("outside");
        std::fs::create_dir_all(&candidate).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("index.html"), b"external").unwrap();
        symlink(&outside, candidate.join("topic")).unwrap();
        assert!(release_file(&candidate, "topic/index.html", "/topic").is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn immutable_release_replay_rejects_extra_files_and_tampered_marker() {
        let root = std::env::temp_dir().join(format!(
            "alegria-release-replay-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let candidate = root.join("candidate");
        std::fs::create_dir(&candidate).unwrap();
        let files = vec![ReleaseArtifact {
            relative_path: "index.html".into(),
            public_route: "/".into(),
            bytes: b"approved".to_vec(),
        }];
        let release = create_immutable_release(&candidate, &files).unwrap();
        assert_eq!(create_immutable_release(&candidate, &files).unwrap(), release);

        std::fs::write(release.join("obsolete.html"), b"not approved").unwrap();
        assert!(create_immutable_release(&candidate, &files).is_err());
        std::fs::remove_file(release.join("obsolete.html")).unwrap();

        std::fs::write(release.join(".alegria_static_site"), b"tampered").unwrap();
        assert!(create_immutable_release(&candidate, &files).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn reserved_release_lost_acknowledgement_never_uploads_twice() {
        use seo_steps::publishing_operations::PublishingFailureV1 as F;
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct LostAcknowledgement {
            uploads: AtomicUsize,
            readbacks: AtomicUsize,
            complete: std::sync::atomic::AtomicBool,
        }

        #[async_trait::async_trait]
        impl PublicReleaseDelivery for LostAcknowledgement {
            fn preflight(&self) -> Result<(), ReleaseDeliveryError> {
                Ok(())
            }

            fn deploy(&self, release: &ReleasePath, _previous: Option<&ReleasePath>)
                -> Result<(), ReleaseDeliveryError> {
                assert_eq!(std::fs::read(release.join("media/photo.png")).unwrap(), [0, 255, 128, 42]);
                self.uploads.fetch_add(1, Ordering::SeqCst);
                Err(ReleaseDeliveryError {
                    stage: ReleaseDeliveryStage::Upload,
                    detail: "test acknowledgement lost".into(),
                })
            }

            async fn verify(&self, _origin: &str, files: &[PublicReleaseFile])
                -> Result<(), ReleaseDeliveryError> {
                assert_eq!(files.len(), 3);
                self.readbacks.fetch_add(1, Ordering::SeqCst);
                if self.complete.load(Ordering::SeqCst) {
                    Ok(())
                } else {
                    Err(ReleaseDeliveryError {
                        stage: ReleaseDeliveryStage::Readback,
                        detail: "test partial public release".into(),
                    })
                }
            }
        }

        let root = std::env::temp_dir().join(format!("alegria-native-activation-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let public = root.join("live");
        let journal = pending_publication_path(&public).unwrap();
        let key = "a".repeat(64);
        let release = root.join(native_release_key(&key).unwrap());
        let expected = PendingPublication {
            new_release: release.clone(),
            previous: None,
            subject: PendingPublicationSubject::Site {
                site_context: "site|test".into(),
                manifest_hash: "b".repeat(64),
            },
            artifact_key: format!("publishing-{key}"),
        };
        let files = vec![
            ReleaseArtifact { relative_path: "index.html".into(), public_route: "/".into(), bytes: b"<h1>Astro</h1>".to_vec() },
            ReleaseArtifact { relative_path: "_astro/main.css".into(), public_route: "/_astro/main.css".into(), bytes: b"body{margin:0}".to_vec() },
            ReleaseArtifact { relative_path: "media/photo.png".into(), public_route: "/media/photo.png".into(), bytes: vec![0,255,128,42] },
        ];
        let delivery = LostAcknowledgement {
            uploads: AtomicUsize::new(0),
            readbacks: AtomicUsize::new(0),
            complete: std::sync::atomic::AtomicBool::new(false),
        };
        let origin = "https://example.test";
        assert!(matches!(
            activate_reserved_native_release(&public, &journal, &expected, false, true, origin, &files, &delivery).await,
            Err(F::DeliveryUnavailable)
        ));
        assert!(!release.exists());
        assert!(!journal.exists());
        assert!(matches!(
            activate_reserved_native_release(&public, &journal, &expected, true, true, origin, &files, &delivery).await,
            Err(F::ReadbackMismatch)
        ));
        assert_eq!(delivery.uploads.load(Ordering::SeqCst), 1);
        assert!(journal.is_file());
        assert_eq!(std::fs::read_link(&public).unwrap(), release);
        assert_eq!(delivery.readbacks.load(Ordering::SeqCst), 1);
        delivery.complete.store(true, Ordering::SeqCst);
        activate_reserved_native_release(&public, &journal, &expected, false, false, origin, &files, &delivery).await.unwrap();
        assert_eq!(delivery.uploads.load(Ordering::SeqCst), 1);
        assert_eq!(delivery.readbacks.load(Ordering::SeqCst), 2);
        std::fs::write(release.join("media/photo.png"), b"changed").unwrap();
        assert!(matches!(
            activate_reserved_native_release(&public, &journal, &expected, false, false, origin, &files, &delivery).await,
            Err(F::ContentMismatch)
        ));
        assert_eq!(delivery.uploads.load(Ordering::SeqCst), 1);
        assert_eq!(delivery.readbacks.load(Ordering::SeqCst), 2);
        assert!(journal.is_file());

        // Restore the exact first release and represent a completed journal
        // cleanup. The next admitted site release has a specific predecessor.
        std::fs::write(release.join("media/photo.png"), [0, 255, 128, 42]).unwrap();
        std::fs::remove_file(&journal).unwrap();
        let second_key = "c".repeat(64);
        let second_release = root.join(native_release_key(&second_key).unwrap());
        let mut second = PendingPublication {
            new_release: second_release.clone(),
            previous: Some(root.join("foreign-predecessor")),
            subject: PendingPublicationSubject::Site {
                site_context: "site|test".into(),
                manifest_hash: "d".repeat(64),
            },
            artifact_key: format!("publishing-{second_key}"),
        };
        let mut second_files = files.clone();
        second_files[0].bytes = b"<h1>Astro updated</h1>".to_vec();

        // A wrong or absent admitted predecessor cannot stage a release,
        // alter the active pointer, write a journal, or call the provider.
        for wrong in [Some(root.join("foreign-predecessor")), None] {
            second.previous = wrong;
            assert!(matches!(
                activate_reserved_native_release(&public, &journal, &second, true, false,
                    origin, &second_files, &delivery).await,
                Err(F::StaleRelease)
            ));
            assert!(!second_release.exists());
            assert!(!journal.exists());
            assert_eq!(std::fs::read_link(&public).unwrap(), release);
            assert_eq!(delivery.uploads.load(Ordering::SeqCst), 1);
            assert_eq!(delivery.readbacks.load(Ordering::SeqCst), 2);
        }

        // The correct predecessor permits one upload. Losing its
        // acknowledgement must not restore or send the previous release.
        second.previous = Some(release.clone());
        activate_reserved_native_release(&public, &journal, &second, true, false,
            origin, &second_files, &delivery).await.unwrap();
        // The second upload lost its ACK too, but exact readback in the
        // original invocation succeeded, so delivery can now be recorded.
        assert_eq!(delivery.readbacks.load(Ordering::SeqCst), 3);
        assert_eq!(delivery.uploads.load(Ordering::SeqCst), 2);
        assert_eq!(std::fs::read_link(&public).unwrap(), second_release);
        assert_eq!(read_pending_publication(&journal).unwrap().previous, Some(release.clone()));
        assert_eq!(std::fs::read(release.join("index.html")).unwrap(), b"<h1>Astro</h1>");
        assert_eq!(std::fs::read(second_release.join("index.html")).unwrap(), b"<h1>Astro updated</h1>");
        activate_reserved_native_release(&public, &journal, &second, false, false,
            origin, &second_files, &delivery).await.unwrap();
        assert_eq!(delivery.uploads.load(Ordering::SeqCst), 2);
        assert_eq!(delivery.readbacks.load(Ordering::SeqCst), 4);
        assert!(journal.is_file());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn astro_acknowledged_delivery_still_requires_independent_readback() {
        use seo_steps::publishing_operations::PublishingFailureV1 as F;
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct AcknowledgedDelivery {
            provider: ReleasePathBuf,
            uploads: AtomicUsize,
            readbacks: AtomicUsize,
        }

        #[async_trait::async_trait]
        impl PublicReleaseDelivery for AcknowledgedDelivery {
            fn preflight(&self) -> Result<(), ReleaseDeliveryError> {
                panic!("readback must not invoke upload preflight");
            }

            fn deploy(&self, release: &ReleasePath, _previous: Option<&ReleasePath>)
                -> Result<(), ReleaseDeliveryError> {
                assert_eq!(self.uploads.fetch_add(1, Ordering::SeqCst), 0);
                std::fs::create_dir(&self.provider).unwrap();
                // The provider acknowledges the upload even though one
                // public asset has not become available yet.
                std::fs::copy(release.join("index.html"), self.provider.join("index.html")).unwrap();
                Ok(())
            }

            async fn verify(&self, _origin: &str, files: &[PublicReleaseFile])
                -> Result<(), ReleaseDeliveryError> {
                self.readbacks.fetch_add(1, Ordering::SeqCst);
                for file in files.iter().filter(|file| !file.public_route.is_empty()) {
                    if std::fs::read(self.provider.join(&file.relative_path)).as_deref().ok()
                        != Some(file.bytes.as_slice())
                    {
                        return Err(ReleaseDeliveryError {
                            stage: ReleaseDeliveryStage::Readback,
                            detail: format!("unconfirmed fixture file: {}", file.relative_path),
                        });
                    }
                }
                Ok(())
            }
        }

        let root = std::env::temp_dir().join(format!("alegria-astro-ack-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let public = root.join("live");
        let journal = pending_publication_path(&public).unwrap();
        let key = "a".repeat(64);
        let release = root.join(native_release_key(&key).unwrap());
        let expected = PendingPublication {
            new_release: release.clone(),
            previous: None,
            subject: PendingPublicationSubject::Site {
                site_context: "site|test".into(),
                manifest_hash: "b".repeat(64),
            },
            artifact_key: format!("publishing-{key}"),
        };
        let files = vec![
            ReleaseArtifact { relative_path: "index.html".into(), public_route: "/".into(),
                bytes: b"<h1>Astro</h1>".to_vec() },
            ReleaseArtifact { relative_path: "photo.png".into(), public_route: "/photo.png".into(),
                bytes: vec![0,255,128,42] },
        ];
        let delivery = AcknowledgedDelivery {
            provider: root.join("fixture-provider"),
            uploads: AtomicUsize::new(0),
            readbacks: AtomicUsize::new(0),
        };
        let origin = "https://example.test";

        // A successful delivery acknowledgement is not verification.
        activate_reserved_native_release(&public, &journal, &expected, true, true,
            origin, &files, &delivery).await.unwrap();
        assert_eq!(delivery.uploads.load(Ordering::SeqCst), 1);
        assert_eq!(delivery.readbacks.load(Ordering::SeqCst), 0);
        let journal_bytes = std::fs::read(&journal).unwrap();
        assert!(matches!(observe_native_verified_bytes(origin, &files, &delivery).await,
            Err(F::ReadbackMismatch)));
        assert!(matches!(activate_reserved_native_release(&public, &journal, &expected,
            false, false, origin, &files, &delivery).await, Err(F::ReadbackMismatch)));
        assert_eq!(std::fs::read(&journal).unwrap(), journal_bytes);

        // Independent later observation, with no second upload.
        std::fs::copy(release.join("photo.png"), delivery.provider.join("photo.png")).unwrap();
        activate_reserved_native_release(&public, &journal, &expected, false, false,
            origin, &files, &delivery).await.unwrap();
        assert_eq!(observe_native_verified_bytes(origin, &files, &delivery).await.unwrap(),
            expected_public_file_observations(&files));
        assert_eq!(delivery.uploads.load(Ordering::SeqCst), 1);
        assert_eq!(delivery.readbacks.load(Ordering::SeqCst), 4);
        assert_eq!(std::fs::read(&journal).unwrap(), journal_bytes);
        assert_eq!(std::fs::read_link(&public).unwrap(), release);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn astro_delivery_process_loss_reconciles_existing_effect_only() {
        use seo_steps::publishing_operations::PublishingFailureV1 as F;

        // Only this test process receives the fixture path. The installed
        // delivery port has no test mode, alternate destination or override.
        const CHILD_ROOT: &str = "ALEGRIA_TEST_CRASHED_ASTRO_DELIVERY_ROOT";
        const CHILD_MODE: &str = "ALEGRIA_TEST_CRASHED_ASTRO_DELIVERY_MODE";
        const LOST_PROCESS: i32 = 73;

        struct FixtureDelivery {
            root: ReleasePathBuf,
            child_mode: Option<String>,
        }

        #[async_trait::async_trait]
        impl PublicReleaseDelivery for FixtureDelivery {
            fn preflight(&self) -> Result<(), ReleaseDeliveryError> {
                Ok(())
            }

            fn deploy(&self, release: &ReleasePath, _previous: Option<&ReleasePath>)
                -> Result<(), ReleaseDeliveryError> {
                let mode = self.child_mode.as_deref().expect("recovery must never upload");
                if mode == "before_effect" {
                    // Journal and local pointer already exist, but no
                    // provider effect has been observed.
                    std::process::exit(LOST_PROCESS);
                }
                assert_eq!(mode, "after_effect");
                let provider = self.root.join("fixture-provider");
                std::fs::create_dir(&provider).unwrap();
                // Real persistent bytes, not a mock successful return. A
                // second upload would fail the exclusive directory creation.
                for name in ["index.html", "media/photo.png"] {
                    let target = provider.join(name);
                    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
                    std::fs::copy(release.join(name), &target).unwrap();
                }
                // Abrupt termination: no ACK and no Rust destructors.
                std::process::exit(LOST_PROCESS);
            }

            async fn verify(&self, _origin: &str, files: &[PublicReleaseFile])
                -> Result<(), ReleaseDeliveryError> {
                assert!(self.child_mode.is_none(), "crashed process returned");
                let provider = self.root.join("fixture-provider");
                for file in files {
                    let actual = std::fs::read(provider.join(&file.relative_path));
                    if actual.as_deref().ok() != Some(file.bytes.as_slice()) {
                        return Err(ReleaseDeliveryError {
                            stage: ReleaseDeliveryStage::Readback,
                            detail: "fixture public bytes not confirmed".into(),
                        });
                    }
                }
                Ok(())
            }
        }

        let release_files = vec![
            ReleaseArtifact { relative_path: "index.html".into(), public_route: "/".into(),
                bytes: b"<h1>Astro release</h1>".to_vec() },
            ReleaseArtifact { relative_path: "media/photo.png".into(), public_route: "/media/photo.png".into(),
                bytes: vec![0,255,128,42] },
        ];
        let identity = |root: &ReleasePath| {
            let key = "a".repeat(64);
            PendingPublication {
                new_release: root.join(native_release_key(&key).unwrap()),
                previous: None,
                subject: PendingPublicationSubject::Site {
                    site_context: "site|test".into(),
                    manifest_hash: "b".repeat(64),
                },
                artifact_key: format!("publishing-{key}"),
            }
        };
        let origin = "https://example.test";

        if let Some(root) = std::env::var_os(CHILD_ROOT) {
            let root = ReleasePathBuf::from(root);
            let public = root.join("live");
            let journal = pending_publication_path(&public).unwrap();
            let delivery = FixtureDelivery {
                root: root.clone(),
                child_mode: Some(std::env::var(CHILD_MODE).unwrap()),
            };
            activate_reserved_native_release(&public, &journal, &identity(&root),
                true, true, origin, &release_files, &delivery).await.unwrap();
            panic!("test child did not terminate at delivery boundary");
        }

        let test_name = format!("{}::astro_delivery_process_loss_reconciles_existing_effect_only",
            module_path!().split_once("::").unwrap().1);
        for mode in ["before_effect", "after_effect"] {
            let root = std::env::temp_dir().join(format!("alegria-astro-crash-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&root).unwrap();
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &test_name, "--nocapture"])
                .env(CHILD_ROOT, &root)
                .env(CHILD_MODE, mode)
                .output().unwrap();
            assert_eq!(child.status.code(), Some(LOST_PROCESS),
                "child must exit inside deployment: {} {}", String::from_utf8_lossy(&child.stdout),
                String::from_utf8_lossy(&child.stderr));
            let expected = identity(&root);
            let public = root.join("live");
            let journal = pending_publication_path(&public).unwrap();
            let journal_bytes = std::fs::read(&journal).unwrap();
            assert_eq!(std::fs::read_link(&public).unwrap(), expected.new_release);
            let persisted = read_pending_publication(&journal).unwrap();
            assert_eq!(persisted.artifact_key, expected.artifact_key);
            assert_eq!(persisted.subject, expected.subject);
            let delivery = FixtureDelivery { root: root.clone(), child_mode: None };

            // The new process sees only the durable reservation and journal.
            // No in-memory send flag or result from the old process survives.
            for _ in 0..2 {
                let result = activate_reserved_native_release(&public, &journal, &expected,
                    false, false, origin, &release_files, &delivery).await;
                if mode == "after_effect" {
                    result.unwrap();
                } else {
                    assert!(matches!(result, Err(F::ReadbackMismatch)));
                    assert!(!root.join("fixture-provider").exists());
                }
                assert_eq!(std::fs::read(&journal).unwrap(), journal_bytes);
                assert_eq!(std::fs::read_link(&public).unwrap(), expected.new_release);
                verify_existing_immutable_release(&expected.new_release, &release_files).unwrap();
            }
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn immutable_writer_rejects_private_and_escaping_paths_before_staging() {
        let root = std::env::temp_dir().join(format!("alegria-release-paths-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let release = root.join("release");
        for name in ["../outside", "media/../../outside", "_alegria-private-preview", ".alegria_static_site", "media//photo.png"] {
            let file = ReleaseArtifact { relative_path: name.into(), public_route: String::new(), bytes: vec![1] };
            assert!(write_immutable_release(&release, &[file]).is_err());
            assert!(!release.exists());
            assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn typed_candidate_materialization_is_immutable_and_not_publication() {
        use seo_steps::publishing_operations::{
            CmsRevisionIdentityV1, ReleasePreviewPageV1, RenderedCandidateV1,
            RenderedReleaseFileV1,
        };
        let root = std::env::temp_dir().join(format!(
            "alegria-typed-materialization-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir(&root).unwrap();
        let candidate = RenderedCandidateV1 {
            revision: CmsRevisionIdentityV1 {
                page_node_key: "page".into(),
                revision_id: "revision".into(),
                draft_key: "draft".into(),
                revision_hash: "a".repeat(64),
            },
            decision_key: "decision".into(),
            scope_signature: "scope".into(),
            builder_version: "builder".into(),
            base_url: "https://example.test".into(),
            files: vec![RenderedReleaseFileV1::from_text(
                "index.html".into(),
                "exact candidate bytes".into(),
            )],
            pages: vec![ReleasePreviewPageV1 {
                page_node_key: "page".into(),
                revision_id: "revision".into(),
                canonical_url_path: "/".into(),
                relative_path: "index.html".into(),
                required_link_paths: Vec::new(),
            }],
        };
        assert!(native_public_release_files(&candidate).is_err());
        let mut complete = candidate.clone();
        for path in ["sitemap.xml", "robots.txt", "alegria-static-manifest.json"] {
            complete.files.push(RenderedReleaseFileV1::from_text(
                path.into(), "metadata".into(),
            ));
        }
        let files = native_public_release_files(&complete).unwrap();
        assert_eq!(files.len(), 4);
        assert_eq!(files.iter().filter(|file| file.public_route.is_empty()).count(), 1);
        complete.files.push(RenderedReleaseFileV1::from_text(
            "unapproved.txt".into(), "unexpected".into(),
        ));
        assert!(native_public_release_files(&complete).is_err());
        let artifact = materialize_publishing_candidate(&root, &candidate).unwrap();
        assert_eq!(
            materialize_publishing_candidate(&root, &candidate).unwrap(),
            artifact
        );
        verify_materialized_publishing_candidate(&root, &artifact).unwrap();
        let mut forged = artifact.clone();
        forged.materialization_key = "../outside".into();
        assert!(verify_materialized_publishing_candidate(&root, &forged).is_err());
        let release = root.join(&artifact.materialization_key);
        std::fs::write(release.join("index.html"), b"modified").unwrap();
        assert!(verify_materialized_publishing_candidate(&root, &artifact).is_err());
        assert!(materialize_publishing_candidate(&root, &candidate).is_err());
        assert!(!root.join("live").exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn pending_first_recovery_requires_exact_identity_and_no_predecessor() {
        let release = ReleasePathBuf::from("/release/candidate-published");
        let mut journal = PendingPublication {
            new_release: release.clone(), previous: None,
            subject: PendingPublicationSubject::Page {
                page_node_key: "page".into(), revision_id: "revision".into(),
            },
            artifact_key: "artifact".into(),
        };
        assert!(pending_first_identity_matches(&journal, &release, "page", "revision", "artifact"));
        assert!(!pending_first_identity_matches(&journal, &release, "other", "revision", "artifact"));
        assert!(!pending_first_identity_matches(&journal, &release, "page", "other", "artifact"));
        assert!(!pending_first_identity_matches(&journal, &release, "page", "revision", "other"));
        assert!(!pending_first_identity_matches(&journal, ReleasePath::new("/other"), "page", "revision", "artifact"));
        journal.previous = Some(ReleasePathBuf::from("/previous"));
        assert!(!pending_first_identity_matches(&journal, &release, "page", "revision", "artifact"));
    }

    #[cfg(unix)]
    #[test]
    fn astro_predecessor_preflight_is_read_only_and_refuses_unmanaged_state() {
        use seo_steps::publishing_operations::PublishingFailureV1 as F;
        use std::os::unix::fs::symlink;

        let root = std::env::temp_dir().join(format!("alegria-astro-preflight-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let public = root.join("public");
        let previous = root.join("previous");
        let other = root.join("other");
        std::fs::create_dir(&previous).unwrap();
        std::fs::create_dir(&other).unwrap();
        assert_eq!(check_astro_public_predecessor(&public, None, true), Ok(()));
        assert!(std::fs::symlink_metadata(&public).is_err());
        assert_eq!(check_astro_public_predecessor(&public, Some(&previous), false), Err(F::StaleRelease));

        std::fs::create_dir(&public).unwrap();
        assert_eq!(check_astro_public_predecessor(&public, None, true), Ok(()));
        assert!(public.is_dir(), "preflight must not remove bootstrap directory");
        std::fs::write(public.join("keep.txt"), b"keep").unwrap();
        assert_eq!(check_astro_public_predecessor(&public, None, true), Err(F::StaleRelease));
        assert_eq!(std::fs::read(public.join("keep.txt")).unwrap(), b"keep");
        std::fs::remove_file(public.join("keep.txt")).unwrap();
        std::fs::remove_dir(&public).unwrap();

        symlink(&other, &public).unwrap();
        assert_eq!(check_astro_public_predecessor(&public, Some(&previous), false), Err(F::StaleRelease));
        assert_eq!(check_astro_public_predecessor(&public, None, true), Err(F::StaleRelease));
        assert_eq!(std::fs::read_link(&public).unwrap(), other);
        std::fs::remove_file(&public).unwrap();
        symlink(&previous, &public).unwrap();
        assert_eq!(check_astro_public_predecessor(&public, Some(&previous), false), Ok(()));
        assert_eq!(std::fs::read_link(&public).unwrap(), previous);
        std::fs::remove_dir(&previous).unwrap();
        assert_eq!(check_astro_public_predecessor(&public, Some(&previous), false), Err(F::StaleRelease));
        assert_eq!(std::fs::read_link(&public).unwrap(), previous);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn first_publication_bootstraps_only_empty_unmanaged_directory() {
        let root = std::env::temp_dir().join(format!("alegria-first-pointer-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let public = root.join("live");
        let release = root.join("release");
        std::fs::create_dir(&release).unwrap();
        std::fs::create_dir(&public).unwrap();
        assert!(prepare_public_pointer(&public, false).is_err());
        std::fs::write(public.join("keep.txt"), b"keep").unwrap();
        assert!(prepare_public_pointer(&public, true).is_err());
        assert_eq!(std::fs::read(public.join("keep.txt")).unwrap(), b"keep");
        std::fs::remove_file(public.join("keep.txt")).unwrap();
        assert!(prepare_public_pointer(&public, true).unwrap().is_none());
        assert!(!public.exists());
        assert!(prepare_public_pointer(&public, false).is_err());
        assert!(swap_public_release(&public, &release).unwrap().is_none());
        assert_eq!(prepare_public_pointer(&public, false).unwrap(), Some(release.clone()));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn immutable_release_switch_and_rollback_preserve_previous_site() {
        let root = std::env::temp_dir().join(format!("alegria-promotion-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let previous_release = root.join("old");
        std::fs::create_dir(&previous_release).unwrap();
        std::fs::write(previous_release.join("index.html"), b"prior").unwrap();
        let candidate = root.join("candidate");
        std::fs::create_dir(&candidate).unwrap();
        let files = vec![ReleaseArtifact {
            relative_path: "index.html".into(), public_route: "/".into(), bytes: b"new".to_vec(),
        }];
        let new_release = create_immutable_release(&candidate, &files).unwrap();
        let public = root.join("live");
        let first = swap_public_release(&public, &previous_release).unwrap();
        assert!(first.is_none());
        let previous = swap_public_release(&public, &new_release).unwrap();
        assert_eq!(std::fs::read(public.join("index.html")).unwrap(), b"new");
        restore_public_release(&public, previous.as_deref()).unwrap();
        assert_eq!(std::fs::read(public.join("index.html")).unwrap(), b"prior");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn cancelled_publication_restores_prior_site_and_clears_journal() {
        let root = std::env::temp_dir().join(format!("alegria-cancel-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let old = root.join("old");
        let new = root.join("new");
        std::fs::create_dir(&old).unwrap();
        std::fs::create_dir(&new).unwrap();
        std::fs::write(old.join("index.html"), b"old").unwrap();
        std::fs::write(new.join("index.html"), b"new").unwrap();
        let live = root.join("live");
        swap_public_release(&live, &old).unwrap();
        let journal = pending_publication_path(&live).unwrap();
        let pending = PendingPublication {
            new_release: new.clone(),
            previous: Some(old.clone()),
            subject: PendingPublicationSubject::Page {
                page_node_key: "page".into(), revision_id: "candidate".into(),
            },
            artifact_key: "artifact".into(),
        };
        write_pending_publication(&journal, &pending).unwrap();
        assert!(write_pending_publication(&journal, &pending).is_err());
        let previous = swap_public_release(&live, &new).unwrap();
        {
            let _activation = PublicationActivation {
                delivery: &CloudflareStaticDelivery,
                public_path: live.clone(),
                previous,
                journal_path: journal.clone(),
                remote_activated: false,
                armed: true,
            };
            assert_eq!(std::fs::read(live.join("index.html")).unwrap(), b"new");
        }
        assert_eq!(std::fs::read(live.join("index.html")).unwrap(), b"old");
        assert!(!journal.exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn committed_publication_keeps_new_site_and_clears_journal() {
        let root = std::env::temp_dir().join(format!("alegria-commit-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let new = root.join("new");
        std::fs::create_dir(&new).unwrap();
        std::fs::write(new.join("index.html"), b"new").unwrap();
        let live = root.join("live");
        let journal = pending_publication_path(&live).unwrap();
        write_pending_publication(&journal, &PendingPublication {
            new_release: new.clone(),
            previous: None,
            subject: PendingPublicationSubject::Page {
                page_node_key: "page".into(), revision_id: "candidate".into(),
            },
            artifact_key: "artifact".into(),
        }).unwrap();
        swap_public_release(&live, &new).unwrap();
        {
            let mut activation = PublicationActivation {
                delivery: &CloudflareStaticDelivery,
                public_path: live.clone(),
                previous: None,
                journal_path: journal.clone(),
                remote_activated: false,
                armed: true,
            };
            activation.confirm();
        }
        assert_eq!(std::fs::read(live.join("index.html")).unwrap(), b"new");
        assert!(!journal.exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn uncertain_commit_preserves_journal_and_public_release_for_recovery() {
        let root = std::env::temp_dir().join(format!("alegria-ambiguous-commit-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let old = root.join("old");
        let new = root.join("new");
        std::fs::create_dir(&old).unwrap();
        std::fs::create_dir(&new).unwrap();
        let live = root.join("live");
        let journal = pending_publication_path(&live).unwrap();
        swap_public_release(&live, &old).unwrap();
        write_pending_publication(&journal, &PendingPublication {
            new_release: new.clone(),
            previous: Some(old.clone()),
            subject: PendingPublicationSubject::Page {
                page_node_key: "page".into(), revision_id: "new-revision".into(),
            },
            artifact_key: "new-artifact".into(),
        }).unwrap();
        let previous = swap_public_release(&live, &new).unwrap();
        {
            let mut receipt = PublicationActivation {
                delivery: &CloudflareStaticDelivery,
                public_path: live.clone(),
                previous,
                journal_path: journal.clone(),
                remote_activated: false,
                armed: true,
            };
            // A cancelled/dropped COMMIT future has an unknown DB result.
            receipt.defer_to_recovery();
        }
        assert_eq!(std::fs::read_link(&live).unwrap(), new);
        assert!(journal.is_file());
        std::fs::remove_dir_all(root).unwrap();
    }
}
