//! Operator-owned immutable raw-byte archive. This is deliberately *below*
//! the source/Temporal receipt boundary: a file existing on disk is not a
//! provider attestation, an authorization grant, or a successful DAG result.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::crawl::NativeSiteCaptureV1;
use crate::transport::NativePageCaptureV1;
use web_fetch_contracts::site_crawl::{
    ArchivedCrawlPageV1, SiteCrawlFailureV1, SiteCrawlResultV1, MAX_CRAWL_RESULT_BYTES_V1,
};

const ARCHIVE_DIRECTORY: &str = "web-page-snapshots-v1";
const MAX_EVIDENCE_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoredPageBytesV1 {
    /// Relative to the trusted operator archive root; never a client URL.
    pub relative_snapshot_key: String,
    pub content_hash: String,
    pub body_bytes: u32,
    /// Immutable source evidence, separately content-addressed under tenant.
    pub relative_evidence_key: String,
    pub robots_evidence_hash: String,
    pub redirect_chain_hash: String,
}

#[derive(Serialize)]
#[serde(deny_unknown_fields)]
struct SourceEvidenceV1<'a> {
    revision: u16,
    visited_urls: &'a [String],
    robots_by_url:
        &'a std::collections::BTreeMap<String, crate::transport::RobotsResponseEvidenceV1>,
}

fn invalid_data(description: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, description)
}

/// Persist only bytes that were received by the pinned-HTTPS transport and
/// whose BLAKE3 digest and length match its checked proof. A randomly named
/// same-directory staging file is synced and then atomically hard-linked to
/// the final content-addressed name; another writer can never overwrite it.
/// The caller still needs a separate authorized, durable Temporal/PG receipt.
pub fn persist_captured_html_v1(
    trusted_archive_root: &Path,
    tenant_id: &str,
    capture: &NativePageCaptureV1,
) -> io::Result<StoredPageBytesV1> {
    if !trusted_archive_root.is_absolute()
        || tenant_id.is_empty()
        || tenant_id.len() > 128
        || tenant_id.trim() != tenant_id
        || tenant_id.chars().any(char::is_control)
    {
        return Err(invalid_data("operator archive root/tenant must be bounded"));
    }
    let result = &capture.checked_transport;
    let digest = blake3::hash(&capture.html_bytes).to_hex().to_string();
    if digest != result.content_hash || capture.html_bytes.len() as u64 != result.decoded_body_bytes
    {
        return Err(invalid_data(
            "captured bytes do not match checked transport result",
        ));
    }
    if result.robots_hashes_by_url.len() != capture.robots_by_url.len()
        || result.robots_hashes_by_url.iter().any(|(url, hash)| {
            capture
                .robots_by_url
                .get(url)
                .is_none_or(|observation| observation.digest() != *hash)
        })
    {
        return Err(invalid_data(
            "robots observation hashes do not match checked policy",
        ));
    }
    let robots_bytes = serde_json::to_vec(&capture.robots_by_url)
        .map_err(|_| invalid_data("robots evidence serialization failed"))?;
    let robots_evidence_hash = blake3::hash(&robots_bytes).to_hex().to_string();
    let redirect_bytes = serde_json::to_vec(&result.visited_urls)
        .map_err(|_| invalid_data("redirect chain serialization failed"))?;
    let redirect_chain_hash = blake3::hash(&redirect_bytes).to_hex().to_string();
    let evidence = SourceEvidenceV1 {
        revision: 1,
        visited_urls: &result.visited_urls,
        robots_by_url: &capture.robots_by_url,
    };
    let evidence_bytes = serde_json::to_vec(&evidence)
        .map_err(|_| invalid_data("source evidence serialization failed"))?;
    let evidence_hash = blake3::hash(&evidence_bytes).to_hex().to_string();
    let body_bytes = u32::try_from(capture.html_bytes.len())
        .map_err(|_| invalid_data("snapshot byte length exceeds u32"))?;
    let tenant_hash = blake3::hash(tenant_id.as_bytes()).to_hex().to_string();
    let rel_dir = PathBuf::from(ARCHIVE_DIRECTORY).join(&tenant_hash);
    let directory = trusted_archive_root.join(&rel_dir);
    // The operator must provision a private, existing root. Creating an
    // arbitrary caller-selected root or following an intermediate symlink
    // could redirect otherwise immutable evidence outside the intended
    // tenant archive. Once the root is private, untrusted principals cannot
    // race the child directory creation below.
    validate_private_archive_root(trusted_archive_root)?;
    create_private_directory(&trusted_archive_root.join(ARCHIVE_DIRECTORY))?;
    create_private_directory(&directory)?;

    let filename = format!("{digest}.html");
    persist_immutable_bytes(&directory, &filename, &digest, &capture.html_bytes)?;
    let evidence_filename = format!("{evidence_hash}.evidence.json");
    persist_immutable_bytes(
        &directory,
        &evidence_filename,
        &evidence_hash,
        &evidence_bytes,
    )?;
    sync_archive_directory(&directory)?;

    let relative_snapshot_key = rel_dir.join(filename).to_string_lossy().replace('\\', "/");
    let relative_evidence_key = rel_dir
        .join(evidence_filename)
        .to_string_lossy()
        .replace('\\', "/");
    Ok(StoredPageBytesV1 {
        relative_snapshot_key,
        content_hash: digest,
        body_bytes,
        relative_evidence_key,
        robots_evidence_hash,
        redirect_chain_hash,
    })
}

