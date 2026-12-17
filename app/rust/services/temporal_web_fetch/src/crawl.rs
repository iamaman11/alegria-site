//! Real native bounded traversal, reusing the pinned HTTPS/robots transport.
//! This is an owner adapter, not an installed Temporal route, durable
//! snapshot receipt, or authority to publish acquired bytes.
use std::path::Path;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use operation_protocol::{owner_content_hash, Operation, OwnerInvocationV1, OwnerResultV1, PortId};
use scraper::{Html, Selector};
use temporal_owner_history::ObservedCompletedOwnerV1;
use url::Url;
use web_fetch_contracts::operation_owner_schema_json::{
    decode_crawl_checkpoint_v2, validate_crawl_result_size_v2, SelectedWebCaptureV1,
};
#[cfg(test)]
use web_fetch_contracts::runtime_policy::RuntimeWebFetchError;
use web_fetch_contracts::site_crawl::{
    ArchivedCrawlPageV1, CrawlCanonicalDeclarationV2, CrawlContinuationErrorV2,
    CrawlContinuationRefV2, CrawlDispositionV2, CrawlFrontierV1, CrawlPageEvidenceV2,
    CrawlPageOutcomeV1, CrawlProgressV1, CrawlStopV1, CrawlTargetV1, OperatorSiteCrawlPolicyV1,
    SiteCrawlFailureV1, SiteCrawlFailureV2, SiteCrawlInventoryResultV2, SiteCrawlPolicyErrorV1,
    SiteCrawlRequestV1, SiteCrawlRequestV2, SiteCrawlResultV1, WebSiteCrawlV2,
    MAX_CRAWL_LINKS_PER_PAGE_V1, MAX_CRAWL_RESULT_BYTES_V2,
};
use web_fetch_contracts::{WebFetchPolicyError, MAX_URL_LENGTH_V1};

use web_https_transport::{
    capture_admitted_crawl_page_v1, capture_admitted_crawl_response_v2, NativeCrawlNonPageV2,
    NativeCrawlResponseV2, NativePageCaptureV1,
};

// The contract owns the complete typed failure vocabulary.
pub use web_fetch_contracts::site_crawl::SiteCrawlFailureV1 as NativeSiteCrawlErrorV1;

#[derive(Debug)]
pub struct NativeCrawledPageV1 {
    pub(crate) target: CrawlTargetV1,
    pub(crate) capture: NativePageCaptureV1,
    pub(crate) captured_at_unix_millis: u64,
}

#[derive(Debug)]
pub(crate) struct NativeCrawledNonPageV2 {
    pub(crate) target: CrawlTargetV1,
    pub(crate) capture: NativeCrawlNonPageV2,
    pub(crate) captured_at_unix_millis: u64,
}

#[derive(Debug)]
pub struct NativeSiteCaptureV1 {
    pub(crate) tenant_id: String,
    pub(crate) pages: Vec<NativeCrawledPageV1>,
    pub(crate) progress: CrawlProgressV1,
    pub(crate) stop: CrawlStopV1,
}

