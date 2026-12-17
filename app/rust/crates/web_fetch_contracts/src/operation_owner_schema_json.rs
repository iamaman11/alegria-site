//! Shared typed Web preflight and owner-authored structural schemas.
//! This boundary performs no DNS, HTTP, persistence, route installation or
//! admission. The future Activity must attest History and operator authority
//! independently, then revalidate the very same typed request.
use std::collections::BTreeMap;

use operation_protocol::{
    decode_unique_schema_json, owner_content_hash, owner_schema_json::typed_owner_schema,
    Operation, OperationRef, OwnerSchemaErrorV3, OwnerValidationRequestV1, OwnerValidationResultV1,
    PinnedOwnerOperationSchemaV3, RunScope, DAG_MAX_INPUT_BYTES,
};
use serde::{de::DeserializeOwned, Serialize};
use thiserror::Error;

use crate::availability::{
    AvailabilityObservationV1, AvailabilityRequestV1, ObserveAvailabilityV1,
};
use crate::site_crawl::{
    CrawlContinuationErrorV2, CrawlFrontierV1, SiteCrawlInventoryResultV2, SiteCrawlPolicyErrorV1,
    SiteCrawlRequestV1, SiteCrawlRequestV2, WebSiteCrawlV1, WebSiteCrawlV2,
};
use crate::{
    validate_static_web_fetch_request_v1, WebFetchPolicyError, WebFetchRequestV1,
    WebPublicPageFetchV1, WebPublicPdfFetchV1,
};