/// Only a native traversal can construct this crate-private capture batch.
/// The archive is evidence storage, not a proof of admission or a Temporal
/// receipt. Every page is independently checked by the existing writer.
pub(crate) fn persist_captured_site_v1(
    trusted_archive_root: &Path,
    capture: NativeSiteCaptureV1,
) -> Result<SiteCrawlResultV1, SiteCrawlFailureV1> {
    let mut pages = Vec::with_capacity(capture.pages.len());
    for page in capture.pages {
        let stored =
            persist_captured_html_v1(trusted_archive_root, &capture.tenant_id, &page.capture)
                .map_err(|_| SiteCrawlFailureV1::Archive {
                    target: page.target.clone(),
                })?;
        pages.push(ArchivedCrawlPageV1 {
            target: page.target,
            final_url: page.capture.checked_transport.final_url,
            captured_at_unix_millis: page.captured_at_unix_millis,
            snapshot_key: stored.relative_snapshot_key,
            evidence_key: stored.relative_evidence_key,
            content_hash: stored.content_hash,
            body_bytes: stored.body_bytes,
            robots_evidence_hash: stored.robots_evidence_hash,
            redirect_chain_hash: stored.redirect_chain_hash,
        });
    }
    let result = SiteCrawlResultV1 {
        tenant_id: capture.tenant_id,
        pages,
        progress: capture.progress,
        stop: capture.stop,
    };
    let encoded = serde_json::to_vec(&result).map_err(|_| SiteCrawlFailureV1::ResultTooLarge)?;
    if encoded.len() > MAX_CRAWL_RESULT_BYTES_V1 {
        return Err(SiteCrawlFailureV1::ResultTooLarge);
    }
    Ok(result)
}

