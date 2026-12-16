//! Real native bounded traversal, reusing the pinned HTTPS/robots transport.
//! This is an owner adapter, not an installed Temporal route, durable
//! snapshot receipt, or authority to publish acquired bytes.
use std::path::Path;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use scraper::{Html, Selector};
#[cfg(test)]
use web_fetch_contracts::runtime_policy::RuntimeWebFetchError;
use web_fetch_contracts::site_crawl::{
    CrawlFrontierV1, CrawlPageOutcomeV1, CrawlProgressV1, CrawlStopV1, CrawlTargetV1,
    OperatorSiteCrawlPolicyV1, SiteCrawlFailureV1, SiteCrawlInventoryResultV2,
    SiteCrawlPolicyErrorV1, SiteCrawlRequestV1, SiteCrawlResultV1, MAX_CRAWL_LINKS_PER_PAGE_V1,
    MAX_CRAWL_RESULT_BYTES_V1,
};

use web_https_transport::{capture_admitted_crawl_page_v1, NativePageCaptureV1};

// The contract owns the complete typed failure vocabulary.
pub use web_fetch_contracts::site_crawl::SiteCrawlFailureV1 as NativeSiteCrawlErrorV1;

#[derive(Debug)]
pub struct NativeCrawledPageV1 {
    pub(crate) target: CrawlTargetV1,
    pub(crate) capture: NativePageCaptureV1,
    pub(crate) captured_at_unix_millis: u64,
}

#[derive(Debug)]
pub struct NativeSiteCaptureV1 {
    pub(crate) tenant_id: String,
    pub(crate) pages: Vec<NativeCrawledPageV1>,
    pub(crate) progress: CrawlProgressV1,
    pub(crate) stop: CrawlStopV1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LinkExtractionFailure {
    InvalidUtf8,
    LinkLimit,
}

fn extract_links(bytes: &[u8]) -> Result<Vec<String>, LinkExtractionFailure> {
    // Invalid UTF-8 is explicit; never guess or silently transcode evidence.
    let text = std::str::from_utf8(bytes).map_err(|_| LinkExtractionFailure::InvalidUtf8)?;
    let html = Html::parse_document(text);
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
    capture_admitted_site(request, operator, false).map(|(capture, _)| capture)
}

fn capture_admitted_site(
    request: SiteCrawlRequestV1,
    operator: &OperatorSiteCrawlPolicyV1,
    inventory: bool,
) -> Result<(NativeSiteCaptureV1, CrawlFrontierV1), NativeSiteCrawlErrorV1> {
    operator.authorize(&request)?;
    let started = Instant::now();
    let tenant_id = request.seed.tenant_id.clone();
    let mut frontier = if inventory {
        CrawlFrontierV1::new_inventory(request)?
    } else {
        CrawlFrontierV1::new(request)?
    };
    let mut pages = Vec::new();
    while let Some((target, page_request)) = frontier
        .next_request_at(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX))?
    {
        let (capture, observed_bytes) =
            capture_admitted_crawl_page_v1(&page_request, &operator.fetch).map_err(|cause| {
                NativeSiteCrawlErrorV1::Capture {
                    target: target.clone(),
                    cause,
                }
            })?;
        let captured_at_unix_millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|duration| u64::try_from(duration.as_millis()).ok())
            .ok_or(SiteCrawlFailureV1::Clock)?;
        let links = extract_links(&capture.html_bytes).map_err(|error| match error {
            LinkExtractionFailure::LinkLimit => NativeSiteCrawlErrorV1::LinkLimit {
                target: target.clone(),
            },
            LinkExtractionFailure::InvalidUtf8 => NativeSiteCrawlErrorV1::InvalidHtml {
                target: target.clone(),
            },
        })?;
        let elapsed = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let elapsed_delta = elapsed.saturating_sub(frontier.progress().elapsed_millis);
        frontier.complete(
            &target,
            observed_bytes,
            elapsed_delta,
            CrawlPageOutcomeV1::Captured {
                final_url: capture.checked_transport.final_url.clone(),
                links,
            },
        )?;
        pages.push(NativeCrawledPageV1 {
            target,
            capture,
            captured_at_unix_millis,
        });
    }
    let capture = NativeSiteCaptureV1 {
        tenant_id,
        pages,
        progress: frontier.progress(),
        stop: frontier
            .stop_reason()
            .ok_or(SiteCrawlPolicyErrorV1::TargetOutstanding)?,
    };
    Ok((capture, frontier))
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
) -> Result<SiteCrawlInventoryResultV2, SiteCrawlFailureV1> {
    let (capture, frontier) = capture_admitted_site(request, operator, true)?;
    let inventory = frontier
        .finish_inventory()
        .ok_or(SiteCrawlPolicyErrorV1::TargetOutstanding)?;
    let crawl = crate::archive::persist_captured_site_v1(trusted_archive_root, capture)?;
    let result = SiteCrawlInventoryResultV2 { crawl, inventory };
    let bytes = serde_json::to_vec(&result).map_err(|_| SiteCrawlFailureV1::ResultTooLarge)?;
    if bytes.len() > MAX_CRAWL_RESULT_BYTES_V1 {
        return Err(SiteCrawlFailureV1::ResultTooLarge);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use web_fetch_contracts::runtime_policy::OperatorFetchPolicyV1;
    use web_fetch_contracts::WebFetchRequestV1;

    #[test]
    fn extracts_only_html_link_attributes_and_bounds_link_count() {
        assert_eq!(
            extract_links(
                b"<script>location='/bad'</script><a href='/fee'>fee</a><area href='/map'>"
            )
            .unwrap(),
            vec!["/fee".to_owned(), "/map".to_owned()]
        );
        assert_eq!(
            extract_links(&[0xff]),
            Err(LinkExtractionFailure::InvalidUtf8)
        );
        let html = "<a href='/x'>x</a>".repeat(MAX_CRAWL_LINKS_PER_PAGE_V1 + 1);
        assert_eq!(
            extract_links(html.as_bytes()),
            Err(LinkExtractionFailure::LinkLimit)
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
            Err(NativeSiteCrawlErrorV1::Policy(
                SiteCrawlPolicyErrorV1::FetchPolicy(RuntimeWebFetchError::TenantNotAdmitted)
            ))
        ));
    }
}