struct NativeCrawlBatch {
    capture: NativeSiteCaptureV1,
    frontier: CrawlFrontierV1,
    non_pages: Vec<NativeCrawledNonPageV2>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LinkExtractionFailure {
    InvalidUtf8,
    LinkLimit,
}

fn parse_document(bytes: &[u8]) -> Result<Html, LinkExtractionFailure> {
    // Invalid UTF-8 is explicit; never guess or silently transcode evidence.
    let text = std::str::from_utf8(bytes).map_err(|_| LinkExtractionFailure::InvalidUtf8)?;
    Ok(Html::parse_document(text))
}

fn extract_links(html: &Html) -> Result<Vec<String>, LinkExtractionFailure> {
    let links = Selector::parse("a[href], area[href]").expect("static link selector");
    let mut result = Vec::new();
    for element in html.select(&links) {
        if let Some(href) = element.value().attr("href") {
            if result.len() >= MAX_CRAWL_LINKS_PER_PAGE_V1 {
                return Err(LinkExtractionFailure::LinkLimit);
            }
            result.push(href.to_owned());
        }
    }
    Ok(result)
}

fn resolve_http_href(base: &Url, href: &str) -> Option<Url> {
    if href.is_empty()
        || href.len() > MAX_URL_LENGTH_V1
        || href.chars().any(char::is_control)
        || href.contains('\\')
    {
        return None;
    }
    let url = base.join(href).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.as_str().len() > MAX_URL_LENGTH_V1
    {
        return None;
    }
    Some(url)
}

fn document_base(html: &Html, final_url: &str) -> Result<Url, SiteCrawlPolicyErrorV1> {
    let final_url = Url::parse(final_url).map_err(|_| WebFetchPolicyError::InvalidUrl)?;
    let selector = Selector::parse("base[href]").expect("static base selector");
    let base = html
        .select(&selector)
        .next()
        .and_then(|element| element.value().attr("href"))
        .and_then(|href| resolve_http_href(&final_url, href));
    Ok(base.unwrap_or(final_url))
}

fn canonical_declarations(
    html: &Html,
    base: &Url,
) -> Result<Vec<CrawlCanonicalDeclarationV2>, LinkExtractionFailure> {
    let selector = Selector::parse("head link[rel]").expect("static canonical selector");
    let mut declarations = Vec::new();
    for element in html.select(&selector) {
        let is_canonical = element.value().attr("rel").is_some_and(|rel| {
            rel.split_ascii_whitespace()
                .any(|token| token.eq_ignore_ascii_case("canonical"))
        });
        if !is_canonical {
            continue;
        }
        let href = element.value().attr("href");
        if declarations.len() >= MAX_CRAWL_LINKS_PER_PAGE_V1
            || href.is_some_and(|value| value.len() > MAX_URL_LENGTH_V1)
        {
            return Err(LinkExtractionFailure::LinkLimit);
        }
        declarations.push(CrawlCanonicalDeclarationV2 {
            href: href.map(str::to_owned),
            resolved_url: href
                .and_then(|value| resolve_http_href(base, value))
                .map(|url| url.to_string()),
        });
    }
    Ok(declarations)
}

fn extraction_failure(target: &CrawlTargetV1, error: LinkExtractionFailure) -> SiteCrawlFailureV1 {
    match error {
        LinkExtractionFailure::LinkLimit => SiteCrawlFailureV1::LinkLimit {
            target: target.clone(),
        },
        LinkExtractionFailure::InvalidUtf8 => SiteCrawlFailureV1::InvalidHtml {
            target: target.clone(),
        },
    }
}

/// After independent tenant/host/limit authorization, drive the existing
/// real transport directly; do not invoke a sibling Temporal operation.
/// A failed capture stops the entire traversal: partially consumed network
/// budget cannot be reconstructed from a failed response, and no partial
/// success receipt is minted. The successful result remains in-memory
/// transport evidence only until independently persisted and attested.
pub fn capture_admitted_site_v1(
    request: SiteCrawlRequestV1,
    operator: &OperatorSiteCrawlPolicyV1,
) -> Result<NativeSiteCaptureV1, NativeSiteCrawlErrorV1> {
    capture_admitted_site(request, operator, false).map(|batch| batch.capture)
}

fn capture_admitted_site(
    request: SiteCrawlRequestV1,
    operator: &OperatorSiteCrawlPolicyV1,
    inventory: bool,
) -> Result<NativeCrawlBatch, NativeSiteCrawlErrorV1> {
    operator.authorize(&request)?;
    let tenant_id = request.seed.tenant_id.clone();
    let frontier = if inventory {
        CrawlFrontierV1::new_inventory(request)?
    } else {
        CrawlFrontierV1::new(request)?
    };
    capture_with_frontier(frontier, tenant_id, operator, inventory)
}

fn capture_with_frontier(
    mut frontier: CrawlFrontierV1,
    tenant_id: String,
    operator: &OperatorSiteCrawlPolicyV1,
    inventory: bool,
) -> Result<NativeCrawlBatch, NativeSiteCrawlErrorV1> {
    let started = Instant::now();
    let mut pages = Vec::new();
    let mut non_pages = Vec::new();
    while let Some((target, page_request)) = frontier
        .next_request_at(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX))?
    {
        let acquired = if inventory {
            capture_admitted_crawl_response_v2(&page_request, &operator.fetch)
        } else {
            capture_admitted_crawl_page_v1(&page_request, &operator.fetch)
                .map(|(page, bytes)| (NativeCrawlResponseV2::Html(page), bytes))
        };
        let (capture, observed_bytes) =
            acquired.map_err(|cause| NativeSiteCrawlErrorV1::Capture {
                target: target.clone(),
                cause,
            })?;
        let captured_at_unix_millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|duration| u64::try_from(duration.as_millis()).ok())
            .ok_or(SiteCrawlFailureV1::Clock)?;
        let (final_url, links, base) = match &capture {
            NativeCrawlResponseV2::Html(page) => {
                let html = parse_document(&page.html_bytes)
                    .map_err(|error| extraction_failure(&target, error))?;
                let links =
                    extract_links(&html).map_err(|error| extraction_failure(&target, error))?;
                let base = if inventory {
                    Some(document_base(&html, &page.checked_transport.final_url)?)
                } else {
                    None
                };
                (page.checked_transport.final_url.clone(), links, base)
            }
            NativeCrawlResponseV2::NonPage(page) => {
                (page.checked_transport.final_url.clone(), Vec::new(), None)
            }
        };
        let elapsed = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let elapsed_delta = elapsed.saturating_sub(frontier.progress().elapsed_millis);
        frontier.complete_with_document_base(
            &target,
            observed_bytes,
            elapsed_delta,
            CrawlPageOutcomeV1::Captured { final_url, links },
            base.as_ref(),
        )?;
        match capture {
            NativeCrawlResponseV2::Html(capture) => pages.push(NativeCrawledPageV1 {
                target,
                capture,
                captured_at_unix_millis,
            }),
            NativeCrawlResponseV2::NonPage(capture) => non_pages.push(NativeCrawledNonPageV2 {
                target,
                capture,
                captured_at_unix_millis,
            }),
        }
    }
    let capture = NativeSiteCaptureV1 {
        tenant_id,
        pages,
        progress: frontier.progress(),
        stop: frontier
            .stop_reason()
            .ok_or(SiteCrawlPolicyErrorV1::TargetOutstanding)?,
    };
    Ok(NativeCrawlBatch {
        capture,
        frontier,
        non_pages,
    })
}