/// Validate the private archive before admitting a network effect.
pub fn check_archive_root(root: &Path) -> io::Result<()> {
    if !root.is_absolute() {
        return Err(invalid_data("operator archive root must be absolute"));
    }
    validate_private_archive_root(root)
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReadSourceEvidenceV1 {
    pub revision: u16,
    pub visited_urls: Vec<String>,
    pub robots_by_url: std::collections::BTreeMap<String, crate::transport::RobotsResponseEvidenceV1>,
}

/// Bytes and evidence verified together against an immutable archive reference.
/// Private fields keep callers from constructing an unchecked archive read.
#[derive(Debug)]
pub struct VerifiedArchivedPageV1 {
    html: Vec<u8>,
    evidence: ReadSourceEvidenceV1,
}

impl VerifiedArchivedPageV1 {
    pub fn html(&self) -> &[u8] {
        &self.html
    }

    pub fn evidence(&self) -> &ReadSourceEvidenceV1 {
        &self.evidence
    }
}

struct SnapshotRef<'a> {
    tenant: &'a str,
    source_url: &'a str,
    final_url: &'a str,
    snapshot_key: &'a str,
    evidence_key: &'a str,
    content_hash: &'a str,
    body_bytes: u32,
    robots_hash: &'a str,
    redirect_hash: &'a str,
}