#[derive(Debug, PartialEq, Eq, Error)]
pub enum WebPreflightError {
    #[error("unknown Web operation or revision")]
    UnknownOperation,
    #[error("invalid or oversized Web input")]
    InvalidInput,
    #[error("Web request tenant differs from execution scope")]
    TenantMismatch,
    #[error("Web validation envelope differs from the exact operation contract")]
    InvalidEnvelope,
    #[error(transparent)]
    Page(#[from] WebFetchPolicyError),
    #[error(transparent)]
    Crawl(#[from] SiteCrawlPolicyErrorV1),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebRequestV1 {
    Page(WebFetchRequestV1),
    Pdf(WebFetchRequestV1),
    Crawl(SiteCrawlRequestV1),
    Availability(AvailabilityRequestV1),
}

fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, WebPreflightError> {
    if bytes.len() > DAG_MAX_INPUT_BYTES {
        return Err(WebPreflightError::InvalidInput);
    }
    let value = decode_unique_schema_json(bytes).map_err(|_| WebPreflightError::InvalidInput)?;
    serde_json::from_value(value).map_err(|_| WebPreflightError::InvalidInput)
}

fn check_scope(tenant: &str, scope: &RunScope) -> Result<(), WebPreflightError> {
    if scope.run_id.trim().is_empty() || tenant != scope.tenant_id {
        return Err(WebPreflightError::TenantMismatch);
    }
    Ok(())
}

pub fn decode_web_request(
    operation: &OperationRef,
    bytes: &[u8],
    scope: &RunScope,
) -> Result<WebRequestV1, WebPreflightError> {
    if operation == &WebPublicPageFetchV1::contract().reference {
        let input: WebFetchRequestV1 = decode(bytes)?;
        check_scope(&input.tenant_id, scope)?;
        validate_static_web_fetch_request_v1(&input)?;
        return Ok(WebRequestV1::Page(input));
    }
    if operation == &WebPublicPdfFetchV1::contract().reference {
        let input: WebFetchRequestV1 = decode(bytes)?;
        check_scope(&input.tenant_id, scope)?;
        validate_static_web_fetch_request_v1(&input)?;
        return Ok(WebRequestV1::Pdf(input));
    }
    if operation == &WebSiteCrawlV1::contract().reference {
        let input: SiteCrawlRequestV1 = decode(bytes)?;
        check_scope(&input.seed.tenant_id, scope)?;
        CrawlFrontierV1::new(input.clone())?;
        return Ok(WebRequestV1::Crawl(input));
    }
    if operation == &ObserveAvailabilityV1::contract().reference {
        let input: AvailabilityRequestV1 = decode(bytes)?;
        check_scope(&input.probe.tenant_id, scope)?;
        validate_static_web_fetch_request_v1(&input.probe)?;
        return Ok(WebRequestV1::Availability(input));
    }
    Err(WebPreflightError::UnknownOperation)
}

/// The pure part of owner ValidateOnly. It never grants the actual effect.
/// Each operation can be supplied its own external request without running
/// the other Web operation. Produced inputs are not admitted by this gate.
pub fn validate_web_owner_request(
    request: &OwnerValidationRequestV1,
) -> Result<OwnerValidationResultV1, WebPreflightError> {
    request
        .validate_shape()
        .map_err(|_| WebPreflightError::InvalidEnvelope)?;
    let contract = if request.operation == WebPublicPageFetchV1::contract().reference {
        WebPublicPageFetchV1::contract()
    } else if request.operation == WebPublicPdfFetchV1::contract().reference {
        WebPublicPdfFetchV1::contract()
    } else if request.operation == WebSiteCrawlV1::contract().reference {
        WebSiteCrawlV1::contract()
    } else if request.operation == WebSiteCrawlV2::contract().reference {
        WebSiteCrawlV2::contract()
    } else if request.operation == ObserveAvailabilityV1::contract().reference {
        ObserveAvailabilityV1::contract()
    } else {
        return Err(WebPreflightError::UnknownOperation);
    };
    let payload = request
        .single_external_payload(&contract, b"{}")
        .map_err(|_| WebPreflightError::InvalidEnvelope)?;
    if request.operation == WebSiteCrawlV2::contract().reference {
        decode_crawl_request_v2(payload, &request.scope)?;
    } else {
        decode_web_request(&request.operation, payload, &request.scope)?;
    }
    OwnerValidationResultV1::accepted(request).map_err(|_| WebPreflightError::InvalidEnvelope)
}

/// Generated from the real compiled DTOs, not from an untrusted manifest.
/// Source descriptors do not imply an installed worker or a live receipt.
pub fn web_owner_schemas(
) -> Result<BTreeMap<OperationRef, PinnedOwnerOperationSchemaV3>, OwnerSchemaErrorV3> {
    let entries = [
        typed_owner_schema::<WebPublicPageFetchV1>()?,
        typed_owner_schema::<WebPublicPdfFetchV1>()?,
        typed_owner_schema::<WebSiteCrawlV1>()?,
        crawl_owner_schema_v2()?,
        typed_owner_schema::<ObserveAvailabilityV1>()?,
    ];
    Ok(entries
        .into_iter()
        .map(|entry| (entry.schema.operation.clone(), entry))
        .collect())
}

/// Native inventory contract. V1 remains available for historical reads.
pub fn crawl_owner_schema_v2() -> Result<PinnedOwnerOperationSchemaV3, OwnerSchemaErrorV3> {
    typed_owner_schema::<WebSiteCrawlV2>()
}

/// Typed owner output readback. The bytes are still untrusted until their
/// SQL receipt and immutable archive references have been verified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebResultV1 {
    Page(crate::WebPageSnapshotV1),
    Pdf(crate::WebPdfSnapshotV1),
    Crawl(crate::site_crawl::SiteCrawlResultV1),
    Availability(AvailabilityObservationV1),
}

/// Validate saved output bytes against the exact owner-native request and
/// canonical typed serialization before reusing a committed receipt.
pub fn decode_web_result_bytes(
    request: &WebRequestV1,
    bytes: &[u8],
) -> Result<WebResultV1, WebPreflightError> {
    use crate::site_crawl::SiteCrawlResultV1;
    use crate::WebPageSnapshotV1;

    if bytes.len() > operation_protocol::DAG_MAX_RESULT_BYTES {
        return Err(WebPreflightError::InvalidInput);
    }
    match request {
        WebRequestV1::Page(input) => {
            let output: WebPageSnapshotV1 = decode(bytes)?;
            if output.tenant_id != input.tenant_id
                || output.source_url != input.source_url
                || output.body_bytes > input.max_response_bytes
                || output.snapshot_key.is_empty()
                || output.evidence_key.is_empty()
                || serde_json::to_vec(&output).ok().as_deref() != Some(bytes)
            {
                return Err(WebPreflightError::InvalidInput);
            }
            Ok(WebResultV1::Page(output))
        }
        WebRequestV1::Pdf(input) => {
            let output: crate::WebPdfSnapshotV1 = decode(bytes)?;
            if output.tenant_id != input.tenant_id
                || output.source_url != input.source_url
                || output.body_bytes == 0
                || output.body_bytes > input.max_response_bytes
                || !output.snapshot_key.ends_with(".pdf")
                || output.evidence_key.is_empty()
                || serde_json::to_vec(&output).ok().as_deref() != Some(bytes)
            {
                return Err(WebPreflightError::InvalidInput);
            }
            Ok(WebResultV1::Pdf(output))
        }
        WebRequestV1::Availability(input) => {
            let output: AvailabilityObservationV1 = decode(bytes)?;
            output
                .validate(input)
                .map_err(|_| WebPreflightError::InvalidInput)?;
            if serde_json::to_vec(&output).ok().as_deref() != Some(bytes) {
                return Err(WebPreflightError::InvalidInput);
            }
            Ok(WebResultV1::Availability(output))
        }
        WebRequestV1::Crawl(input) => {
            let output: SiteCrawlResultV1 = decode(bytes)?;
            if output.tenant_id != input.seed.tenant_id
                || output.pages.len() != usize::from(output.progress.attempted_pages)
                || output.progress.attempted_pages > input.max_pages
                || output.progress.observed_body_bytes > input.max_total_bytes
                || output.progress.elapsed_millis > u64::from(input.max_total_seconds) * 1000
                || output.pages.iter().any(|page| {
                    page.target.depth > input.max_depth
                        || page.snapshot_key.is_empty()
                        || page.evidence_key.is_empty()
                })
                || serde_json::to_vec(&output).ok().as_deref() != Some(bytes)
            {
                return Err(WebPreflightError::InvalidInput);
            }
            Ok(WebResultV1::Crawl(output))
        }
    }
}

/// Decode only the exact, canonical typed V2 crawl checkpoint wire bytes.
/// This is not a receipt, History, tenant or archive attestation. The Web
/// owner must perform those checks and validate the round before restoration.
pub fn decode_crawl_checkpoint_v2(
    request_bytes: &[u8],
    result_bytes: &[u8],
) -> Result<(SiteCrawlRequestV2, SiteCrawlInventoryResultV2), CrawlContinuationErrorV2> {
    let invalid = || CrawlContinuationErrorV2::InvalidPreviousResult;
    if result_bytes.len() > crate::site_crawl::MAX_CRAWL_RESULT_BYTES_V2 {
        return Err(invalid());
    }
    let request = decode_canonical_crawl_request_v2(request_bytes)?;
    let result: SiteCrawlInventoryResultV2 =
        serde_json::from_slice(result_bytes).map_err(|_| invalid())?;
    if serde_json::to_vec(&result).ok().as_deref() != Some(result_bytes) {
        return Err(invalid());
    }
    Ok((request, result))
}

// SDKs emit DTO field order. The native JSON command path serializes
// object keys in sorted order. Admit exactly these two compact encodings,
// keeping the admitted bytes unchanged throughout SQL and History checks.
fn canonical_request_bytes(request: &SiteCrawlRequestV2, bytes: &[u8]) -> bool {
    if serde_json::to_vec(request).ok().as_deref() == Some(bytes) {
        return true;
    }
    let Ok(mut sorted) = serde_json::to_value(request) else {
        return false;
    };
    sorted.sort_all_objects();
    serde_json::to_vec(&sorted).ok().as_deref() == Some(bytes)
}

fn decode_canonical_crawl_request_v2(
    bytes: &[u8],
) -> Result<SiteCrawlRequestV2, CrawlContinuationErrorV2> {
    let invalid = || CrawlContinuationErrorV2::InvalidPreviousResult;
    if bytes.len() > DAG_MAX_INPUT_BYTES {
        return Err(invalid());
    }
    let request: SiteCrawlRequestV2 = serde_json::from_slice(bytes).map_err(|_| invalid())?;
    CrawlFrontierV1::new(request.crawl.clone()).map_err(|_| invalid())?;
    if request
        .resume_from
        .as_ref()
        .is_some_and(|reference| !reference.is_well_formed())
        || !canonical_request_bytes(&request, bytes)
    {
        return Err(invalid());
    }
    Ok(request)
}

/// Revision-two request decoder for the native read-before-permit path.
/// This does not register the operation or authorize a network effect.
pub fn decode_crawl_request_v2(
    bytes: &[u8],
    scope: &RunScope,
) -> Result<SiteCrawlRequestV2, WebPreflightError> {
    let input =
        decode_canonical_crawl_request_v2(bytes).map_err(|_| WebPreflightError::InvalidInput)?;
    check_scope(&input.crawl.seed.tenant_id, scope)?;
    Ok(input)
}

/// Canonical receipt of the existing native Web owner, shared by emission
/// and exact readback. A receipt is not a substitute for SQL or History.
#[derive(Serialize)]
struct WebOwnerReceiptV1<'a> {
    dispatch_execution_key: &'a str,
    operation: &'a OperationRef,
    result_sha256: &'a str,
    result_content_hash: String,
}