/// Native capture and immutable storage form one bounded domain operation.
/// No sibling operation is invoked. This does not grant effect admission,
/// atomic Temporal receipt or retry permission. Partial archive files after
/// a storage failure are not a successful crawl result.
pub fn capture_admitted_site_and_persist_v1(
    request: SiteCrawlRequestV1,
    operator: &OperatorSiteCrawlPolicyV1,
    trusted_archive_root: &Path,
) -> Result<SiteCrawlResultV1, SiteCrawlFailureV1> {
    let capture = capture_admitted_site_v1(request, operator)?;
    crate::archive::persist_captured_site_v1(trusted_archive_root, capture)
}

/// Inventory-bearing capture through the same HTTPS owner and archive writer.
/// This native adapter is not yet a registered Temporal operation.
pub fn capture_admitted_site_inventory_and_persist_v2(
    request: SiteCrawlRequestV1,
    operator: &OperatorSiteCrawlPolicyV1,
    trusted_archive_root: &Path,
) -> Result<SiteCrawlInventoryResultV2, SiteCrawlFailureV2> {
    let round = SiteCrawlRequestV2 {
        crawl: request.clone(),
        resume_from: None,
    };
    let batch = capture_admitted_site(request, operator, true)?;
    let result = persist_inventory_batch(trusted_archive_root, batch, None)?;
    result.validate_round(&round)?;
    Ok(result)
}

/// The prior execution was observed in exact server Histories and its
/// output matched the independently read committed Web receipt. Private
/// fields prevent substituting a caller-supplied frontier at the send path.
pub struct VerifiedPreviousCrawlV2 {
    reference: CrawlContinuationRefV2,
    request: SiteCrawlRequestV2,
    result: SiteCrawlInventoryResultV2,
}