fn canonical_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Recheck content-addressed paths, raw bytes and the complete source
/// evidence. No caller path, symlink or network read can substitute for
/// the originally persisted page. Used before first receipt and readback.
fn read_snapshot(
    root: &Path,
    snapshot: SnapshotRef<'_>,
) -> io::Result<VerifiedArchivedPageV1> {
    check_archive_root(root)?;
    if !canonical_digest(snapshot.content_hash)
        || snapshot.body_bytes > web_fetch_contracts::MAX_RESPONSE_BYTES_V1
    {
        return Err(invalid_data("invalid archived snapshot identity"));
    }
    let tenant = blake3::hash(snapshot.tenant.as_bytes())
        .to_hex()
        .to_string();
    let prefix = format!("{ARCHIVE_DIRECTORY}/{tenant}/");
    let expected_key = format!("{prefix}{}.html", snapshot.content_hash);
    if snapshot.snapshot_key != expected_key {
        return Err(invalid_data("snapshot key differs from tenant and digest"));
    }
    let evidence_hash = snapshot
        .evidence_key
        .strip_prefix(&prefix)
        .and_then(|value| value.strip_suffix(".evidence.json"))
        .filter(|value| canonical_digest(value))
        .ok_or_else(|| invalid_data("evidence key differs from tenant and digest"))?;
    validate_private_archive_root(&root.join(ARCHIVE_DIRECTORY))?;
    validate_private_archive_root(&root.join(ARCHIVE_DIRECTORY).join(&tenant))?;
    let html = root.join(&expected_key);
    let evidence_path = root.join(snapshot.evidence_key);
    if !fs::symlink_metadata(&html)?.file_type().is_file()
        || !fs::symlink_metadata(&evidence_path)?.file_type().is_file()
    {
        return Err(invalid_data("archive entries must be regular files"));
    }
    let html = read_existing(&html, snapshot.content_hash, snapshot.body_bytes as usize)?;
    let evidence_file = File::open(evidence_path)?;
    let evidence_size = evidence_file.metadata()?.len();
    if evidence_size == 0 || evidence_size > MAX_EVIDENCE_BYTES {
        return Err(invalid_data("invalid archive evidence size"));
    }
    let mut bytes = Vec::with_capacity(evidence_size as usize);
    evidence_file
        .take(evidence_size + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 != evidence_size
        || blake3::hash(&bytes).to_hex().as_str() != evidence_hash
    {
        return Err(invalid_data("archive evidence digest mismatch"));
    }
    let evidence: ReadSourceEvidenceV1 =
        serde_json::from_slice(&bytes).map_err(|_| invalid_data("invalid source evidence"))?;
    let canonical =
        serde_json::to_vec(&evidence).map_err(|_| invalid_data("invalid source evidence"))?;
    let robots = serde_json::to_vec(&evidence.robots_by_url)
        .map_err(|_| invalid_data("invalid robots evidence"))?;
    let redirects = serde_json::to_vec(&evidence.visited_urls)
        .map_err(|_| invalid_data("invalid redirect evidence"))?;
    if canonical != bytes
        || evidence.revision != 1
        || evidence.visited_urls.first().map(String::as_str) != Some(snapshot.source_url)
        || evidence.visited_urls.last().map(String::as_str) != Some(snapshot.final_url)
        || evidence.robots_by_url.len() != evidence.visited_urls.len()
        || evidence
            .visited_urls
            .iter()
            .any(|url| !evidence.robots_by_url.contains_key(url))
        || blake3::hash(&robots).to_hex().as_str() != snapshot.robots_hash
        || blake3::hash(&redirects).to_hex().as_str() != snapshot.redirect_hash
    {
        return Err(invalid_data("archive source evidence mismatch"));
    }
    Ok(VerifiedArchivedPageV1 { html, evidence })
}

fn verify_snapshot(root: &Path, snapshot: SnapshotRef<'_>) -> io::Result<()> {
    read_snapshot(root, snapshot).map(|_| ())
}

/// Read exactly one already selected capture without fetching its URL.
/// The caller still must independently verify the Web execution History,
/// database receipt, tenant and registration authority.
pub fn read_selected_capture_v1(
    root: &Path,
    selected: &web_fetch_contracts::operation_owner_schema_json::SelectedWebCaptureV1,
) -> io::Result<VerifiedArchivedPageV1> {
    use web_fetch_contracts::operation_owner_schema_json::SelectedWebCaptureV1;

    let snapshot = match selected {
        SelectedWebCaptureV1::Page(page) => SnapshotRef {
            tenant: &page.tenant_id,
            source_url: &page.source_url,
            final_url: &page.final_url,
            snapshot_key: &page.snapshot_key,
            evidence_key: &page.evidence_key,
            content_hash: &page.content_hash,
            body_bytes: page.body_bytes,
            robots_hash: &page.robots_evidence_hash,
            redirect_hash: &page.redirect_chain_hash,
        },
        SelectedWebCaptureV1::Crawl { tenant_id, page } => SnapshotRef {
            tenant: tenant_id,
            source_url: &page.target.url,
            final_url: &page.final_url,
            snapshot_key: &page.snapshot_key,
            evidence_key: &page.evidence_key,
            content_hash: &page.content_hash,
            body_bytes: page.body_bytes,
            robots_hash: &page.robots_evidence_hash,
            redirect_hash: &page.redirect_chain_hash,
        },
    };
    read_snapshot(root, snapshot)
}

pub fn verify_archived_output_v1(
    root: &Path,
    output: &web_fetch_contracts::operation_owner_schema_json::WebResultV1,
) -> io::Result<()> {
    use web_fetch_contracts::operation_owner_schema_json::WebResultV1;

    match output {
        WebResultV1::Page(page) => verify_snapshot(
            root,
            SnapshotRef {
                tenant: &page.tenant_id,
                source_url: &page.source_url,
                final_url: &page.final_url,
                snapshot_key: &page.snapshot_key,
                evidence_key: &page.evidence_key,
                content_hash: &page.content_hash,
                body_bytes: page.body_bytes,
                robots_hash: &page.robots_evidence_hash,
                redirect_hash: &page.redirect_chain_hash,
            },
        ),
        WebResultV1::Crawl(crawl) => {
            check_archive_root(root)?;
            for page in &crawl.pages {
                verify_snapshot(
                    root,
                    SnapshotRef {
                        tenant: &crawl.tenant_id,
                        source_url: &page.target.url,
                        final_url: &page.final_url,
                        snapshot_key: &page.snapshot_key,
                        evidence_key: &page.evidence_key,
                        content_hash: &page.content_hash,
                        body_bytes: page.body_bytes,
                        robots_hash: &page.robots_evidence_hash,
                        redirect_hash: &page.redirect_chain_hash,
                    },
                )?;
            }
            Ok(())
        }
    }
}

fn persist_immutable_bytes(
    directory: &Path,
    filename: &str,
    digest: &str,
    bytes: &[u8],
) -> io::Result<()> {
    let target = directory.join(filename);
    let random_stage = directory.join(format!(
        ".{digest}.{}.{}.staging",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    let mut staged = create_private_file(&random_stage)?;
    let staged_result = staged.write_all(bytes).and_then(|()| staged.sync_all());
    drop(staged);
    if let Err(error) = staged_result {
        let _ = fs::remove_file(&random_stage);
        return Err(error);
    }

    let publish_result = match fs::hard_link(&random_stage, &target) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            // Content addressing makes an exact match idempotent. Still read
            // back the existing bytes: an attacker or torn old write must not
            // become trusted solely because the filename matches a hash.
            verify_existing(&target, digest, bytes.len())
        }
        Err(error) => Err(error),
    };
    let _ = fs::remove_file(&random_stage);
    publish_result?;
    Ok(())
}

fn verify_existing(target: &Path, digest: &str, body_bytes: usize) -> io::Result<()> {
    read_existing(target, digest, body_bytes).map(|_| ())
}

fn read_existing(target: &Path, digest: &str, body_bytes: usize) -> io::Result<Vec<u8>> {
    let file = File::open(target)?;
    if file.metadata()?.len() != body_bytes as u64 {
        return Err(invalid_data("immutable snapshot collision or torn write"));
    }
    let mut bytes = Vec::with_capacity(body_bytes);
    file.take(body_bytes as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() != body_bytes || blake3::hash(&bytes).to_hex().as_str() != digest {
        return Err(invalid_data(
            "immutable snapshot content differs from digest",
        ));
    }
    Ok(bytes)
}

fn sync_archive_directory(directory: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        File::open(directory)?.sync_all()
    }
    #[cfg(not(unix))]
    {
        // Windows does not expose a portable read-only directory fsync.
        // Both individual files were synced before they were published.
        let _ = directory;
        Ok(())
    }
}

#[cfg(unix)]
fn validate_private_archive_root(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.file_type().is_dir() || metadata.permissions().mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "trusted archive root must be a private directory, never a symlink",
        ));
    }
    Ok(())
}

