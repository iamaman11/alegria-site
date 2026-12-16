//! Operator-owned immutable raw-byte archive. This is deliberately *below*
//! the source/Temporal receipt boundary: a file existing on disk is not a
//! provider attestation, an authorization grant, or a successful DAG result.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::crawl::{NativeCrawledNonPageV2, NativeCrawledPageV1, NativeSiteCaptureV1};
use web_fetch_contracts::runtime_policy::{
    crawl_non_page_reason_v2, WebFetchRedirectHopV1, WebFetchTransportResultV1,
};
use web_fetch_contracts::site_crawl::{
    ArchivedCrawlNonPageV2, ArchivedCrawlPageV1, SiteCrawlFailureV1, SiteCrawlResultV1,
    MAX_CRAWL_RESULT_BYTES_V1,
};
use web_https_transport::{NativePageCaptureV1, NativePdfCaptureV1, RobotsResponseEvidenceV1};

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
struct SourceEvidenceV2<'a> {
    revision: u16,
    status_code: u16,
    content_type: &'a str,
    visited_urls: &'a [String],
    robots_by_url:
        &'a std::collections::BTreeMap<String, web_https_transport::RobotsResponseEvidenceV1>,
    redirect_hops: &'a [WebFetchRedirectHopV1],
    document_body_observed: bool,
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
    persist_document(
        trusted_archive_root,
        tenant_id,
        &capture.checked_transport,
        &capture.html_bytes,
        &capture.robots_by_url,
        DocumentKind::Html,
    )
}

/// Preserve the original PDF bytes with the same writer and evidence format.
pub fn persist_captured_pdf_v1(
    trusted_archive_root: &Path,
    tenant_id: &str,
    capture: &NativePdfCaptureV1,
) -> io::Result<StoredPageBytesV1> {
    persist_document(
        trusted_archive_root,
        tenant_id,
        &capture.checked_transport,
        &capture.pdf_bytes,
        &capture.robots_by_url,
        DocumentKind::Pdf,
    )
}

enum DocumentKind {
    Html,
    Pdf,
}

fn persist_document(
    trusted_archive_root: &Path,
    tenant_id: &str,
    result: &WebFetchTransportResultV1,
    bytes: &[u8],
    robots_by_url: &std::collections::BTreeMap<String, RobotsResponseEvidenceV1>,
    kind: DocumentKind,
) -> io::Result<StoredPageBytesV1> {
    let mime = result
        .content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim();
    let extension = match kind {
        DocumentKind::Html => "html",
        DocumentKind::Pdf => {
            if result.status_code != 200
                || !mime.eq_ignore_ascii_case("application/pdf")
                || !bytes.starts_with(b"%PDF-")
            {
                return Err(invalid_data("capture is not a complete PDF"));
            }
            "pdf"
        }
    };
    let digest = blake3::hash(bytes).to_hex().to_string();
    if digest != result.content_hash || bytes.len() as u64 != result.decoded_body_bytes {
        return Err(invalid_data(
            "captured bytes do not match checked transport result",
        ));
    }
    let body_bytes =
        u32::try_from(bytes.len()).map_err(|_| invalid_data("snapshot byte length exceeds u32"))?;
    let evidence =
        persist_source_evidence(trusted_archive_root, tenant_id, result, robots_by_url, true)?;
    let filename = format!("{digest}.{extension}");
    let directory = trusted_archive_root.join(&evidence.relative_directory);
    persist_immutable_bytes(&directory, &filename, &digest, bytes)?;
    sync_archive_directory(&directory)?;
    Ok(StoredPageBytesV1 {
        relative_snapshot_key: evidence
            .relative_directory
            .join(filename)
            .to_string_lossy()
            .replace('\\', "/"),
        content_hash: digest,
        body_bytes,
        relative_evidence_key: evidence.relative_evidence_key,
        robots_evidence_hash: evidence.robots_evidence_hash,
        redirect_chain_hash: evidence.redirect_chain_hash,
    })
}