/// The native owner must load committed_result from its restricted receipt
/// read for the same tenant AND context, and attest those exact Histories.
/// No caller-supplied DTO is a substitute for ObservedCompletedOwnerV1.
pub(crate) fn verify_previous_crawl_v2(
    root: &Path,
    reference: &CrawlContinuationRefV2,
    observed: &ObservedCompletedOwnerV1,
    committed_result: &[u8],
    tenant_id: &str,
) -> Result<VerifiedPreviousCrawlV2, SiteCrawlFailureV2> {
    let invalid = || CrawlContinuationErrorV2::InvalidPreviousResult;
    let input = checkpoint_input_v2(
        reference,
        observed.invocation(),
        observed.result(),
        committed_result,
        tenant_id,
    )?;
    let (request, result) = decode_crawl_checkpoint_v2(input, committed_result)?;
    if request.crawl.seed.tenant_id != tenant_id {
        return Err(invalid().into());
    }
    result.validate_round(&request)?;
    verify_crawl_page_evidence_v2(root, &result)?;
    Ok(VerifiedPreviousCrawlV2 {
        reference: reference.clone(),
        request,
        result,
    })
}

// Structural comparison only: never substitutes for the attested History or
// independently scoped immutable SQL receipt required by the public verifier.
pub(crate) fn checkpoint_input_v2<'a>(
    reference: &CrawlContinuationRefV2,
    invocation: &'a OwnerInvocationV1,
    result: &OwnerResultV1,
    committed_result: &[u8],
    tenant_id: &str,
) -> Result<&'a [u8], CrawlContinuationErrorV2> {
    let invalid = || CrawlContinuationErrorV2::InvalidPreviousResult;
    let dispatch = &invocation.checked_dispatch;
    let contract = WebSiteCrawlV2::contract();
    if !reference.is_well_formed()
        || dispatch.scope.tenant_id != tenant_id
        || dispatch.execution_key != reference.dispatch_key
        || result.dispatch_execution_key != dispatch.execution_key
        || result.outputs.len() != contract.outputs.len()
        || committed_result.len() > MAX_CRAWL_RESULT_BYTES_V2
        || owner_content_hash(committed_result) != reference.result_content_hash
    {
        return Err(invalid());
    }
    let input = invocation
        .single_external_payload(&contract, b"{}")
        .map_err(|_| invalid())?;
    let port = PortId::from("sources");
    let output = result.outputs.get(&port).ok_or_else(invalid)?;
    if output.payload.as_slice() != committed_result
        || contract.outputs.get(&port) != Some(&output.schema)
        || output.scope != dispatch.scope
    {
        return Err(invalid());
    }
    Ok(input)
}

impl VerifiedPreviousCrawlV2 {
    /// Check that the requested next round is within the same continuation
    /// scope and actually has work left, before the owner can request a permit.
    pub(crate) fn frontier_for(
        &self,
        request: &SiteCrawlRequestV2,
    ) -> Result<CrawlFrontierV1, CrawlContinuationErrorV2> {
        if request.resume_from.as_ref() != Some(&self.reference) {
            return Err(CrawlContinuationErrorV2::InvalidPreviousResult);
        }
        CrawlFrontierV1::continue_inventory(
            request.crawl.clone(),
            &self.request.crawl,
            &self.result.inventory,
        )
    }
}

/// Continue only with a newly authorized round and the verified previous
/// committed result. All captures use the same guarded frontier loop.
pub fn continue_admitted_site_inventory_v2(
    request: SiteCrawlRequestV2,
    previous: VerifiedPreviousCrawlV2,
    operator: &OperatorSiteCrawlPolicyV1,
    root: &Path,
) -> Result<SiteCrawlInventoryResultV2, SiteCrawlFailureV2> {
    let frontier = previous.frontier_for(&request)?;
    operator
        .authorize(&request.crawl)
        .map_err(SiteCrawlFailureV1::from)?;
    let tenant = request.crawl.seed.tenant_id.clone();
    let batch = capture_with_frontier(frontier, tenant, operator, true)?;
    let result = persist_inventory_batch(root, batch, request.resume_from.clone())?;
    result.validate_round(&request)?;
    Ok(result)
}

