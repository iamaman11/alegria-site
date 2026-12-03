//! Real native bounded traversal, reusing the pinned HTTPS/robots transport.
//! This is an owner adapter, not an installed Temporal route, durable
//! snapshot receipt, or authority to publish acquired bytes.
use std::time::Instant;

use scraper::{Html, Selector};
use web_fetch_contracts::runtime_policy::RuntimeWebFetchError;
use web_fetch_contracts::site_crawl::{
    CrawlFrontierV1, CrawlPageOutcomeV1, CrawlProgressV1, CrawlTargetV1, OperatorSiteCrawlPolicyV1,
    SiteCrawlPolicyErrorV1, SiteCrawlRequestV1, MAX_CRAWL_LINKS_PER_PAGE_V1,
};

use crate::transport::{capture_admitted_crawl_page_v1, NativePageCaptureV1};

#[derive(Debug)]
pub enum NativeSiteCrawlErrorV1 {
    Policy(SiteCrawlPolicyErrorV1),
    Capture {
        target: CrawlTargetV1,
        cause: RuntimeWebFetchError,
    },
    InvalidHtml {
        target: CrawlTargetV1,
    },
    LinkLimit {
        target: CrawlTargetV1,
    },
}

impl From<SiteCrawlPolicyErrorV1> for NativeSiteCrawlErrorV1 {
    fn from(error: SiteCrawlPolicyErrorV1) -> Self {
        Self::Policy(error)
    }
}

#[derive(Debug)]
pub struct NativeSiteCaptureV1 {
    pub pages: Vec<(CrawlTargetV1, NativePageCaptureV1)>,
    pub progress: CrawlProgressV1,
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
    operator.authorize(&request)?;
    let started = Instant::now();
    let mut frontier = CrawlFrontierV1::new(request)?;
    let mut pages = Vec::new();
    while let Some((target, page_request)) = frontier.next_request()? {
        let (capture, observed_bytes) =
            capture_admitted_crawl_page_v1(&page_request, &operator.fetch).map_err(|cause| {
                NativeSiteCrawlErrorV1::Capture {
                    target: target.clone(),
                    cause,
                }
            })?;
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
        pages.push((target, capture));
    }
    Ok(NativeSiteCaptureV1 {
        pages,
        progress: frontier.progress(),
    })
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
            capture_admitted_site_v1(request, &operator),
            Err(NativeSiteCrawlErrorV1::Policy(
                SiteCrawlPolicyErrorV1::FetchPolicy(RuntimeWebFetchError::TenantNotAdmitted)
            ))
        ));
    }
}