struct StoredSourceEvidence {
    relative_directory: PathBuf,
    relative_evidence_key: String,
    robots_evidence_hash: String,
    redirect_chain_hash: String,
}

/// One immutable evidence writer for HTML, PDF and header-only observations.
fn persist_source_evidence(
    trusted_archive_root: &Path,
    tenant_id: &str,
    result: &WebFetchTransportResultV1,
    robots_by_url: &std::collections::BTreeMap<String, RobotsResponseEvidenceV1>,
    document_body_observed: bool,
) -> io::Result<StoredSourceEvidence> {
    if !trusted_archive_root.is_absolute()
        || tenant_id.is_empty()
        || tenant_id.len() > 128
        || tenant_id.trim() != tenant_id
        || tenant_id.chars().any(char::is_control)
    {
        return Err(invalid_data("operator archive root/tenant must be bounded"));
    }
    if result.robots_hashes_by_url.len() != robots_by_url.len()
        || result.robots_hashes_by_url.iter().any(|(url, hash)| {
            robots_by_url
                .get(url)
                .is_none_or(|observation| observation.digest() != *hash)
        })
    {
        return Err(invalid_data(
            "robots observation hashes do not match checked policy",
        ));
    }
    let robots_bytes = serde_json::to_vec(robots_by_url)
        .map_err(|_| invalid_data("robots evidence serialization failed"))?;
    let robots_evidence_hash = blake3::hash(&robots_bytes).to_hex().to_string();
    let redirect_bytes = serde_json::to_vec(&result.visited_urls)
        .map_err(|_| invalid_data("redirect chain serialization failed"))?;
    let redirect_chain_hash = blake3::hash(&redirect_bytes).to_hex().to_string();
    if !result.has_consistent_redirect_trace() {
        return Err(invalid_data("redirect hops differ from checked URL chain"));
    }
    let evidence = SourceEvidenceV2 {
        revision: 2,
        status_code: result.status_code,
        content_type: &result.content_type,
        visited_urls: &result.visited_urls,
        robots_by_url,
        redirect_hops: &result.redirect_hops,
        document_body_observed,
    };
    let evidence_bytes = serde_json::to_vec(&evidence)
        .map_err(|_| invalid_data("source evidence serialization failed"))?;
    let evidence_hash = blake3::hash(&evidence_bytes).to_hex().to_string();
    let tenant_hash = blake3::hash(tenant_id.as_bytes()).to_hex().to_string();
    let rel_dir = PathBuf::from(ARCHIVE_DIRECTORY).join(&tenant_hash);
    let directory = trusted_archive_root.join(&rel_dir);
    // The operator must provision a private, existing root. Creating an
    // arbitrary caller-selected root or following an intermediate symlink
    // could redirect otherwise immutable evidence outside the intended
    // tenant archive. Once the root is private, untrusted principals cannot
    // race the child directory creation below.
    check_archive_root(trusted_archive_root)?;
    create_private_directory(&trusted_archive_root.join(ARCHIVE_DIRECTORY))?;
    create_private_directory(&directory)?;

    let evidence_filename = format!("{evidence_hash}.evidence.json");
    persist_immutable_bytes(
        &directory,
        &evidence_filename,
        &evidence_hash,
        &evidence_bytes,
    )?;
    sync_archive_directory(&directory)?;

    let relative_evidence_key = rel_dir
        .join(evidence_filename)
        .to_string_lossy()
        .replace('\\', "/");
    Ok(StoredSourceEvidence {
        relative_directory: rel_dir,
        relative_evidence_key,
        robots_evidence_hash,
        redirect_chain_hash,
    })
}