fn persist_inventory_batch(
    root: &Path,
    batch: NativeCrawlBatch,
    resume_from: Option<CrawlContinuationRefV2>,
) -> Result<SiteCrawlInventoryResultV2, SiteCrawlFailureV1> {
    let NativeCrawlBatch {
        capture,
        frontier,
        non_pages,
    } = batch;
    let inventory = frontier
        .finish_inventory()
        .ok_or(SiteCrawlPolicyErrorV1::TargetOutstanding)?;
    let tenant_id = capture.tenant_id;
    let pages = crate::archive::persist_captured_pages(root, &tenant_id, capture.pages)?;
    let non_pages = non_pages
        .into_iter()
        .map(|item| crate::archive::persist_crawl_non_page_v2(root, &tenant_id, item))
        .collect::<Result<Vec<_>, _>>()?;
    let page_evidence = pages
        .iter()
        .map(|page| read_crawl_page_evidence_v2(root, &tenant_id, page))
        .collect::<Result<Vec<_>, _>>()?;
    let result = SiteCrawlInventoryResultV2 {
        tenant_id,
        resume_from,
        pages,
        non_pages,
        progress: capture.progress,
        stop: capture.stop,
        inventory,
        page_evidence,
    };
    verify_crawl_non_pages(root, &result)?;
    validate_crawl_result_size_v2(&result)?;
    Ok(result)
}

/// Read from the same immutable HTML and source evidence used for source
/// registration. No HTTP call, inferred redirect code or canonical selection.
pub(crate) fn read_crawl_page_evidence_v2(
    root: &Path,
    tenant_id: &str,
    page: &ArchivedCrawlPageV1,
) -> Result<CrawlPageEvidenceV2, SiteCrawlFailureV1> {
    let archive_failure = || SiteCrawlFailureV1::Archive {
        target: page.target.clone(),
    };
    let selected = SelectedWebCaptureV1::Crawl {
        tenant_id: tenant_id.to_owned(),
        page: page.clone(),
    };
    let verified =
        crate::archive::read_selected_capture_v1(root, &selected).map_err(|_| archive_failure())?;
    let evidence = verified.evidence();
    // Revision 1 evidence cannot prove the codes of redirect hops.
    let redirect_hops = evidence.redirect_hops.clone().ok_or_else(archive_failure)?;
    let html =
        parse_document(verified.html()).map_err(|error| extraction_failure(&page.target, error))?;
    let base = document_base(&html, &page.final_url)?;
    let canonical_declarations = canonical_declarations(&html, &base)
        .map_err(|error| extraction_failure(&page.target, error))?;
    Ok(CrawlPageEvidenceV2 {
        target: page.target.clone(),
        status_code: evidence.status_code,
        redirect_hops,
        document_base_url: base.to_string(),
        canonical_declarations,
    })
}

/// Verify exact page evidence on a later receipt read. The inventory and
/// original admission/History still require their own owner checks.
pub fn verify_crawl_page_evidence_v2(
    root: &Path,
    result: &SiteCrawlInventoryResultV2,
) -> Result<(), SiteCrawlFailureV1> {
    if result.page_evidence.len() != result.pages.len() {
        return Err(SiteCrawlPolicyErrorV1::UnexpectedCompletion.into());
    }
    for (page, claimed) in result.pages.iter().zip(&result.page_evidence) {
        let observed = read_crawl_page_evidence_v2(root, &result.tenant_id, page)?;
        if observed != *claimed {
            return Err(SiteCrawlFailureV1::Archive {
                target: page.target.clone(),
            });
        }
    }
    verify_crawl_non_pages(root, result)
}

