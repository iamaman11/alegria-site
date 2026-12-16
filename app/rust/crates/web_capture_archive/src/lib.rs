//! Read-only immutable Web capture archive. No HTTP, DNS, writes,
//! database, Temporal client or business authority.
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;

use serde::{Deserialize, Serialize};
use web_fetch_contracts::runtime_policy::{consistent_redirect_trace_v1, WebFetchRedirectHopV1};

pub const ARCHIVE_DIRECTORY: &str = "web-page-snapshots-v1";
const MAX_EVIDENCE_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RobotsResponseEvidenceV1 {
    pub status_code: u16,
    pub body: Vec<u8>,
}

impl RobotsResponseEvidenceV1 {
    pub fn digest(&self) -> String {
        if self.status_code == 404 {
            blake3::hash(b"robots.txt:404").to_hex().to_string()
        } else {
            blake3::hash(&self.body).to_hex().to_string()
        }
    }
}

fn invalid_data(description: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, description)
}

/// Validate the operator-provisioned private archive root.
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
    pub status_code: u16,
    pub content_type: String,
    pub visited_urls: Vec<String>,
    pub robots_by_url: std::collections::BTreeMap<String, RobotsResponseEvidenceV1>,
    /// Historical revision 1 recorded URLs only. Missing is not an empty
    /// chain with known codes. Every new revision 2 record has this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redirect_hops: Option<Vec<WebFetchRedirectHopV1>>,
    /// New evidence explicitly distinguishes downloaded HTML/PDF from a
    /// header-only observation. Historic revision 1 lacked this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_body_observed: Option<bool>,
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

/// A verified PDF archive read is not an HTML document or source admission.
#[derive(Debug)]
pub struct VerifiedArchivedPdfV1 {
    snapshot: web_fetch_contracts::WebPdfSnapshotV1,
    pdf: Vec<u8>,
    evidence: ReadSourceEvidenceV1,
}

impl VerifiedArchivedPdfV1 {
    pub fn snapshot(&self) -> &web_fetch_contracts::WebPdfSnapshotV1 {
        &self.snapshot
    }

    pub fn pdf(&self) -> &[u8] {
        &self.pdf
    }

    pub fn evidence(&self) -> &ReadSourceEvidenceV1 {
        &self.evidence
    }
}

#[derive(Clone, Copy)]
enum DocumentKind {
    Html,
    Pdf,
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
struct EvidenceRef<'a> {
    tenant: &'a str,
    source_url: &'a str,
    final_url: &'a str,
    evidence_key: &'a str,
    robots_hash: &'a str,
    redirect_hash: &'a str,
}

fn read_source_evidence(
    root: &Path,
    reference: EvidenceRef<'_>,
) -> io::Result<ReadSourceEvidenceV1> {
    check_archive_root(root)?;
    let tenant = blake3::hash(reference.tenant.as_bytes())
        .to_hex()
        .to_string();
    let prefix = format!("{ARCHIVE_DIRECTORY}/{tenant}/");
    let evidence_hash = reference
        .evidence_key
        .strip_prefix(&prefix)
        .and_then(|value| value.strip_suffix(".evidence.json"))
        .filter(|value| canonical_digest(value))
        .ok_or_else(|| invalid_data("evidence key differs from tenant and digest"))?;
    validate_private_archive_root(&root.join(ARCHIVE_DIRECTORY))?;
    validate_private_archive_root(&root.join(ARCHIVE_DIRECTORY).join(&tenant))?;
    let evidence_path = root.join(reference.evidence_key);
    if !fs::symlink_metadata(&evidence_path)?.file_type().is_file() {
        return Err(invalid_data("archive evidence must be a regular file"));
    }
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
    let valid_redirect_evidence = match (
        evidence.revision,
        &evidence.redirect_hops,
        evidence.document_body_observed,
    ) {
        (1, None, None) => true,
        (2, Some(hops), Some(_)) => {
            consistent_redirect_trace_v1(&evidence.visited_urls, reference.final_url, hops)
        }
        _ => false,
    };
    if canonical != bytes
        || !valid_redirect_evidence
        || evidence.visited_urls.first().map(String::as_str) != Some(reference.source_url)
        || evidence.visited_urls.last().map(String::as_str) != Some(reference.final_url)
        || evidence.robots_by_url.len() != evidence.visited_urls.len()
        || evidence
            .visited_urls
            .iter()
            .any(|url| !evidence.robots_by_url.contains_key(url))
        || blake3::hash(&robots).to_hex().as_str() != reference.robots_hash
        || blake3::hash(&redirects).to_hex().as_str() != reference.redirect_hash
    {
        return Err(invalid_data("archive source evidence mismatch"));
    }
    Ok(evidence)
}