pub fn encode_web_owner_receipt_v1(
    dispatch_key: &str,
    operation: &OperationRef,
    result_sha256: &str,
    result: &[u8],
) -> Result<Vec<u8>, WebPreflightError> {
    if [dispatch_key, result_sha256].into_iter().any(|hash| {
        hash.len() != 64
            || !hash
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    }) {
        return Err(WebPreflightError::InvalidInput);
    }
    serde_json::to_vec(&WebOwnerReceiptV1 {
        dispatch_execution_key: dispatch_key,
        operation,
        result_sha256,
        result_content_hash: owner_content_hash(result),
    })
    .map_err(|_| WebPreflightError::InvalidInput)
}

/// Bound and encode the canonical result at the existing JSON boundary.
pub fn encode_crawl_result_v2(
    result: &crate::site_crawl::SiteCrawlInventoryResultV2,
) -> Result<Vec<u8>, crate::site_crawl::SiteCrawlFailureV1> {
    use crate::site_crawl::{SiteCrawlFailureV1, MAX_CRAWL_RESULT_BYTES_V2};

    let bytes = serde_json::to_vec(result).map_err(|_| SiteCrawlFailureV1::ResultTooLarge)?;
    if bytes.len() > MAX_CRAWL_RESULT_BYTES_V2 {
        return Err(SiteCrawlFailureV1::ResultTooLarge);
    }
    Ok(bytes)
}