fn verify_crawl_non_pages(
    root: &Path,
    result: &SiteCrawlInventoryResultV2,
) -> Result<(), SiteCrawlFailureV1> {
    use std::collections::BTreeSet;

    let attempted = result
        .inventory
        .discoveries
        .iter()
        .filter(|entry| entry.disposition == CrawlDispositionV2::Attempted)
        .map(|entry| (entry.target.url.as_str(), entry.target.depth))
        .collect::<BTreeSet<_>>();
    let observed = result
        .pages
        .iter()
        .map(|page| (page.target.url.as_str(), page.target.depth))
        .chain(
            result
                .non_pages
                .iter()
                .map(|page| (page.target.url.as_str(), page.target.depth)),
        )
        .collect::<BTreeSet<_>>();
    let pending = result
        .inventory
        .discoveries
        .iter()
        .filter(|entry| entry.disposition == CrawlDispositionV2::Pending)
        .count();
    let unique_urls = result
        .inventory
        .discoveries
        .iter()
        .map(|entry| entry.target.url.as_str())
        .collect::<BTreeSet<_>>();
    let issued = result
        .inventory
        .attempt_order
        .iter()
        .map(|target| (target.url.as_str(), target.depth))
        .collect::<BTreeSet<_>>();
    if attempted != observed
        || observed != issued
        || issued.len() != result.inventory.attempt_order.len()
        || unique_urls.len() != result.inventory.discoveries.len()
        || observed.len() != result.pages.len() + result.non_pages.len()
        || observed.len() != usize::from(result.progress.attempted_pages)
        || pending != result.progress.queued_pages
    {
        return Err(SiteCrawlPolicyErrorV1::UnexpectedCompletion.into());
    }
    for page in &result.non_pages {
        let checked = web_capture_archive::verify_crawl_non_page_v2(root, &result.tenant_id, page);
        checked.map_err(|_| SiteCrawlFailureV1::Archive {
            target: page.target.clone(),
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use web_fetch_contracts::runtime_policy::OperatorFetchPolicyV1;
    use web_fetch_contracts::WebFetchRequestV1;

    #[test]
    fn checkpoint_requires_exact_owner_revision_ports_scope_and_receipt() {
        use operation_protocol::{
            AdmittedArtifactV1, ArtifactBinding, BoundArtifactV1, CheckedDispatch, RunScope,
            TemporalExecutionIdentityV4, OWNER_INVOCATION_SCHEMA_REVISION,
        };
        use std::collections::BTreeMap;

        let contract = WebSiteCrawlV2::contract();
        let scope = RunScope {
            tenant_id: "tenant-a".into(),
            run_id: "previous-run".into(),
        };
        let reference = CrawlContinuationRefV2 {
            dispatch_key: "a".repeat(64),
            result_content_hash: owner_content_hash(b"result"),
        };
        let seed = PortId::from("seed");
        let sources = PortId::from("sources");
        let invocation = OwnerInvocationV1 {
            schema_revision: OWNER_INVOCATION_SCHEMA_REVISION,
            parent: TemporalExecutionIdentityV4 {
                workflow_id: "parent".into(),
                run_id: "parent-run".into(),
            },
            checked_dispatch: CheckedDispatch {
                plan_hash: "plan".into(),
                scope: scope.clone(),
                instance: "crawl".into(),
                operation: contract.reference,
                owner: contract.owner,
                effects: contract.effects,
                idempotency: contract.idempotency,
                input_hash: "b".repeat(64),
                execution_key: reference.dispatch_key.clone(),
            },
            command_bytes: b"{}".to_vec(),
            bound_inputs: BTreeMap::from([(
                seed.clone(),
                BoundArtifactV1 {
                    artifact_id: "seed".into(),
                    source: ArtifactBinding::External {
                        artifact: "seed".into(),
                    },
                    artifact: AdmittedArtifactV1 {
                        schema: contract.inputs[&seed].clone(),
                        scope: scope.clone(),
                        provenance: "test".into(),
                        payload: b"request".to_vec(),
                    },
                    produced_evidence: None,
                },
            )]),
        };
        let result = OwnerResultV1 {
            dispatch_execution_key: reference.dispatch_key.clone(),
            outputs: BTreeMap::from([(
                sources.clone(),
                AdmittedArtifactV1 {
                    schema: contract.outputs[&sources].clone(),
                    scope,
                    provenance: "test".into(),
                    payload: b"result".to_vec(),
                },
            )]),
            receipt_bytes: vec![],
        };
        let check = |input: &OwnerInvocationV1, output: &OwnerResultV1| {
            checkpoint_input_v2(&reference, input, output, b"result", "tenant-a").is_ok()
        };
        assert!(check(&invocation, &result));

        let mut wrong = invocation.clone();
        wrong.checked_dispatch.operation.revision = 1;
        assert!(!check(&wrong, &result));
        let mut wrong = invocation.clone();
        wrong.checked_dispatch.owner = "other-owner".into();
        assert!(!check(&wrong, &result));
        let mut wrong = invocation.clone();
        wrong.checked_dispatch.effects.clear();
        assert!(!check(&wrong, &result));
        let mut wrong = invocation.clone();
        let bound = wrong.bound_inputs.remove(&seed).unwrap();
        wrong.bound_inputs.insert("other".into(), bound);
        assert!(!check(&wrong, &result));

        let mut wrong = result.clone();
        wrong.dispatch_execution_key = "b".repeat(64);
        assert!(!check(&invocation, &wrong));
        let mut wrong = result.clone();
        let output = wrong.outputs.remove(&sources).unwrap();
        wrong.outputs.insert("other".into(), output);
        assert!(!check(&invocation, &wrong));
        let mut wrong = result.clone();
        wrong.outputs.get_mut(&sources).unwrap().scope.tenant_id = "other".into();
        assert!(!check(&invocation, &wrong));
        assert!(
            checkpoint_input_v2(&reference, &invocation, &result, b"wrong", "tenant-a").is_err()
        );
    }

    #[test]
    fn extracts_only_html_link_attributes_and_bounds_link_count() {
        assert_eq!(
            extract_links(
                &parse_document(
                    b"<script>location='/bad'</script><a href='/fee'>fee</a><area href='/map'>"
                )
                .unwrap()
            )
            .unwrap(),
            vec!["/fee".to_owned(), "/map".to_owned()]
        );
        assert_eq!(
            parse_document(&[0xff]).map(|_| ()),
            Err(LinkExtractionFailure::InvalidUtf8)
        );
        let html = "<a href='/x'>x</a>".repeat(MAX_CRAWL_LINKS_PER_PAGE_V1 + 1);
        assert_eq!(
            extract_links(&parse_document(html.as_bytes()).unwrap()),
            Err(LinkExtractionFailure::LinkLimit)
        );
    }

    #[test]
    fn canonical_declarations_preserve_conflict_absence_and_invalid_values() {
        let html = parse_document(
            br#"<head>
                <base href="/docs/">
                <link rel="alternate CANONICAL" href="page">
                <link rel="canonical" href="https://other.example.org/source">
                <link rel="canonical" href="javascript:bad()">
                <link rel="canonical">
                <link rel="stylesheet" href="/style.css">
            </head>"#,
        )
        .unwrap();
        let base = document_base(&html, "https://example.org/old").unwrap();
        assert_eq!(base.as_str(), "https://example.org/docs/");
        assert_eq!(
            canonical_declarations(&html, &base).unwrap(),
            vec![
                CrawlCanonicalDeclarationV2 {
                    href: Some("page".into()),
                    resolved_url: Some("https://example.org/docs/page".into()),
                },
                CrawlCanonicalDeclarationV2 {
                    href: Some("https://other.example.org/source".into()),
                    resolved_url: Some("https://other.example.org/source".into()),
                },
                CrawlCanonicalDeclarationV2 {
                    href: Some("javascript:bad()".into()),
                    resolved_url: None,
                },
                CrawlCanonicalDeclarationV2 {
                    href: None,
                    resolved_url: None,
                },
            ]
        );
    }

    #[test]
    fn independent_operator_denial_precedes_any_network_access() {
        let request = SiteCrawlRequestV1 {
            seed: WebFetchRequestV1 {
                tenant_id: "foreign".into(),
                source_url: "https://example.org/".into(),
                allowed_hosts: BTreeSet::from(["example.org".into()]),
                max_response_bytes: 1024,
                max_redirects: 1,
                timeout_seconds: 5,
            },
            max_pages: 2,
            max_depth: 1,
            max_total_bytes: 2048,
            max_total_seconds: 10,
        };
        let operator = OperatorSiteCrawlPolicyV1 {
            fetch: OperatorFetchPolicyV1 {
                authorized_tenant_id: "tenant-1".into(),
                allowed_hosts: BTreeSet::from(["example.org".into()]),
                max_response_bytes: 1024,
                max_redirects: 1,
                timeout_seconds: 5,
            },
            max_pages: 2,
            max_depth: 1,
            max_total_bytes: 2048,
            max_total_seconds: 10,
        };
        assert!(matches!(
            capture_admitted_site_v1(request.clone(), &operator),
            Err(NativeSiteCrawlErrorV1::Policy(
                SiteCrawlPolicyErrorV1::FetchPolicy(RuntimeWebFetchError::TenantNotAdmitted)
            ))
        ));
        assert!(matches!(
            capture_admitted_site_inventory_and_persist_v2(
                request,
                &operator,
                Path::new("unused-archive")
            ),
            Err(SiteCrawlFailureV2::Capture(NativeSiteCrawlErrorV1::Policy(
                SiteCrawlPolicyErrorV1::FetchPolicy(RuntimeWebFetchError::TenantNotAdmitted)
            )))
        ));
    }
}
