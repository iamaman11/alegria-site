//! Independent single-page effect adapter, reusing the existing transport
//! and immutable archive. It does not mint a Temporal receipt or issue
//! admission: callers must obtain trusted operator policy before executing.
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{DateTime, SecondsFormat, Utc};
use web_fetch_contracts::runtime_policy::{
    OperatorFetchPolicyV1, RuntimeWebFetchError, WebFetchTransportResultV1,
};
use web_fetch_contracts::{
    WebFetchRequestV1, WebPageFetchFailureV1, WebPageSnapshotV1, WebPdfSnapshotV1,
};

use crate::archive::{persist_captured_html_v1, persist_captured_pdf_v1};
use web_https_transport::{
    capture_admitted_public_page_v1, capture_admitted_public_pdf_v1, NativePageCaptureV1,
    NativePdfCaptureV1,
};

pub fn capture_admitted_public_page_and_persist_v1(
    request: &WebFetchRequestV1,
    operator: &OperatorFetchPolicyV1,
    trusted_archive_root: &Path,
) -> Result<WebPageSnapshotV1, WebPageFetchFailureV1> {
    let capture = capture_admitted_public_page_v1(request, operator)?;
    persist_page_v1(request, trusted_archive_root, capture, captured_millis()?)
}

fn captured_millis() -> Result<i64, WebPageFetchFailureV1> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_millis()).ok())
        .ok_or(WebPageFetchFailureV1::Clock)
}

/// The PDF effect adapter uses the same tenant admission, clock and archive.
/// The owner still has to issue the durable execution receipt.
pub fn capture_admitted_public_pdf_and_persist_v1(
    request: &WebFetchRequestV1,
    operator: &OperatorFetchPolicyV1,
    trusted_archive_root: &Path,
) -> Result<WebPdfSnapshotV1, WebPageFetchFailureV1> {
    let capture = capture_admitted_public_pdf_v1(request, operator)?;
    persist_pdf_v1(request, trusted_archive_root, capture, captured_millis()?)
}

/// The transport and archive result are tied to the exact requested URL.
/// No external caller can supply its own fabricated capture or timestamp to
/// this function. The enclosing effect still needs the durable receipt fence.
fn persist_page_v1(
    request: &WebFetchRequestV1,
    trusted_archive_root: &Path,
    capture: NativePageCaptureV1,
    captured_at_unix_millis: i64,
) -> Result<WebPageSnapshotV1, WebPageFetchFailureV1> {
    let timestamp = checked_capture_timestamp(
        request,
        &capture.checked_transport,
        captured_at_unix_millis,
    )?;
    let stored = persist_captured_html_v1(trusted_archive_root, &request.tenant_id, &capture)
        .map_err(|_| WebPageFetchFailureV1::Archive)?;
    Ok(WebPageSnapshotV1 {
        tenant_id: request.tenant_id.clone(),
        snapshot_key: stored.relative_snapshot_key,
        evidence_key: stored.relative_evidence_key,
        source_url: request.source_url.clone(),
        final_url: capture.checked_transport.final_url,
        content_hash: stored.content_hash,
        captured_at_utc: timestamp,
        body_bytes: stored.body_bytes,
        robots_evidence_hash: stored.robots_evidence_hash,
        redirect_chain_hash: stored.redirect_chain_hash,
    })
}

fn checked_capture_timestamp(
    request: &WebFetchRequestV1,
    checked: &WebFetchTransportResultV1,
    captured_at_unix_millis: i64,
) -> Result<String, WebPageFetchFailureV1> {
    if checked.visited_urls.first() != Some(&request.source_url)
        || checked.visited_urls.last() != Some(&checked.final_url)
        || checked.visited_urls.len() != usize::from(checked.validated_redirects) + 1
        || checked.robots_hashes_by_url.len() != checked.visited_urls.len()
        || checked
            .visited_urls
            .iter()
            .any(|url| !checked.robots_hashes_by_url.contains_key(url))
    {
        return Err(RuntimeWebFetchError::TransportNotVerified.into());
    }
    Ok(DateTime::<Utc>::from_timestamp_millis(captured_at_unix_millis)
        .ok_or(WebPageFetchFailureV1::Clock)?
        .to_rfc3339_opts(SecondsFormat::Millis, true))
}