pub fn validate_crawl_result_size_v2(
    result: &crate::site_crawl::SiteCrawlInventoryResultV2,
) -> Result<(), crate::site_crawl::SiteCrawlFailureV1> {
    encode_crawl_result_v2(result).map(|_| ())
}

/// An exact page selected from a typed, committed Web result. Selection
/// alone does not establish the result's provenance or the archive's integrity.
/// The native registration owner must independently attest both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectedWebCaptureV1 {
    Page(crate::WebPageSnapshotV1),
    Pdf(crate::WebPdfSnapshotV1),
    Crawl {
        tenant_id: String,
        page: crate::site_crawl::ArchivedCrawlPageV1,
    },
}

/// The request must come from the original authenticated Web execution,
/// not from the new registration caller. Both operations remain independent.
pub fn select_web_capture_v1(
    request: &WebRequestV1,
    result_bytes: &[u8],
    tenant_id: &str,
    source_url: &str,
    content_hash: &str,
) -> Result<SelectedWebCaptureV1, WebPreflightError> {
    if tenant_id.is_empty()
        || source_url.is_empty()
        || content_hash.len() != 64
        || !content_hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(WebPreflightError::InvalidInput);
    }
    match decode_web_result_bytes(request, result_bytes)? {
        WebResultV1::Availability(_) => Err(WebPreflightError::InvalidInput),
        WebResultV1::Pdf(pdf) => {
            if pdf.tenant_id != tenant_id {
                return Err(WebPreflightError::TenantMismatch);
            }
            if pdf.source_url != source_url || pdf.content_hash != content_hash {
                return Err(WebPreflightError::InvalidInput);
            }
            Ok(SelectedWebCaptureV1::Pdf(pdf))
        }
        WebResultV1::Page(page) => {
            if page.tenant_id != tenant_id {
                return Err(WebPreflightError::TenantMismatch);
            }
            if page.source_url != source_url
                || page.content_hash != content_hash
                || page.body_bytes == 0
            {
                return Err(WebPreflightError::InvalidInput);
            }
            Ok(SelectedWebCaptureV1::Page(page))
        }
        WebResultV1::Crawl(result) => {
            if result.tenant_id != tenant_id {
                return Err(WebPreflightError::TenantMismatch);
            }
            let mut matching = result.pages.into_iter().filter(|page| {
                page.target.url == source_url
                    && page.content_hash == content_hash
                    && page.body_bytes > 0
            });
            let page = matching.next().ok_or(WebPreflightError::InvalidInput)?;
            if matching.next().is_some() {
                return Err(WebPreflightError::InvalidInput);
            }
            Ok(SelectedWebCaptureV1::Crawl {
                tenant_id: result.tenant_id,
                page,
            })
        }
    }
}