#[cfg(not(unix))]
fn validate_private_archive_root(path: &Path) -> io::Result<()> {
    if !fs::symlink_metadata(path)?.file_type().is_dir() {
        return Err(invalid_data("operator archive root must be a directory"));
    }
    Ok(())
}

#[cfg(unix)]
fn create_private_directory(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true).mode(0o700).create(path)?;
    // Do not silently reuse a world-writable/symlinked operator archive.
    let metadata = fs::symlink_metadata(path)?;
    use std::os::unix::fs::PermissionsExt;
    if !metadata.file_type().is_dir() || metadata.permissions().mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "archive directory must be private and not a symlink",
        ));
    }
    Ok(())
}

#[cfg(not(unix))]
fn create_private_directory(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)
}

#[cfg(unix)]
fn create_private_file(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
fn create_private_file(path: &Path) -> io::Result<File> {
    OpenOptions::new().write(true).create_new(true).open(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::RobotsResponseEvidenceV1;
    use std::collections::BTreeMap;
    use web_fetch_contracts::runtime_policy::WebFetchTransportResultV1;

    fn capture(bytes: &[u8]) -> NativePageCaptureV1 {
        NativePageCaptureV1 {
            checked_transport: WebFetchTransportResultV1 {
                final_url: "https://www.example.com/".to_owned(),
                content_hash: blake3::hash(bytes).to_hex().to_string(),
                validated_redirects: 0,
                decoded_body_bytes: bytes.len() as u64,
                visited_urls: vec!["https://www.example.com/".into()],
                robots_hashes_by_url: BTreeMap::new(),
            },
            html_bytes: bytes.to_vec(),
            robots_by_url: BTreeMap::new(),
        }
    }

    #[test]
    fn content_addressed_archive_keeps_tenant_and_bytes_immutable() {
        let temp = std::env::temp_dir().join(format!("web-fetch-archive-{}", uuid::Uuid::new_v4()));
        create_private_directory(&temp).unwrap();
        let page = capture(b"<!doctype html><h1>Safe public page</h1>");
        let first = persist_captured_html_v1(&temp, "tenant-a", &page).unwrap();
        let second = persist_captured_html_v1(&temp, "tenant-a", &page).unwrap();
        assert_eq!(first, second);
        assert!(first
            .relative_snapshot_key
            .contains("web-page-snapshots-v1/"));
        assert!(!first.relative_snapshot_key.contains("tenant-a"));
        let absolute = temp.join(&first.relative_snapshot_key);
        assert_eq!(fs::read(&absolute).unwrap(), page.html_bytes);
        let evidence = temp.join(&first.relative_evidence_key);
        assert!(fs::read(evidence).unwrap().starts_with(b"{\"revision\":1"));
        // Tamper detection also protects an existing path with a valid name.
        fs::write(&absolute, b"BAD").unwrap();
        assert!(persist_captured_html_v1(&temp, "tenant-a", &page).is_err());
        fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    fn crawl_archive_uses_exact_existing_writer_and_returns_small_typed_references() {
        use crate::crawl::NativeCrawledPageV1;
        use web_fetch_contracts::site_crawl::{CrawlProgressV1, CrawlStopV1, CrawlTargetV1};
        let root = std::env::temp_dir().join(format!("crawl-archive-{}", uuid::Uuid::new_v4()));
        create_private_directory(&root).unwrap();
        let batch = |tampered: bool| {
            let mut page = capture(b"<h1>Fee</h1>");
            if tampered {
                page.checked_transport.content_hash = "0".repeat(64);
            }
            NativeSiteCaptureV1 {
                tenant_id: "tenant-a".into(),
                pages: vec![NativeCrawledPageV1 {
                    target: CrawlTargetV1 {
                        url: "https://www.example.com/".into(),
                        depth: 0,
                    },
                    capture: page,
                    captured_at_unix_millis: 1000,
                }],
                progress: CrawlProgressV1 {
                    attempted_pages: 1,
                    observed_body_bytes: 12,
                    elapsed_millis: 20,
                    queued_pages: 0,
                },
                stop: CrawlStopV1::FrontierExhausted,
            }
        };
        assert!(matches!(
            persist_captured_site_v1(&root, batch(true)),
            Err(SiteCrawlFailureV1::Archive { .. })
        ));
        let saved = persist_captured_site_v1(&root, batch(false)).unwrap();
        let repeat = persist_captured_site_v1(&root, batch(false)).unwrap();
        assert_eq!(saved, repeat);
        assert_eq!(saved.pages.len(), 1);
        assert_eq!(
            fs::read(root.join(&saved.pages[0].snapshot_key)).unwrap(),
            b"<h1>Fee</h1>"
        );
        assert!(root.join(&saved.pages[0].evidence_key).is_file());
        assert!(!serde_json::to_string(&saved).unwrap().contains("<h1>"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn selected_archive_read_returns_only_verified_html_and_evidence() {
        use web_fetch_contracts::operation_owner_schema_json::SelectedWebCaptureV1;
        use web_fetch_contracts::WebPageSnapshotV1;

        let root = std::env::temp_dir().join(format!("archive-read-{}", uuid::Uuid::new_v4()));
        create_private_directory(&root).unwrap();
        let mut page = capture(b"<html><h1>Fees</h1></html>");
        let url = "https://www.example.com/".to_owned();
        let robots = RobotsResponseEvidenceV1 {
            status_code: 404,
            body: Vec::new(),
        };
        page.checked_transport
            .robots_hashes_by_url
            .insert(url.clone(), robots.digest());
        page.robots_by_url.insert(url.clone(), robots);
        let stored = persist_captured_html_v1(&root, "tenant-a", &page).unwrap();
        let mut snapshot = WebPageSnapshotV1 {
            tenant_id: "tenant-a".into(),
            snapshot_key: stored.relative_snapshot_key,
            evidence_key: stored.relative_evidence_key,
            source_url: url.clone(),
            final_url: url.clone(),
            content_hash: stored.content_hash,
            captured_at_utc: "2026-12-04T00:00:00Z".into(),
            body_bytes: stored.body_bytes,
            robots_evidence_hash: stored.robots_evidence_hash,
            redirect_chain_hash: stored.redirect_chain_hash,
        };
        let read = |snapshot: &WebPageSnapshotV1| {
            read_selected_capture_v1(&root, &SelectedWebCaptureV1::Page(snapshot.clone()))
        };
        let verified = read(&snapshot).unwrap();
        assert_eq!(verified.html(), page.html_bytes);
        assert_eq!(verified.evidence().visited_urls, vec![url.clone()]);
        assert_eq!(verified.evidence().robots_by_url[&url].status_code, 404);
        snapshot.tenant_id = "foreign".into();
        assert!(read(&snapshot).is_err());
        snapshot.tenant_id = "tenant-a".into();
        fs::write(root.join(&snapshot.snapshot_key), b"changed").unwrap();
        assert!(read(&snapshot).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn archive_refuses_unverified_transport_claim() {
        let mut page = capture(b"<html></html>");
        page.checked_transport.content_hash = "00".repeat(32);
        assert!(persist_captured_html_v1(Path::new("/tmp"), "tenant-a", &page).is_err());
    }

    #[test]
    fn archive_stores_independent_robots_and_redirect_evidence() {
        let temp = std::env::temp_dir().join(format!("web-fetch-archive-{}", uuid::Uuid::new_v4()));
        create_private_directory(&temp).unwrap();
        let mut page = capture(b"<html>source</html>");
        let robots = RobotsResponseEvidenceV1 {
            status_code: 200,
            body: b"User-agent: *\nDisallow: /private\n".to_vec(),
        };
        let url = "https://www.example.com/".to_owned();
        page.checked_transport
            .robots_hashes_by_url
            .insert(url.clone(), robots.digest());
        page.robots_by_url.insert(url, robots);
        let first = persist_captured_html_v1(&temp, "tenant-a", &page).unwrap();
        let evidence: serde_json::Value =
            serde_json::from_slice(&fs::read(temp.join(&first.relative_evidence_key)).unwrap())
                .unwrap();
        assert_eq!(evidence["revision"], 1);
        assert_eq!(evidence["visited_urls"][0], "https://www.example.com/");
        assert_eq!(evidence["robots_by_url"].as_object().unwrap().len(), 1);

        let other_tenant = persist_captured_html_v1(&temp, "tenant-b", &page).unwrap();
        assert_ne!(
            first.relative_snapshot_key,
            other_tenant.relative_snapshot_key
        );

        page.robots_by_url.clear();
        assert!(persist_captured_html_v1(&temp, "tenant-a", &page).is_err());
        fs::remove_dir_all(temp).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn untrusted_archive_root_or_intermediate_symlink_never_receives_source_bytes() {
        use std::os::unix::fs::symlink;
        let temp = std::env::temp_dir().join(format!("web-fetch-archive-{}", uuid::Uuid::new_v4()));
        let elsewhere =
            std::env::temp_dir().join(format!("web-fetch-elsewhere-{}", uuid::Uuid::new_v4()));
        create_private_directory(&temp).unwrap();
        create_private_directory(&elsewhere).unwrap();
        let page = capture(b"<html>cannot escape private root</html>");

        let root_alias = temp.with_extension("alias");
        symlink(&temp, &root_alias).unwrap();
        assert_eq!(
            persist_captured_html_v1(&root_alias, "tenant-a", &page)
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );

        let intermediate = temp.join(ARCHIVE_DIRECTORY);
        symlink(&elsewhere, &intermediate).unwrap();
        assert_eq!(
            persist_captured_html_v1(&temp, "tenant-a", &page)
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);

        fs::remove_file(root_alias).unwrap();
        fs::remove_dir_all(temp).unwrap();
        fs::remove_dir_all(elsewhere).unwrap();
    }
}