pub(crate) fn persist_crawl_non_page_v2(
    root: &Path,
    tenant_id: &str,
    item: NativeCrawledNonPageV2,
) -> Result<ArchivedCrawlNonPageV2, SiteCrawlFailureV1> {
    let capture = item.capture;
    let transport = &capture.checked_transport;
    let failure = || SiteCrawlFailureV1::Archive {
        target: item.target.clone(),
    };
    if transport.decoded_body_bytes != 0
        || transport.content_hash != blake3::hash(b"").to_hex().as_str()
        || !matches!(transport.status_code, 200..=599)
        || matches!(transport.status_code, 301 | 302 | 303 | 307 | 308)
        || crawl_non_page_reason_v2(transport.status_code, &transport.content_type)
            != Some(capture.reason)
    {
        return Err(failure());
    }
    let stored = persist_source_evidence(root, tenant_id, transport, &capture.robots_by_url, false)
        .map_err(|_| failure())?;
    Ok(ArchivedCrawlNonPageV2 {
        target: item.target,
        final_url: capture.checked_transport.final_url,
        captured_at_unix_millis: item.captured_at_unix_millis,
        status_code: capture.checked_transport.status_code,
        content_type: capture.checked_transport.content_type,
        reason: capture.reason,
        redirect_hops: capture.checked_transport.redirect_hops,
        evidence_key: stored.relative_evidence_key,
        robots_evidence_hash: stored.robots_evidence_hash,
        redirect_chain_hash: stored.redirect_chain_hash,
    })
}