/// Select only an archived HTML response from this authenticated round.
/// Pending targets, historical discoveries and non-page responses have no
/// registrable bytes. The PG owner independently rereads the private archive.
pub fn select_crawl_capture_v2(
    source: &[u8],
    result: &[u8],
    scope: &RunScope,
    url: &str,
    hash: &str,
) -> Result<SelectedWebCaptureV1, WebPreflightError> {
    let invalid = || WebPreflightError::InvalidInput;
    let (request, round) = decode_crawl_checkpoint_v2(source, result).map_err(|_| invalid())?;
    check_scope(&request.crawl.seed.tenant_id, scope)?;
    round.validate_round(&request).map_err(|_| invalid())?;
    if hash.len() != 64
        || !hash
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
        || round.page_evidence.len() != round.pages.len()
        || url.is_empty()
    {
        return Err(invalid());
    }
    let mut matching = round.pages.into_iter().filter(|p| p.target.url == url);
    let page = matching.next().ok_or_else(invalid)?;
    let mut evidence = round
        .page_evidence
        .iter()
        .filter(|e| e.target == page.target);
    if matching.next().is_some()
        || page.body_bytes == 0
        || page.content_hash != hash
        || !round.inventory.attempt_order.contains(&page.target)
        || round.non_pages.iter().any(|e| e.target == page.target)
        || !evidence.next().is_some_and(|e| e.status_code == 200)
        || evidence.next().is_some()
    {
        return Err(invalid());
    }
    Ok(SelectedWebCaptureV1::Crawl {
        tenant_id: round.tenant_id,
        page,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn scope() -> RunScope {
        RunScope {
            tenant_id: "tenant-a".into(),
            run_id: "run-a".into(),
        }
    }

    fn page() -> serde_json::Value {
        json!({
            "tenant_id": "tenant-a",
            "source_url": "https://example.org/",
            "allowed_hosts": ["example.org"],
            "max_response_bytes": 1024,
            "max_redirects": 1,
            "timeout_seconds": 5
        })
    }

    fn crawl() -> serde_json::Value {
        json!({
            "seed": page(),
            "max_pages": 2,
            "max_depth": 1,
            "max_total_bytes": 2048,
            "max_total_seconds": 10
        })
    }

    fn parse(
        operation: &OperationRef,
        input: &serde_json::Value,
    ) -> Result<WebRequestV1, WebPreflightError> {
        decode_web_request(operation, &serde_json::to_vec(input).unwrap(), &scope())
    }

    #[test]
    fn both_requests_are_independent_and_reject_cross_operation_input() {
        let fetch = WebPublicPageFetchV1::contract().reference;
        let site = WebSiteCrawlV1::contract().reference;
        assert!(matches!(parse(&fetch, &page()), Ok(WebRequestV1::Page(_))));
        assert!(matches!(parse(&site, &crawl()), Ok(WebRequestV1::Crawl(_))));
        assert!(parse(&fetch, &crawl()).is_err());
        assert!(parse(&site, &page()).is_err());
        let mut unknown = site;
        unknown.revision += 1;
        assert_eq!(
            parse(&unknown, &crawl()),
            Err(WebPreflightError::UnknownOperation)
        );
    }

    #[test]
    fn wrong_tenant_unknown_fields_duplicate_keys_and_invalid_limits_fail_closed() {
        let fetch = WebPublicPageFetchV1::contract().reference;
        let site = WebSiteCrawlV1::contract().reference;
        let mut input = crawl();
        input["seed"]["tenant_id"] = json!("foreign");
        assert_eq!(parse(&site, &input), Err(WebPreflightError::TenantMismatch));
        input = crawl();
        input["operator_policy"] = json!({});
        assert_eq!(parse(&site, &input), Err(WebPreflightError::InvalidInput));
        input = crawl();
        input["max_pages"] = json!(0);
        assert!(matches!(
            parse(&site, &input),
            Err(WebPreflightError::Crawl(_))
        ));
        let mut invalid_page = page();
        invalid_page["source_url"] = json!("https://127.0.0.1/");
        assert!(matches!(
            parse(&fetch, &invalid_page),
            Err(WebPreflightError::Page(_))
        ));
        let duplicate = br#"{"seed":{"tenant_id":"tenant-a","tenant_id":"foreign"}}"#;
        assert_eq!(
            decode_web_request(&site, duplicate, &scope()),
            Err(WebPreflightError::InvalidInput)
        );
    }

    #[test]
    fn registration_selects_exact_page_and_rejects_ambiguous_crawl_receipt() {
        use crate::site_crawl::{
            ArchivedCrawlPageV1, CrawlProgressV1, CrawlStopV1, CrawlTargetV1, SiteCrawlResultV1,
        };
        use crate::WebPageSnapshotV1;

        let hash = "a".repeat(64);
        let url = "https://example.org/";
        let page_request = parse(&WebPublicPageFetchV1::contract().reference, &page()).unwrap();
        let snapshot = WebPageSnapshotV1 {
            tenant_id: "tenant-a".into(),
            snapshot_key: "snapshot".into(),
            evidence_key: "evidence".into(),
            source_url: url.into(),
            final_url: url.into(),
            content_hash: hash.clone(),
            captured_at_utc: "2026-12-04T00:00:00Z".into(),
            body_bytes: 10,
            robots_evidence_hash: "b".repeat(64),
            redirect_chain_hash: "c".repeat(64),
        };
        let bytes = serde_json::to_vec(&snapshot).unwrap();
        assert_eq!(
            select_web_capture_v1(&page_request, &bytes, "tenant-a", url, &hash).unwrap(),
            SelectedWebCaptureV1::Page(snapshot)
        );
        assert!(select_web_capture_v1(&page_request, &bytes, "foreign", url, &hash).is_err());
        assert!(
            select_web_capture_v1(&page_request, &bytes, "tenant-a", url, &"d".repeat(64)).is_err()
        );
        let crawl_request = parse(&WebSiteCrawlV1::contract().reference, &crawl()).unwrap();
        let captured = ArchivedCrawlPageV1 {
            target: CrawlTargetV1 {
                url: url.into(),
                depth: 0,
            },
            final_url: url.into(),
            captured_at_unix_millis: 1,
            snapshot_key: "snapshot".into(),
            evidence_key: "evidence".into(),
            content_hash: hash.clone(),
            body_bytes: 10,
            robots_evidence_hash: "b".repeat(64),
            redirect_chain_hash: "c".repeat(64),
        };
        let mut result = SiteCrawlResultV1 {
            tenant_id: "tenant-a".into(),
            pages: vec![captured.clone()],
            progress: CrawlProgressV1 {
                attempted_pages: 1,
                observed_body_bytes: 10,
                elapsed_millis: 1,
                queued_pages: 0,
            },
            stop: CrawlStopV1::FrontierExhausted,
        };
        let bytes = serde_json::to_vec(&result).unwrap();
        assert_eq!(
            select_web_capture_v1(&crawl_request, &bytes, "tenant-a", url, &hash).unwrap(),
            SelectedWebCaptureV1::Crawl {
                tenant_id: "tenant-a".into(),
                page: captured.clone(),
            }
        );
        use crate::site_crawl::{CrawlPageEvidenceV2, CrawlPageOutcomeV1};
        let spec = SiteCrawlRequestV2 {
            crawl: serde_json::from_value(crawl()).unwrap(),
            resume_from: None,
        };
        let input = serde_json::to_vec(&spec).unwrap();
        let mut frontier = CrawlFrontierV1::new_inventory(spec.crawl.clone()).unwrap();
        let (root, _) = frontier.next_request().unwrap().unwrap();
        frontier
            .complete(
                &root,
                10,
                1,
                CrawlPageOutcomeV1::Captured {
                    final_url: url.into(),
                    links: vec![],
                },
            )
            .unwrap();
        let mut inventory = SiteCrawlInventoryResultV2 {
            tenant_id: "tenant-a".into(),
            resume_from: None,
            pages: vec![captured.clone()],
            non_pages: vec![],
            progress: frontier.progress(),
            stop: frontier.stop_reason().unwrap(),
            inventory: frontier.finish_inventory().unwrap(),
            page_evidence: vec![CrawlPageEvidenceV2 {
                target: root,
                status_code: 200,
                redirect_hops: vec![],
                document_base_url: url.into(),
                canonical_declarations: vec![],
            }],
        };
        let bytes = encode_crawl_result_v2(&inventory).unwrap();
        assert_eq!(
            select_crawl_capture_v2(&input, &bytes, &scope(), url, &hash).unwrap(),
            SelectedWebCaptureV1::Crawl {
                tenant_id: "tenant-a".into(),
                page: captured.clone()
            }
        );
        assert!(select_web_capture_v1(&crawl_request, &bytes, "tenant-a", url, &hash).is_err());
        assert!(select_crawl_capture_v2(
            &input,
            &bytes,
            &scope(),
            "https://example.org/other",
            &hash
        )
        .is_err());
        assert!(select_crawl_capture_v2(&input, &bytes, &scope(), url, &"d".repeat(64)).is_err());
        inventory.page_evidence[0].status_code = 404;
        assert!(select_crawl_capture_v2(
            &input,
            &encode_crawl_result_v2(&inventory).unwrap(),
            &scope(),
            url,
            &hash
        )
        .is_err());
        result.pages.push(captured);
        result.progress.attempted_pages = 2;
        result.progress.observed_body_bytes = 20;
        assert!(select_web_capture_v1(
            &crawl_request,
            &serde_json::to_vec(&result).unwrap(),
            "tenant-a",
            url,
            &hash,
        )
        .is_err());
    }

    #[test]
    fn crawl_checkpoint_codec_rejects_noncanonical_and_wrong_shape_bytes() {
        use crate::site_crawl::{CrawlInventoryV2, CrawlProgressV1, CrawlStopV1};

        // Wire fixture only: the owner separately validates the round and
        // attests History, the committed receipt and archived evidence.
        let request = SiteCrawlRequestV2 {
            crawl: serde_json::from_value(crawl()).unwrap(),
            resume_from: None,
        };
        let result = SiteCrawlInventoryResultV2 {
            tenant_id: "tenant-a".into(),
            resume_from: None,
            pages: vec![],
            non_pages: vec![],
            progress: CrawlProgressV1 {
                attempted_pages: 0,
                observed_body_bytes: 0,
                elapsed_millis: 0,
                queued_pages: 0,
            },
            stop: CrawlStopV1::FrontierExhausted,
            inventory: CrawlInventoryV2 {
                discoveries: vec![],
                attempt_order: vec![],
                pending_order: vec![],
                skipped_links: Default::default(),
            },
            page_evidence: vec![],
        };
        let request_bytes = serde_json::to_vec(&request).unwrap();
        let result_bytes = serde_json::to_vec(&result).unwrap();
        assert_eq!(
            decode_crawl_checkpoint_v2(&request_bytes, &result_bytes),
            Ok((request, result.clone()))
        );
        assert!(validate_crawl_result_size_v2(&result).is_ok());

        let mut malformed_request: SiteCrawlRequestV2 =
            serde_json::from_slice(&request_bytes).unwrap();
        malformed_request.resume_from = Some(crate::site_crawl::CrawlContinuationRefV2 {
            dispatch_key: "not-a-dispatch".into(),
            result_content_hash: "a".repeat(64),
        });
        assert_eq!(
            decode_crawl_checkpoint_v2(
                &serde_json::to_vec(&malformed_request).unwrap(),
                &result_bytes,
            ),
            Err(CrawlContinuationErrorV2::InvalidPreviousResult)
        );
        malformed_request.resume_from = None;
        malformed_request.crawl.max_pages = 0;
        assert_eq!(
            decode_crawl_checkpoint_v2(
                &serde_json::to_vec(&malformed_request).unwrap(),
                &result_bytes,
            ),
            Err(CrawlContinuationErrorV2::InvalidPreviousResult)
        );

        let mut spaced_request = request_bytes.clone();
        spaced_request.push(b' ');
        let mut spaced_result = result_bytes.clone();
        spaced_result.push(b' ');
        let mut duplicate_request = request_bytes.clone();
        assert_eq!(duplicate_request.pop(), Some(b'}'));
        duplicate_request.extend_from_slice(br#", "resume_from":null}"#);
        for (input, output) in [
            (spaced_request.as_slice(), result_bytes.as_slice()),
            (request_bytes.as_slice(), spaced_result.as_slice()),
            (result_bytes.as_slice(), request_bytes.as_slice()),
            (duplicate_request.as_slice(), result_bytes.as_slice()),
            (request_bytes.as_slice(), br#"{"unknown":true}"#.as_slice()),
        ] {
            assert_eq!(
                decode_crawl_checkpoint_v2(input, output),
                Err(CrawlContinuationErrorV2::InvalidPreviousResult)
            );
        }
        let oversized = vec![b' '; crate::site_crawl::MAX_CRAWL_RESULT_BYTES_V2 + 1];
        assert_eq!(
            decode_crawl_checkpoint_v2(&request_bytes, &oversized),
            Err(CrawlContinuationErrorV2::InvalidPreviousResult)
        );
        let mut oversized_result = result;
        oversized_result.tenant_id = "a".repeat(crate::site_crawl::MAX_CRAWL_RESULT_BYTES_V2);
        assert_eq!(
            validate_crawl_result_size_v2(&oversized_result),
            Err(crate::site_crawl::SiteCrawlFailureV1::ResultTooLarge)
        );
    }

    #[test]
    fn native_crawl_v2_request_requires_exact_canonical_scope() {
        let request = SiteCrawlRequestV2 {
            crawl: serde_json::from_value(crawl()).unwrap(),
            resume_from: None,
        };
        let bytes = serde_json::to_vec(&request).unwrap();
        let mut native = serde_json::to_value(&request).unwrap();
        native.sort_all_objects();
        assert_eq!(
            decode_crawl_request_v2(&serde_json::to_vec(&native).unwrap(), &scope()),
            Ok(request.clone())
        );
        assert_eq!(decode_crawl_request_v2(&bytes, &scope()), Ok(request));
        let mut wrong_scope = scope();
        wrong_scope.tenant_id = "other".into();
        assert_eq!(
            decode_crawl_request_v2(&bytes, &wrong_scope),
            Err(WebPreflightError::TenantMismatch)
        );
        let mut spaced = bytes;
        spaced.push(b' ');
        assert_eq!(
            decode_crawl_request_v2(&spaced, &scope()),
            Err(WebPreflightError::InvalidInput)
        );
    }

    #[test]
    fn native_receipt_codec_preserves_wire_identity_and_strict_digests() {
        let dispatch = "a".repeat(64);
        let sha = "b".repeat(64);
        let operation = WebSiteCrawlV2::contract().reference;
        let result = b"result";
        let bytes = encode_web_owner_receipt_v1(&dispatch, &operation, &sha, result).unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
            json!({
                "dispatch_execution_key": dispatch,
                "operation": {"id":"web.site.crawl","revision":2},
                "result_sha256": sha,
                "result_content_hash": owner_content_hash(result)
            })
        );
        assert_ne!(
            bytes,
            encode_web_owner_receipt_v1(&dispatch, &operation, &sha, b"other").unwrap()
        );
        assert!(encode_web_owner_receipt_v1("not-a-hash", &operation, &sha, result).is_err());
        assert!(encode_web_owner_receipt_v1(&dispatch, &operation, "bad", result).is_err());
    }

    #[test]
    fn crawl_v2_contract_pins_distinct_dtos_and_keeps_legacy_decoder_separate() {
        let legacy = WebSiteCrawlV1::contract();
        let candidate = WebSiteCrawlV2::contract();
        assert_eq!(candidate.reference.id, legacy.reference.id);
        assert_eq!(candidate.reference.revision, 2);
        assert_eq!(candidate.owner, legacy.owner);
        assert_eq!(candidate.effects, legacy.effects);
        assert_eq!(candidate.idempotency, legacy.idempotency);
        assert_ne!(candidate.inputs, legacy.inputs);
        assert_ne!(candidate.outputs, legacy.outputs);
        let pinned = crawl_owner_schema_v2().unwrap();
        pinned.validate(&candidate).unwrap();
        assert!(pinned.validate(&legacy).is_err());
        assert_eq!(pinned.schema.failure.revision, 2);
        assert!(web_owner_schemas()
            .unwrap()
            .contains_key(&candidate.reference));
        assert_eq!(
            parse(&candidate.reference, &crawl()),
            Err(WebPreflightError::UnknownOperation)
        );
    }

    #[test]
    fn schemas_pin_each_real_input_output_and_failure() {
        let catalog = web_owner_schemas().unwrap();
        assert_eq!(catalog.len(), 5);
        for contract in [
            WebPublicPageFetchV1::contract(),
            WebPublicPdfFetchV1::contract(),
            WebSiteCrawlV1::contract(),
            WebSiteCrawlV2::contract(),
            ObserveAvailabilityV1::contract(),
        ] {
            let pinned = &catalog[&contract.reference];
            pinned.validate(&contract).unwrap();
            assert_eq!(pinned.schema.inputs.len(), 1);
            assert_eq!(pinned.schema.outputs.len(), 1);
            let failure = String::from_utf8_lossy(&pinned.schema.failure.descriptor_bytes);
            assert!(failure.contains("owner"));
            assert!(failure.contains("transport"));
        }
    }
}