fn read_document(
    root: &Path,
    snapshot: SnapshotRef<'_>,
    kind: DocumentKind,
) -> io::Result<(Vec<u8>, ReadSourceEvidenceV1)> {
    if !canonical_digest(snapshot.content_hash)
        || snapshot.body_bytes > web_fetch_contracts::MAX_RESPONSE_BYTES_V1
    {
        return Err(invalid_data("invalid archived snapshot identity"));
    }
    let evidence = read_source_evidence(
        root,
        EvidenceRef {
            tenant: snapshot.tenant,
            source_url: snapshot.source_url,
            final_url: snapshot.final_url,
            evidence_key: snapshot.evidence_key,
            robots_hash: snapshot.robots_hash,
            redirect_hash: snapshot.redirect_hash,
        },
    )?;
    let tenant = blake3::hash(snapshot.tenant.as_bytes())
        .to_hex()
        .to_string();
    let prefix = format!("{ARCHIVE_DIRECTORY}/{tenant}/");
    let extension = match kind {
        DocumentKind::Html => "html",
        DocumentKind::Pdf => "pdf",
    };
    let expected_key = format!("{prefix}{}.{extension}", snapshot.content_hash);
    if snapshot.snapshot_key != expected_key {
        return Err(invalid_data("snapshot key differs from tenant and digest"));
    }
    let html = root.join(&expected_key);
    if !fs::symlink_metadata(&html)?.file_type().is_file() {
        return Err(invalid_data("archive document must be a regular file"));
    }
    let html = read_existing(&html, snapshot.content_hash, snapshot.body_bytes as usize)?;
    let mime = evidence
        .content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let valid_document = match kind {
        DocumentKind::Html => {
            (200..=299).contains(&evidence.status_code)
                && (mime == "text/html" || mime == "application/xhtml+xml")
        }
        DocumentKind::Pdf => {
            evidence.status_code == 200 && mime == "application/pdf" && html.starts_with(b"%PDF-")
        }
    };
    if !valid_document || evidence.document_body_observed == Some(false) {
        return Err(invalid_data("archive document evidence mismatch"));
    }
    Ok((html, evidence))
}

/// Verify a non-page directly against its immutable HTTP evidence, without
/// constructing or reading a fictitious document body.
pub fn verify_crawl_non_page_v2(
    root: &Path,
    tenant_id: &str,
    page: &web_fetch_contracts::site_crawl::ArchivedCrawlNonPageV2,
) -> io::Result<()> {
    let evidence = read_source_evidence(
        root,
        EvidenceRef {
            tenant: tenant_id,
            source_url: &page.target.url,
            final_url: &page.final_url,
            evidence_key: &page.evidence_key,
            robots_hash: &page.robots_evidence_hash,
            redirect_hash: &page.redirect_chain_hash,
        },
    )?;
    let reason = web_fetch_contracts::runtime_policy::crawl_non_page_reason_v2(
        evidence.status_code,
        &evidence.content_type,
    );
    if evidence.revision != 2
        || evidence.document_body_observed != Some(false)
        || !(200..=599).contains(&evidence.status_code)
        || matches!(evidence.status_code, 301 | 302 | 303 | 307 | 308)
        || evidence.status_code != page.status_code
        || evidence.content_type != page.content_type
        || evidence.redirect_hops.as_ref() != Some(&page.redirect_hops)
        || reason != Some(page.reason)
    {
        return Err(invalid_data("archive non-page evidence mismatch"));
    }
    Ok(())
}

fn read_snapshot(root: &Path, snapshot: SnapshotRef<'_>) -> io::Result<VerifiedArchivedPageV1> {
    let (html, evidence) = read_document(root, snapshot, DocumentKind::Html)?;
    Ok(VerifiedArchivedPageV1 { html, evidence })
}

/// Read only the exact tenant-scoped PDF and its immutable source evidence.
/// The caller still needs independent receipt/History authorization.
pub fn read_archived_pdf_v1(
    root: &Path,
    pdf: &web_fetch_contracts::WebPdfSnapshotV1,
) -> io::Result<VerifiedArchivedPdfV1> {
    let (bytes, evidence) = read_document(
        root,
        SnapshotRef {
            tenant: &pdf.tenant_id,
            source_url: &pdf.source_url,
            final_url: &pdf.final_url,
            snapshot_key: &pdf.snapshot_key,
            evidence_key: &pdf.evidence_key,
            content_hash: &pdf.content_hash,
            body_bytes: pdf.body_bytes,
            robots_hash: &pdf.robots_evidence_hash,
            redirect_hash: &pdf.redirect_chain_hash,
        },
        DocumentKind::Pdf,
    )?;
    Ok(VerifiedArchivedPdfV1 {
        snapshot: pdf.clone(),
        pdf: bytes,
        evidence,
    })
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
        SelectedWebCaptureV1::Pdf(_) => return Err(invalid_data("PDF is not HTML")),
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
        WebResultV1::Availability(_) => Err(invalid_data("availability has no HTML archive")),
        WebResultV1::Pdf(pdf) => read_archived_pdf_v1(root, pdf).map(|_| ()),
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

pub fn verify_existing(target: &Path, digest: &str, body_bytes: usize) -> io::Result<()> {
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