/// Only a native traversal can construct this crate-private capture batch.
/// The archive is evidence storage, not a proof of admission or a Temporal
/// receipt. Every page is independently checked by the existing writer.
pub(crate) fn persist_captured_site_v1(
    trusted_archive_root: &Path,
    capture: NativeSiteCaptureV1,
) -> Result<SiteCrawlResultV1, SiteCrawlFailureV1> {
    let pages = persist_captured_pages(trusted_archive_root, &capture.tenant_id, capture.pages)?;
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

pub(crate) fn persist_captured_pages(
    root: &Path,
    tenant_id: &str,
    captured: Vec<NativeCrawledPageV1>,
) -> Result<Vec<ArchivedCrawlPageV1>, SiteCrawlFailureV1> {
    let mut pages = Vec::with_capacity(captured.len());
    for page in captured {
        let stored = persist_captured_html_v1(root, tenant_id, &page.capture).map_err(|_| {
            SiteCrawlFailureV1::Archive {
                target: page.target.clone(),
            }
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
    Ok(pages)
}

pub use web_capture_archive::{
    check_archive_root, read_selected_capture_v1, verify_archived_output_v1,
};
use web_capture_archive::{verify_existing, ARCHIVE_DIRECTORY};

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
    use std::collections::BTreeMap;
    use web_fetch_contracts::runtime_policy::WebFetchTransportResultV1;
    use web_https_transport::RobotsResponseEvidenceV1;

    fn capture(bytes: &[u8]) -> NativePageCaptureV1 {
        NativePageCaptureV1 {
            checked_transport: WebFetchTransportResultV1 {
                final_url: "https://www.example.com/".to_owned(),
                status_code: 200,
                content_type: "text/html".into(),
                content_hash: blake3::hash(bytes).to_hex().to_string(),
                validated_redirects: 0,
                redirect_hops: Vec::new(),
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
        assert!(fs::read(evidence).unwrap().starts_with(b"{\"revision\":2"));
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
        assert_eq!(verified.evidence().status_code, 200);
        assert_eq!(verified.evidence().content_type, "text/html");
        assert_eq!(verified.evidence().robots_by_url[&url].status_code, 404);
        snapshot.tenant_id = "foreign".into();
        assert!(read(&snapshot).is_err());
        snapshot.tenant_id = "tenant-a".into();
        fs::write(root.join(&snapshot.snapshot_key), b"changed").unwrap();
        assert!(read(&snapshot).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn crawl_page_evidence_reads_exact_codes_and_canonical_from_immutable_archive() {
        use crate::crawl::{
            read_crawl_page_evidence_v2, verify_crawl_page_evidence_v2, NativeCrawledPageV1,
        };
        use web_fetch_contracts::operation_owner_schema_json::SelectedWebCaptureV1;
        use web_fetch_contracts::site_crawl::{
            CrawlDiscoveryV2, CrawlDispositionV2, CrawlInventoryV2, CrawlProgressV1,
            CrawlSkippedLinksV2, CrawlStopV1, CrawlTargetV1, SiteCrawlInventoryResultV2,
        };

        let root = std::env::temp_dir().join(format!("crawl-evidence-{}", uuid::Uuid::new_v4()));
        create_private_directory(&root).unwrap();
        let mut page =
            capture(b"<head><base href='/docs/'><link rel='canonical' href='fee'></head>");
        let source = "https://www.example.com/";
        let intermediate = "https://www.example.com/old";
        let final_url = "https://www.example.com/new";
        page.checked_transport.final_url = final_url.into();
        page.checked_transport.status_code = 203;
        page.checked_transport.validated_redirects = 2;
        page.checked_transport.visited_urls =
            vec![source.into(), intermediate.into(), final_url.into()];
        page.checked_transport.redirect_hops = vec![
            WebFetchRedirectHopV1 {
                source_url: source.into(),
                status_code: 301,
                destination_url: intermediate.into(),
            },
            WebFetchRedirectHopV1 {
                source_url: intermediate.into(),
                status_code: 307,
                destination_url: final_url.into(),
            },
        ];
        for url in [source, intermediate, final_url] {
            let robots = RobotsResponseEvidenceV1 {
                status_code: 404,
                body: Vec::new(),
            };
            page.checked_transport
                .robots_hashes_by_url
                .insert(url.into(), robots.digest());
            page.robots_by_url.insert(url.into(), robots);
        }
        page.checked_transport.redirect_hops[0].status_code = 200;
        assert!(persist_captured_html_v1(&root, "tenant-a", &page).is_err());
        page.checked_transport.redirect_hops[0].status_code = 301;
        let target = CrawlTargetV1 {
            url: source.into(),
            depth: 0,
        };
        let observed_body_bytes = page.html_bytes.len() as u32;
        let batch = NativeSiteCaptureV1 {
            tenant_id: "tenant-a".into(),
            pages: vec![NativeCrawledPageV1 {
                target: target.clone(),
                capture: page,
                captured_at_unix_millis: 1000,
            }],
            progress: CrawlProgressV1 {
                attempted_pages: 1,
                observed_body_bytes,
                elapsed_millis: 100,
                queued_pages: 0,
            },
            stop: CrawlStopV1::FrontierExhausted,
        };
        let crawl = persist_captured_site_v1(&root, batch).unwrap();
        let evidence =
            read_crawl_page_evidence_v2(&root, &crawl.tenant_id, &crawl.pages[0]).unwrap();
        assert_eq!(evidence.status_code, 203);
        assert_eq!(evidence.redirect_hops[0].status_code, 301);
        assert_eq!(evidence.redirect_hops[1].status_code, 307);
        assert_eq!(evidence.document_base_url, "https://www.example.com/docs/");
        assert_eq!(
            evidence.canonical_declarations[0].resolved_url.as_deref(),
            Some("https://www.example.com/docs/fee")
        );
        let mut result = SiteCrawlInventoryResultV2 {
            resume_from: None,
            tenant_id: crawl.tenant_id,
            pages: crawl.pages,
            non_pages: Vec::new(),
            progress: crawl.progress,
            stop: crawl.stop,
            inventory: CrawlInventoryV2 {
                discoveries: vec![CrawlDiscoveryV2 {
                    target: target.clone(),
                    discovered_from: None,
                    disposition: CrawlDispositionV2::Attempted,
                }],
                attempt_order: vec![target],
                pending_order: Vec::new(),
                skipped_links: CrawlSkippedLinksV2::default(),
            },
            page_evidence: vec![evidence],
        };
        verify_crawl_page_evidence_v2(&root, &result).unwrap();
        result.page_evidence[0].redirect_hops[1].status_code = 308;
        assert!(verify_crawl_page_evidence_v2(&root, &result).is_err());
        result.page_evidence[0].redirect_hops[1].status_code = 307;
        result.page_evidence[0].canonical_declarations[0].resolved_url = None;
        assert!(verify_crawl_page_evidence_v2(&root, &result).is_err());

        // Historic archive records remain readable, but cannot supply
        // invented HTTP redirect codes for the new operation.
        let mut historical = result.pages[0].clone();
        let evidence_path = root.join(&historical.evidence_key);
        let mut old: web_capture_archive::ReadSourceEvidenceV1 =
            serde_json::from_slice(&fs::read(evidence_path).unwrap()).unwrap();
        old.revision = 1;
        old.redirect_hops = None;
        old.document_body_observed = None;
        let bytes = serde_json::to_vec(&old).unwrap();
        let key = Path::new(&historical.evidence_key)
            .parent()
            .unwrap()
            .join(format!("{}.evidence.json", blake3::hash(&bytes).to_hex()));
        fs::write(root.join(&key), bytes).unwrap();
        historical.evidence_key = key.to_string_lossy().replace('\\', "/");
        let selected = SelectedWebCaptureV1::Crawl {
            tenant_id: result.tenant_id.clone(),
            page: historical.clone(),
        };
        let verified = read_selected_capture_v1(&root, &selected).unwrap();
        assert!(verified.evidence().redirect_hops.is_none());
        assert!(read_crawl_page_evidence_v2(&root, &result.tenant_id, &historical).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn non_page_archive_retains_verified_headers_without_a_body_snapshot() {
        use crate::crawl::verify_crawl_page_evidence_v2;
        use web_capture_archive::verify_crawl_non_page_v2;
        use web_fetch_contracts::runtime_policy::CrawlNonPageReasonV2;
        use web_fetch_contracts::site_crawl::{
            CrawlDiscoveryV2, CrawlDispositionV2, CrawlInventoryV2, CrawlProgressV1,
            CrawlSkippedLinksV2, CrawlStopV1, CrawlTargetV1, SiteCrawlInventoryResultV2,
        };
        use web_https_transport::NativeCrawlNonPageV2;

        let root = std::env::temp_dir().join(format!("crawl-non-page-{}", uuid::Uuid::new_v4()));
        create_private_directory(&root).unwrap();
        let mut page = capture(b"");
        let url = page.checked_transport.final_url.clone();
        let robots = RobotsResponseEvidenceV1 {
            status_code: 404,
            body: Vec::new(),
        };
        page.checked_transport
            .robots_hashes_by_url
            .insert(url.clone(), robots.digest());
        page.robots_by_url.insert(url.clone(), robots);
        page.checked_transport.status_code = 404;
        let capture = NativeCrawlNonPageV2 {
            checked_transport: page.checked_transport,
            reason: CrawlNonPageReasonV2::HttpNonSuccess,
            robots_by_url: page.robots_by_url,
        };
        let observed = persist_crawl_non_page_v2(
            &root,
            "tenant-a",
            NativeCrawledNonPageV2 {
                target: CrawlTargetV1 { url, depth: 0 },
                capture,
                captured_at_unix_millis: 1000,
            },
        )
        .unwrap();
        let evidence_path = root.join(&observed.evidence_key);
        assert!(evidence_path.is_file());
        assert_eq!(
            fs::read_dir(evidence_path.parent().unwrap())
                .unwrap()
                .count(),
            1
        );
        verify_crawl_non_page_v2(&root, "tenant-a", &observed).unwrap();
        assert!(verify_crawl_non_page_v2(&root, "tenant-b", &observed).is_err());
        let mut forged = observed.clone();
        forged.status_code = 503;
        assert!(verify_crawl_non_page_v2(&root, "tenant-a", &forged).is_err());
        forged.status_code = 404;
        forged.reason = CrawlNonPageReasonV2::OtherMediaType;
        assert!(verify_crawl_non_page_v2(&root, "tenant-a", &forged).is_err());
        let target = observed.target.clone();
        let mut result = SiteCrawlInventoryResultV2 {
            resume_from: None,
            tenant_id: "tenant-a".into(),
            pages: Vec::new(),
            non_pages: vec![observed],
            progress: CrawlProgressV1 {
                attempted_pages: 1,
                observed_body_bytes: 0,
                elapsed_millis: 100,
                queued_pages: 0,
            },
            stop: CrawlStopV1::FrontierExhausted,
            inventory: CrawlInventoryV2 {
                discoveries: vec![CrawlDiscoveryV2 {
                    target: target.clone(),
                    discovered_from: None,
                    disposition: CrawlDispositionV2::Attempted,
                }],
                attempt_order: vec![target],
                pending_order: Vec::new(),
                skipped_links: CrawlSkippedLinksV2::default(),
            },
            page_evidence: Vec::new(),
        };
        verify_crawl_page_evidence_v2(&root, &result).unwrap();
        result.non_pages.clear();
        assert!(verify_crawl_page_evidence_v2(&root, &result).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pdf_archive_reuses_writer_and_rejects_tampering_and_cross_tenant_reads() {
        use web_capture_archive::read_archived_pdf_v1;
        use web_fetch_contracts::WebPdfSnapshotV1;

        let root = std::env::temp_dir().join(format!("pdf-archive-{}", uuid::Uuid::new_v4()));
        create_private_directory(&root).unwrap();
        let mut page = capture(b"%PDF-1.7\n");
        let url = page.checked_transport.final_url.clone();
        let robots = RobotsResponseEvidenceV1 {
            status_code: 404,
            body: Vec::new(),
        };
        page.checked_transport.content_type = "application/pdf".into();
        page.checked_transport
            .robots_hashes_by_url
            .insert(url.clone(), robots.digest());
        page.robots_by_url.insert(url.clone(), robots);
        let pdf = NativePdfCaptureV1 {
            checked_transport: page.checked_transport,
            pdf_bytes: page.html_bytes,
            robots_by_url: page.robots_by_url,
        };
        let stored = persist_captured_pdf_v1(&root, "tenant-a", &pdf).unwrap();
        assert_eq!(
            stored,
            persist_captured_pdf_v1(&root, "tenant-a", &pdf).unwrap()
        );
        let mut snapshot = WebPdfSnapshotV1 {
            tenant_id: "tenant-a".into(),
            snapshot_key: stored.relative_snapshot_key,
            evidence_key: stored.relative_evidence_key,
            source_url: url.clone(),
            final_url: url,
            content_hash: stored.content_hash,
            captured_at_utc: "2026-12-13T00:00:00Z".into(),
            body_bytes: stored.body_bytes,
            robots_evidence_hash: stored.robots_evidence_hash,
            redirect_chain_hash: stored.redirect_chain_hash,
        };
        let verified = read_archived_pdf_v1(&root, &snapshot).unwrap();
        assert_eq!(verified.pdf(), pdf.pdf_bytes);
        assert_eq!(verified.evidence().content_type, "application/pdf");
        snapshot.tenant_id = "foreign".into();
        assert!(read_archived_pdf_v1(&root, &snapshot).is_err());
        snapshot.tenant_id = "tenant-a".into();
        let original_key = snapshot.snapshot_key.clone();
        snapshot.snapshot_key = original_key.replace(".pdf", ".html");
        assert!(read_archived_pdf_v1(&root, &snapshot).is_err());
        snapshot.snapshot_key = original_key;
        fs::write(root.join(&snapshot.snapshot_key), b"changed").unwrap();
        assert!(read_archived_pdf_v1(&root, &snapshot).is_err());
        assert!(persist_captured_pdf_v1(&root, "tenant-a", &pdf).is_err());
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
        assert_eq!(evidence["revision"], 2);
        assert_eq!(evidence["redirect_hops"], serde_json::json!([]));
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