fn persist_pdf_v1(
    request: &WebFetchRequestV1,
    trusted_archive_root: &Path,
    capture: NativePdfCaptureV1,
    captured_at_unix_millis: i64,
) -> Result<WebPdfSnapshotV1, WebPageFetchFailureV1> {
    let timestamp = checked_capture_timestamp(
        request,
        &capture.checked_transport,
        captured_at_unix_millis,
    )?;
    let stored = persist_captured_pdf_v1(trusted_archive_root, &request.tenant_id, &capture)
        .map_err(|_| WebPageFetchFailureV1::Archive)?;
    Ok(WebPdfSnapshotV1 {
        tenant_id: request.tenant_id.clone(),
        snapshot_key: stored.relative_snapshot_key,
        evidence_key: stored.relative_evidence_key,
        source_url: request.source_url.clone(),
        final_url: capture.checked_transport.final_url,
        content_hash: stored.content_hash,
        captured_at_utc: timestamp,
        body_bytes: stored.body_bytes,
        robots_evidence_hash: stored.robots_evidence_hash,
        redirect_chain_hash: stored.redirect_chain_hash,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};
    use web_fetch_contracts::runtime_policy::WebFetchTransportResultV1;

    use web_https_transport::RobotsResponseEvidenceV1;

    fn request() -> WebFetchRequestV1 {
        WebFetchRequestV1 {
            tenant_id: "tenant-a".into(),
            source_url: "https://example.org/".into(),
            allowed_hosts: BTreeSet::from(["example.org".into()]),
            max_response_bytes: 1024,
            max_redirects: 1,
            timeout_seconds: 5,
        }
    }

    fn capture(request: &WebFetchRequestV1) -> NativePageCaptureV1 {
        let bytes = b"<h1>Page</h1>";
        let robots = RobotsResponseEvidenceV1 {
            status_code: 404,
            body: Vec::new(),
        };
        NativePageCaptureV1 {
            checked_transport: WebFetchTransportResultV1 {
                final_url: request.source_url.clone(),
                status_code: 200,
                content_type: "text/html".into(),
                content_hash: blake3::hash(bytes).to_hex().to_string(),
                validated_redirects: 0,
                redirect_hops: Vec::new(),
                decoded_body_bytes: bytes.len() as u64,
                visited_urls: vec![request.source_url.clone()],
                robots_hashes_by_url: BTreeMap::from([(
                    request.source_url.clone(),
                    robots.digest(),
                )]),
            },
            html_bytes: bytes.to_vec(),
            robots_by_url: BTreeMap::from([(request.source_url.clone(), robots)]),
        }
    }

    #[test]
    fn mismatched_source_is_rejected_before_archive_access() {
        let request = request();
        let mut captured = capture(&request);
        captured.checked_transport.visited_urls[0] = "https://other.org/".into();
        assert_eq!(
            persist_page_v1(&request, Path::new("not-an-archive"), captured, 1000),
            Err(WebPageFetchFailureV1::Transport(
                RuntimeWebFetchError::TransportNotVerified
            ))
        );
    }

    #[test]
    fn independently_denied_tenant_cannot_reach_network_or_archive() {
        let request = request();
        let policy = OperatorFetchPolicyV1 {
            authorized_tenant_id: "foreign".into(),
            allowed_hosts: request.allowed_hosts.clone(),
            max_response_bytes: 1024,
            max_redirects: 1,
            timeout_seconds: 5,
        };
        assert_eq!(
            capture_admitted_public_page_and_persist_v1(
                &request,
                &policy,
                Path::new("not-an-archive")
            ),
            Err(WebPageFetchFailureV1::Transport(
                RuntimeWebFetchError::TenantNotAdmitted
            ))
        );
    }

    #[test]
    fn persisted_page_returns_exact_archive_references_without_html() {
        let root = std::env::temp_dir().join(format!("page-owner-{}", uuid::Uuid::new_v4()));
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&root).unwrap();
        let request = request();
        let saved = persist_page_v1(&request, &root, capture(&request), 1000).unwrap();
        assert_eq!(saved.captured_at_utc, "1970-01-01T00:00:01.000Z");
        assert_eq!(
            std::fs::read(root.join(&saved.snapshot_key)).unwrap(),
            b"<h1>Page</h1>"
        );
        assert!(root.join(&saved.evidence_key).is_file());
        let output =
            web_fetch_contracts::operation_owner_schema_json::WebResultV1::Page(saved.clone());
        crate::archive::verify_archived_output_v1(&root, &output).unwrap();
        assert_eq!(saved.tenant_id, request.tenant_id);
        assert!(!serde_json::to_string(&saved).unwrap().contains("<h1>"));
        let mut tampered = capture(&request);
        tampered.html_bytes.push(0);
        assert_eq!(
            persist_page_v1(&request, &root, tampered, 1000),
            Err(WebPageFetchFailureV1::Archive)
        );
        std::fs::write(root.join(&saved.evidence_key), b"tampered").unwrap();
        assert!(crate::archive::verify_archived_output_v1(&root, &output).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
}
