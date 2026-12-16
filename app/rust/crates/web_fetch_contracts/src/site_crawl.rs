//! Bounded site-crawl frontier. All network effects remain with the existing
//! public HTTPS owner. The frontier does not grant DNS, robots, TLS, capture
//! or persistence authority, and it has no dependency on another operation.
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use operation_protocol::{
    ArtifactSchema, EffectId, IdempotencyPolicy, Operation, OperationContract, OperationRef, PortId,
};
use schemars::JsonSchema;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use url::Url;

use crate::runtime_policy::{
    check_operator_admission, CrawlNonPageReasonV2, OperatorFetchPolicyV1, RuntimeWebFetchError,
    WebFetchRedirectHopV1,
};
use crate::{
    validate_static_web_fetch_request_v1, WebFetchPolicyError, WebFetchRequestV1, MAX_URL_LENGTH_V1,
};

pub const MAX_CRAWL_PAGES_V1: u16 = 64;
pub const MAX_CRAWL_DEPTH_V1: u8 = 8;
pub const MAX_CRAWL_TOTAL_BYTES_V1: u32 = 16 * 1024 * 1024;
pub const MAX_CRAWL_LINKS_PER_PAGE_V1: usize = 1024;
pub const MAX_CRAWL_TOTAL_SECONDS_V1: u16 = 300;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteCrawlRequestV1 {
    pub seed: WebFetchRequestV1,
    #[schemars(range(min = 1, max = MAX_CRAWL_PAGES_V1))]
    pub max_pages: u16,
    #[schemars(range(max = MAX_CRAWL_DEPTH_V1))]
    pub max_depth: u8,
    #[schemars(range(min = 1, max = MAX_CRAWL_TOTAL_BYTES_V1))]
    pub max_total_bytes: u32,
    #[schemars(range(min = 1, max = MAX_CRAWL_TOTAL_SECONDS_V1))]
    pub max_total_seconds: u16,
}

/// Trusted configuration from the owner/issuer, not a request DTO.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperatorSiteCrawlPolicyV1 {
    pub fetch: OperatorFetchPolicyV1,
    pub max_pages: u16,
    pub max_depth: u8,
    pub max_total_bytes: u32,
    pub max_total_seconds: u16,
}

impl OperatorSiteCrawlPolicyV1 {
    pub fn authorize(&self, request: &SiteCrawlRequestV1) -> Result<(), SiteCrawlPolicyErrorV1> {
        let operator_hosts = check_operator_admission(&request.seed, &self.fetch)?;
        let requested_hosts = crate::checked_allowed_hosts(&request.seed.allowed_hosts)?;
        if !requested_hosts.is_subset(&operator_hosts)
            || request.max_pages > self.max_pages
            || request.max_depth > self.max_depth
            || request.max_total_bytes > self.max_total_bytes
            || request.max_total_seconds > self.max_total_seconds
        {
            return Err(SiteCrawlPolicyErrorV1::OperatorBudgetOrHostDenied);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CrawlTargetV1 {
    pub url: String,
    pub depth: u8,
}

/// Only a successfully captured page may supply a final URL and links.
/// Transport failure is an explicit terminal outcome for this target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CrawlPageOutcomeV1 {
    Captured {
        final_url: String,
        links: Vec<String>,
    },
    Failed,
}

#[derive(Debug, Error, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SiteCrawlPolicyErrorV1 {
    #[error("invalid crawl budget")]
    InvalidBudget,
    #[error("invalid seed request")]
    InvalidSeed(#[from] WebFetchPolicyError),
    #[error("independent operator crawl budget or host set denied")]
    OperatorBudgetOrHostDenied,
    #[error("independent fetch policy denied the crawl")]
    FetchPolicy(#[from] RuntimeWebFetchError),
    #[error("previous target has not been completed")]
    TargetOutstanding,
    #[error("completion does not match the outstanding target")]
    UnexpectedCompletion,
    #[error("capture exceeds the remaining total byte budget")]
    ByteBudgetExceeded,
    #[error("capture exceeds the remaining total elapsed-time budget")]
    TimeBudgetExceeded,
    #[error("discovered link budget exceeded")]
    LinkBudgetExceeded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CrawlProgressV1 {
    pub attempted_pages: u16,
    pub observed_body_bytes: u32,
    pub elapsed_millis: u64,
    pub queued_pages: usize,
}

/// Termination within the explicitly bounded request. Exhausting the
/// admitted frontier is not proof that every page of the website exists in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CrawlStopV1 {
    PageLimit,
    ByteLimit,
    TimeLimit,
    FrontierExhausted,
}

/// Disposition within one bounded traversal, not a statement that a page
/// exists or can be fetched under a later operator policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CrawlDispositionV2 {
    Pending,
    DepthLimited,
    Attempted,
    ReachedByRedirect,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CrawlDiscoveryV2 {
    pub target: CrawlTargetV1,
    pub discovered_from: Option<String>,
    pub disposition: CrawlDispositionV2,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CrawlSkippedLinksV2 {
    pub invalid: u32,
    pub outside_allowed_hosts: u32,
    pub duplicate: u32,
}

/// Unique admitted URLs, including the seed and unvisited remainder.
/// The original request bounds still govern every network effect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CrawlInventoryV2 {
    pub discoveries: Vec<CrawlDiscoveryV2>,
    /// Exact issuance order, including header-only and redirected outcomes.
    pub attempt_order: Vec<CrawlTargetV1>,
    pub skipped_links: CrawlSkippedLinksV2,
}

#[derive(Default)]
struct CrawlInventoryBuilder {
    discoveries: BTreeMap<String, CrawlDiscoveryV2>,
    attempt_order: Vec<CrawlTargetV1>,
    skipped_links: CrawlSkippedLinksV2,
    charged_bytes: usize,
}

impl CrawlInventoryBuilder {
    fn insert(&mut self, discovery: CrawlDiscoveryV2) -> Result<(), SiteCrawlPolicyErrorV1> {
        // Charge the actual encoded entry plus room for a longer disposition
        // and its array separator. An oversized inventory fails explicitly;
        // it must never be reported as a complete list.
        let bytes = serde_json::to_vec(&discovery)
            .map_err(|_| SiteCrawlPolicyErrorV1::LinkBudgetExceeded)?;
        let charged = self.charged_bytes + bytes.len() + 32;
        if charged > MAX_CRAWL_RESULT_BYTES_V1 {
            return Err(SiteCrawlPolicyErrorV1::LinkBudgetExceeded);
        }
        self.charged_bytes = charged;
        self.discoveries
            .insert(discovery.target.url.clone(), discovery);
        Ok(())
    }

    fn set_disposition(&mut self, url: &str, disposition: CrawlDispositionV2) {
        if let Some(discovery) = self.discoveries.get_mut(url) {
            discovery.disposition = disposition;
        }
    }

    fn finish(self) -> CrawlInventoryV2 {
        CrawlInventoryV2 {
            discoveries: self.discoveries.into_values().collect(),
            attempt_order: self.attempt_order,
            skipped_links: self.skipped_links,
        }
    }
}

/// Persisted immutable archive references. The native owner still must
/// bind this value to independent admission and genuine Temporal History.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ArchivedCrawlPageV1 {
    pub target: CrawlTargetV1,
    pub final_url: String,
    pub captured_at_unix_millis: u64,
    pub snapshot_key: String,
    pub evidence_key: String,
    pub content_hash: String,
    pub body_bytes: u32,
    pub robots_evidence_hash: String,
    pub redirect_chain_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteCrawlResultV1 {
    pub tenant_id: String,
    pub pages: Vec<ArchivedCrawlPageV1>,
    pub progress: CrawlProgressV1,
    pub stop: CrawlStopV1,
}

/// A declared canonical is an HTML observation, not a selected canonical
/// or authority to fetch its URL. Keep missing, invalid and conflicting
/// declarations rather than selecting one silently.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CrawlCanonicalDeclarationV2 {
    pub href: Option<String>,
    pub resolved_url: Option<String>,
}

/// Observations recomputed from one immutable capture and its evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CrawlPageEvidenceV2 {
    pub target: CrawlTargetV1,
    pub status_code: u16,
    pub redirect_hops: Vec<WebFetchRedirectHopV1>,
    pub document_base_url: String,
    pub canonical_declarations: Vec<CrawlCanonicalDeclarationV2>,
}

/// Verified headers and robots/redirect evidence for a terminal response
/// that supplied no complete HTML. No snapshot key or content hash is
/// exposed for a body that was not acquired.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ArchivedCrawlNonPageV2 {
    pub target: CrawlTargetV1,
    pub final_url: String,
    pub captured_at_unix_millis: u64,
    pub status_code: u16,
    pub content_type: String,
    pub reason: CrawlNonPageReasonV2,
    pub redirect_hops: Vec<WebFetchRedirectHopV1>,
    pub evidence_key: String,
    pub robots_evidence_hash: String,
    pub redirect_chain_hash: String,
}

/// Inventory-bearing native result. Its attempted page count includes
/// both complete HTML captures and independently observed non-pages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteCrawlInventoryResultV2 {
    pub tenant_id: String,
    pub pages: Vec<ArchivedCrawlPageV1>,
    pub non_pages: Vec<ArchivedCrawlNonPageV2>,
    pub progress: CrawlProgressV1,
    pub stop: CrawlStopV1,
    pub inventory: CrawlInventoryV2,
    pub page_evidence: Vec<CrawlPageEvidenceV2>,
}

#[derive(Debug, Error, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum SiteCrawlFailureV1 {
    #[error(transparent)]
    Owner(#[from] crate::WebOwnerLifecycleFailureV1),
    #[error(transparent)]
    Policy(#[from] SiteCrawlPolicyErrorV1),
    #[error("page capture failed")]
    Capture {
        target: CrawlTargetV1,
        cause: RuntimeWebFetchError,
    },
    #[error("page is not valid UTF-8")]
    InvalidHtml { target: CrawlTargetV1 },
    #[error("page exceeds discovered link budget")]
    LinkLimit { target: CrawlTargetV1 },
    #[error("owner clock is invalid")]
    Clock,
    #[error("immutable source archive write failed")]
    Archive { target: CrawlTargetV1 },
    #[error("crawl result exceeds the owner artifact envelope")]
    ResultTooLarge,
}

impl operation_protocol::OwnerFailureSchema for SiteCrawlFailureV1 {
    const SCHEMA_ID: &'static str = "web.site_crawl_failure";
    const SCHEMA_REVISION: u32 = 1;
}

pub const MAX_CRAWL_RESULT_BYTES_V1: usize = operation_protocol::DAG_MAX_RESULT_BYTES;
pub const CRAWL_EFFECT_ID_V1: &str = "web.site.crawl_and_persist";

pub struct WebSiteCrawlV1;

impl Operation for WebSiteCrawlV1 {
    type Input = SiteCrawlRequestV1;
    type Output = SiteCrawlResultV1;
    type Failure = SiteCrawlFailureV1;

    fn contract() -> OperationContract {
        OperationContract {
            reference: OperationRef {
                id: "web.site.crawl".into(),
                revision: 1,
            },
            owner: crate::OWNER_ID_V1.into(),
            inputs: BTreeMap::from([(
                PortId::from("seed"),
                ArtifactSchema {
                    id: "web.crawl_seed".into(),
                    revision: 1,
                },
            )]),
            outputs: BTreeMap::from([(
                PortId::from("sources"),
                ArtifactSchema {
                    id: "web.crawl_result".into(),
                    revision: 1,
                },
            )]),
            invalidates: BTreeSet::new(),
            effects: BTreeSet::from([EffectId::from(CRAWL_EFFECT_ID_V1)]),
            idempotency: IdempotencyPolicy::AtMostOnce,
        }
    }
}

/// One deterministic breadth-first traversal, with an explicit one-target
/// ownership handshake. Redirect and discovered URLs cannot enlarge the
/// request's exact allowed-host set. The transport must apply independent
/// operator policy and charge real decoded/wire bytes during every request;
/// this in-memory frontier is only the shared traversal and accounting core.
pub struct CrawlFrontierV1 {
    request: SiteCrawlRequestV1,
    queued: VecDeque<CrawlTargetV1>,
    seen: BTreeSet<String>,
    outstanding: Option<(CrawlTargetV1, u64)>,
    attempted_pages: u16,
    observed_body_bytes: u32,
    elapsed_millis: u64,
    inventory: Option<CrawlInventoryBuilder>,
}

impl CrawlFrontierV1 {
    pub fn new(request: SiteCrawlRequestV1) -> Result<Self, SiteCrawlPolicyErrorV1> {
        validate_static_web_fetch_request_v1(&request.seed)?;
        if !(1..=MAX_CRAWL_PAGES_V1).contains(&request.max_pages)
            || request.max_depth > MAX_CRAWL_DEPTH_V1
            || !(1..=MAX_CRAWL_TOTAL_BYTES_V1).contains(&request.max_total_bytes)
            || !(1..=MAX_CRAWL_TOTAL_SECONDS_V1).contains(&request.max_total_seconds)
            || request.seed.max_response_bytes > request.max_total_bytes
        {
            return Err(SiteCrawlPolicyErrorV1::InvalidBudget);
        }
        let url = Url::parse(&request.seed.source_url)
            .map_err(|_| WebFetchPolicyError::InvalidUrl)?
            .to_string();
        Ok(Self {
            request,
            queued: VecDeque::from([CrawlTargetV1 {
                url: url.clone(),
                depth: 0,
            }]),
            seen: BTreeSet::from([url]),
            outstanding: None,
            attempted_pages: 0,
            observed_body_bytes: 0,
            elapsed_millis: 0,
            inventory: None,
        })
    }

    /// The same frontier and authorization, with an explicit inventory rather
    /// than the legacy page-limited queue. This does not register a new
    /// operation or grant more network calls.
    pub fn new_inventory(request: SiteCrawlRequestV1) -> Result<Self, SiteCrawlPolicyErrorV1> {
        let mut frontier = Self::new(request)?;
        let mut inventory = CrawlInventoryBuilder::default();
        for seed in &frontier.queued {
            inventory.insert(CrawlDiscoveryV2 {
                target: seed.clone(),
                discovered_from: None,
                disposition: CrawlDispositionV2::Pending,
            })?;
        }
        frontier.inventory = Some(inventory);
        Ok(frontier)
    }

    pub fn finish_inventory(self) -> Option<CrawlInventoryV2> {
        self.stop_reason()?;
        self.inventory.map(CrawlInventoryBuilder::finish)
    }

    pub fn progress(&self) -> CrawlProgressV1 {
        CrawlProgressV1 {
            attempted_pages: self.attempted_pages,
            observed_body_bytes: self.observed_body_bytes,
            elapsed_millis: self.elapsed_millis,
            queued_pages: self.queued.len(),
        }
    }

    /// The returned per-page budget is reduced BEFORE the next network call.
    pub fn next_request(
        &mut self,
    ) -> Result<Option<(CrawlTargetV1, WebFetchRequestV1)>, SiteCrawlPolicyErrorV1> {
        self.next_request_at(self.elapsed_millis)
    }

    /// The actual owner supplies its monotonic elapsed time BEFORE issuing
    /// the next request, including gaps between completed captures.
    pub fn next_request_at(
        &mut self,
        elapsed_millis: u64,
    ) -> Result<Option<(CrawlTargetV1, WebFetchRequestV1)>, SiteCrawlPolicyErrorV1> {
        if self.outstanding.is_some() {
            return Err(SiteCrawlPolicyErrorV1::TargetOutstanding);
        }
        if elapsed_millis < self.elapsed_millis
            || elapsed_millis > u64::from(self.request.max_total_seconds) * 1000
        {
            return Err(SiteCrawlPolicyErrorV1::TimeBudgetExceeded);
        }
        self.elapsed_millis = elapsed_millis;
        let remaining = self.request.max_total_bytes - self.observed_body_bytes;
        let remaining_millis =
            u64::from(self.request.max_total_seconds) * 1000 - self.elapsed_millis;
        if remaining == 0
            || remaining_millis < 1000
            || self.attempted_pages >= self.request.max_pages
        {
            return Ok(None);
        }
        let Some(target) = self.queued.pop_front() else {
            return Ok(None);
        };
        let mut request = self.request.seed.clone();
        request.source_url = target.url.clone();
        request.max_response_bytes = request.max_response_bytes.min(remaining);
        request.timeout_seconds = request
            .timeout_seconds
            .min((remaining_millis / 1000).min(255) as u8);
        self.attempted_pages += 1;
        if let Some(inventory) = &mut self.inventory {
            inventory.set_disposition(&target.url, CrawlDispositionV2::Attempted);
            inventory.attempt_order.push(target.clone());
        }
        self.outstanding = Some((target.clone(), u64::from(request.timeout_seconds) * 1000));
        Ok(Some((target, request)))
    }

    /// A stop reason exists only after the outstanding capture is accounted for.
    pub fn stop_reason(&self) -> Option<CrawlStopV1> {
        if self.outstanding.is_some() {
            return None;
        }
        if self.inventory.is_some() && self.queued.is_empty() {
            Some(CrawlStopV1::FrontierExhausted)
        } else if self.attempted_pages >= self.request.max_pages {
            Some(CrawlStopV1::PageLimit)
        } else if self.observed_body_bytes >= self.request.max_total_bytes {
            Some(CrawlStopV1::ByteLimit)
        } else if u64::from(self.request.max_total_seconds) * 1000 - self.elapsed_millis < 1000 {
            Some(CrawlStopV1::TimeLimit)
        } else if self.queued.is_empty() {
            Some(CrawlStopV1::FrontierExhausted)
        } else {
            None
        }
    }

    /// Consume real observed bytes even on a failed page. Failed captures must
    /// provide no links. The caller cannot skip accounting to retry a target.
    pub fn complete(
        &mut self,
        target: &CrawlTargetV1,
        observed_body_bytes: u32,
        elapsed_millis: u64,
        outcome: CrawlPageOutcomeV1,
    ) -> Result<(), SiteCrawlPolicyErrorV1> {
        self.complete_with_document_base(target, observed_body_bytes, elapsed_millis, outcome, None)
    }

    /// Resolve discovered hrefs against the observed HTML document base, if
    /// provided. It cannot grant access: the resulting URL still passes the
    /// exact seed allowlist and independent transport admission.
    pub fn complete_with_document_base(
        &mut self,
        target: &CrawlTargetV1,
        observed_body_bytes: u32,
        elapsed_millis: u64,
        outcome: CrawlPageOutcomeV1,
        document_base: Option<&Url>,
    ) -> Result<(), SiteCrawlPolicyErrorV1> {
        let Some((pending, issued_millis)) = self.outstanding.as_ref() else {
            return Err(SiteCrawlPolicyErrorV1::UnexpectedCompletion);
        };
        if pending != target {
            return Err(SiteCrawlPolicyErrorV1::UnexpectedCompletion);
        }
        let remaining = self.request.max_total_bytes - self.observed_body_bytes;
        if observed_body_bytes > remaining.min(self.request.seed.max_response_bytes) {
            return Err(SiteCrawlPolicyErrorV1::ByteBudgetExceeded);
        }
        let remaining_millis =
            u64::from(self.request.max_total_seconds) * 1000 - self.elapsed_millis;
        if elapsed_millis > remaining_millis.min(*issued_millis) {
            return Err(SiteCrawlPolicyErrorV1::TimeBudgetExceeded);
        }
        let page = match outcome {
            CrawlPageOutcomeV1::Failed => None,
            CrawlPageOutcomeV1::Captured { final_url, links } => {
                if links.len() > MAX_CRAWL_LINKS_PER_PAGE_V1 {
                    return Err(SiteCrawlPolicyErrorV1::LinkBudgetExceeded);
                }
                let mut final_request = self.request.seed.clone();
                final_request.source_url = final_url.clone();
                validate_static_web_fetch_request_v1(&final_request)?;
                let base = Url::parse(&final_url).map_err(|_| WebFetchPolicyError::InvalidUrl)?;
                Some((base, links))
            }
        };
        let mut candidates = BTreeSet::new();
        if let Some((base, links)) = &page {
            let mut skipped = CrawlSkippedLinksV2::default();
            if observed_body_bytes > 0
                && (self.inventory.is_some() || target.depth < self.request.max_depth)
            {
                for link in links {
                    match self.discovered_url(document_base.unwrap_or(base), link) {
                        Ok(url) => {
                            if url == base.as_str()
                                || self.seen.contains(&url)
                                || !candidates.insert(url)
                            {
                                skipped.duplicate += 1;
                            }
                        }
                        Err(WebFetchPolicyError::HostNotAllowed) => {
                            skipped.outside_allowed_hosts += 1;
                        }
                        Err(_) => skipped.invalid += 1,
                    }
                }
            }
            if self.inventory.is_some() {
                self.record_inventory(target, base, &candidates, skipped)?;
            }
        }
        self.observed_body_bytes += observed_body_bytes;
        self.elapsed_millis += elapsed_millis;
        self.outstanding = None;
        let Some((base, _)) = page else {
            return Ok(());
        };
        self.seen.insert(base.to_string());
        // A redirect may end at an already queued page. Avoid fetching it
        // again; the count already charged for the actual attempted request.
        self.queued.retain(|pending| pending.url != base.as_str());
        for url in candidates {
            if self.inventory.is_none()
                && self.attempted_pages as usize + self.queued.len()
                    >= self.request.max_pages as usize
            {
                break;
            }
            if self.seen.insert(url.clone()) && target.depth < self.request.max_depth {
                self.queued.push_back(CrawlTargetV1 {
                    url,
                    depth: target.depth + 1,
                });
            }
        }
        Ok(())
    }

    fn record_inventory(
        &mut self,
        target: &CrawlTargetV1,
        base: &Url,
        candidates: &BTreeSet<String>,
        skipped: CrawlSkippedLinksV2,
    ) -> Result<(), SiteCrawlPolicyErrorV1> {
        let depth_limited = target.depth >= self.request.max_depth;
        let mut additions = CrawlInventoryBuilder::default();
        for url in candidates {
            let discovery = CrawlDiscoveryV2 {
                target: CrawlTargetV1 {
                    url: url.clone(),
                    depth: target.depth + 1,
                },
                discovered_from: Some(base.to_string()),
                disposition: if depth_limited {
                    CrawlDispositionV2::DepthLimited
                } else {
                    CrawlDispositionV2::Pending
                },
            };
            additions.insert(discovery)?;
        }
        let inventory = self.inventory.as_mut().expect("inventory traversal");
        if inventory.charged_bytes + additions.charged_bytes > MAX_CRAWL_RESULT_BYTES_V1 {
            return Err(SiteCrawlPolicyErrorV1::LinkBudgetExceeded);
        }
        // All fallible validation precedes mutation, including the byte limit.
        if base.as_str() != target.url {
            if let Some(discovery) = inventory.discoveries.get_mut(base.as_str()) {
                if matches!(
                    discovery.disposition,
                    CrawlDispositionV2::Pending | CrawlDispositionV2::DepthLimited
                ) {
                    discovery.disposition = CrawlDispositionV2::ReachedByRedirect;
                }
            }
        }
        inventory.charged_bytes += additions.charged_bytes;
        inventory.skipped_links.invalid += skipped.invalid;
        inventory.skipped_links.outside_allowed_hosts += skipped.outside_allowed_hosts;
        inventory.skipped_links.duplicate += skipped.duplicate;
        inventory.discoveries.extend(additions.discoveries);
        Ok(())
    }

    fn discovered_url(&self, base: &Url, link: &str) -> Result<String, WebFetchPolicyError> {
        if link.len() > MAX_URL_LENGTH_V1
            || link.chars().any(char::is_control)
            || link.contains('\\')
        {
            return Err(WebFetchPolicyError::InvalidUrl);
        }
        let mut url = base
            .join(link)
            .map_err(|_| WebFetchPolicyError::InvalidUrl)?;
        url.set_fragment(None);
        let mut discovered = self.request.seed.clone();
        discovered.source_url = url.to_string();
        validate_static_web_fetch_request_v1(&discovered)?;
        Ok(discovered.source_url)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> SiteCrawlRequestV1 {
        SiteCrawlRequestV1 {
            seed: WebFetchRequestV1 {
                tenant_id: "tenant-1".into(),
                source_url: "https://example.org/".into(),
                allowed_hosts: BTreeSet::from(["example.org".into()]),
                max_response_bytes: 100,
                max_redirects: 2,
                timeout_seconds: 10,
            },
            max_pages: 3,
            max_depth: 1,
            max_total_bytes: 150,
            max_total_seconds: 12,
        }
    }

    #[test]
    fn traversal_is_bounded_deduplicated_and_never_extends_host_allowlist() {
        let mut crawl = CrawlFrontierV1::new(request()).unwrap();
        let (root, first) = crawl.next_request().unwrap().unwrap();
        assert_eq!(first.max_response_bytes, 100);
        assert!(matches!(
            crawl.next_request(),
            Err(SiteCrawlPolicyErrorV1::TargetOutstanding)
        ));
        crawl
            .complete(
                &root,
                90,
                7000,
                CrawlPageOutcomeV1::Captured {
                    final_url: root.url.clone(),
                    links: vec![
                        "/z".into(),
                        "/a".into(),
                        "/a#duplicate".into(),
                        "/".into(),
                        "http://example.org/insecure".into(),
                        "https://foreign.org/".into(),
                        "https://127.0.0.1/".into(),
                    ],
                },
            )
            .unwrap();
        let (next, reduced) = crawl.next_request().unwrap().unwrap();
        assert_eq!(next.url, "https://example.org/a");
        assert_eq!(next.depth, 1);
        assert_eq!(reduced.max_response_bytes, 60);
        assert_eq!(reduced.timeout_seconds, 5);
        assert_eq!(
            crawl.complete(&root, 1, 0, CrawlPageOutcomeV1::Failed),
            Err(SiteCrawlPolicyErrorV1::UnexpectedCompletion)
        );
        assert_eq!(
            crawl.complete(&next, 61, 0, CrawlPageOutcomeV1::Failed),
            Err(SiteCrawlPolicyErrorV1::ByteBudgetExceeded)
        );
        assert_eq!(
            crawl.complete(&next, 50, 5001, CrawlPageOutcomeV1::Failed),
            Err(SiteCrawlPolicyErrorV1::TimeBudgetExceeded)
        );
        crawl
            .complete(
                &next,
                50,
                3000,
                CrawlPageOutcomeV1::Captured {
                    final_url: next.url.clone(),
                    links: vec!["/deeper".into()],
                },
            )
            .unwrap();
        let (last, reduced) = crawl.next_request().unwrap().unwrap();
        assert_eq!(last.url, "https://example.org/z");
        assert_eq!(reduced.max_response_bytes, 10);
        assert_eq!(reduced.timeout_seconds, 2);
        crawl
            .complete(&last, 10, 2000, CrawlPageOutcomeV1::Failed)
            .unwrap();
        assert!(crawl.next_request().unwrap().is_none());
        assert_eq!(crawl.progress().attempted_pages, 3);
        assert_eq!(crawl.progress().observed_body_bytes, 150);
        assert_eq!(crawl.progress().elapsed_millis, 12_000);
    }

    #[test]
    fn document_base_resolves_links_without_extending_authorized_hosts() {
        let mut crawl = CrawlFrontierV1::new_inventory(request()).unwrap();
        let (root, _) = crawl.next_request().unwrap().unwrap();
        let base = Url::parse("https://foreign.org/directory/").unwrap();
        crawl
            .complete_with_document_base(
                &root,
                10,
                100,
                CrawlPageOutcomeV1::Captured {
                    final_url: root.url.clone(),
                    links: vec!["relative".into(), "https://example.org/allowed".into()],
                },
                Some(&base),
            )
            .unwrap();
        let (next, _) = crawl.next_request().unwrap().unwrap();
        assert_eq!(next.url, "https://example.org/allowed");
        crawl
            .complete(&next, 10, 100, CrawlPageOutcomeV1::Failed)
            .unwrap();
        assert!(crawl.next_request().unwrap().is_none());
        let inventory = crawl.finish_inventory().unwrap();
        assert_eq!(inventory.skipped_links.outside_allowed_hosts, 1);
        assert!(inventory
            .discoveries
            .iter()
            .all(|entry| !entry.target.url.contains("foreign.org")));
        assert_eq!(
            inventory.discoveries[1].discovered_from.as_deref(),
            Some(root.url.as_str())
        );
    }

    #[test]
    fn observed_non_page_does_not_discard_the_remaining_crawl() {
        let mut crawl = CrawlFrontierV1::new_inventory(request()).unwrap();
        let (root, _) = crawl.next_request().unwrap().unwrap();
        crawl
            .complete(
                &root,
                10,
                100,
                CrawlPageOutcomeV1::Captured {
                    final_url: root.url.clone(),
                    links: vec!["/a".into(), "/b".into(), "/c".into()],
                },
            )
            .unwrap();
        let (first, _) = crawl.next_request().unwrap().unwrap();
        assert_eq!(first.url, "https://example.org/a");
        // The authorized request ended at /b with observed headers only.
        // Charge its real bytes, retain the final URL, discover no links.
        crawl
            .complete(
                &first,
                5,
                100,
                CrawlPageOutcomeV1::Captured {
                    final_url: "https://example.org/b".into(),
                    links: Vec::new(),
                },
            )
            .unwrap();
        let (next, _) = crawl.next_request().unwrap().unwrap();
        assert_eq!(next.url, "https://example.org/c");
        crawl
            .complete(
                &next,
                20,
                100,
                CrawlPageOutcomeV1::Captured {
                    final_url: next.url.clone(),
                    links: Vec::new(),
                },
            )
            .unwrap();
        assert_eq!(crawl.progress().attempted_pages, 3);
        assert_eq!(crawl.progress().observed_body_bytes, 35);
        assert!(crawl.next_request().unwrap().is_none());
        let inventory = crawl.finish_inventory().unwrap();
        assert_eq!(
            inventory.discoveries[2].disposition,
            CrawlDispositionV2::ReachedByRedirect
        );
        assert_eq!(inventory.attempt_order, vec![root, first, next]);
    }

    #[test]
    fn inventory_returns_all_admitted_remainder_at_page_limit() {
        let mut request = request();
        request.max_pages = 1;
        let mut crawl = CrawlFrontierV1::new_inventory(request).unwrap();
        let (root, _) = crawl.next_request().unwrap().unwrap();
        crawl
            .complete(
                &root,
                10,
                100,
                CrawlPageOutcomeV1::Captured {
                    final_url: root.url.clone(),
                    links: vec![
                        "/c".into(),
                        "/a".into(),
                        "/b".into(),
                        "/a#duplicate".into(),
                        "https://foreign.org/".into(),
                        "http://example.org/insecure".into(),
                    ],
                },
            )
            .unwrap();
        assert!(crawl.next_request().unwrap().is_none());
        assert_eq!(crawl.stop_reason(), Some(CrawlStopV1::PageLimit));
        assert_eq!(crawl.progress().queued_pages, 3);
        let inventory = crawl.finish_inventory().unwrap();
        let pending: Vec<_> = inventory
            .discoveries
            .iter()
            .filter(|entry| entry.disposition == CrawlDispositionV2::Pending)
            .map(|entry| entry.target.url.as_str())
            .collect();
        assert_eq!(
            pending,
            [
                "https://example.org/a",
                "https://example.org/b",
                "https://example.org/c"
            ]
        );
        assert_eq!(inventory.skipped_links.duplicate, 1);
        assert_eq!(inventory.skipped_links.outside_allowed_hosts, 1);
        assert_eq!(inventory.skipped_links.invalid, 1);
        assert!(inventory
            .discoveries
            .iter()
            .filter(|entry| entry.disposition == CrawlDispositionV2::Pending)
            .all(|entry| entry.discovered_from.as_deref() == Some(root.url.as_str())));
    }

    #[test]
    fn inventory_reports_exhaustion_if_exact_page_limit_has_no_remainder() {
        let mut request = request();
        request.max_pages = 1;
        let mut crawl = CrawlFrontierV1::new_inventory(request).unwrap();
        let (root, _) = crawl.next_request().unwrap().unwrap();
        crawl
            .complete(
                &root,
                10,
                100,
                CrawlPageOutcomeV1::Captured {
                    final_url: root.url.clone(),
                    links: Vec::new(),
                },
            )
            .unwrap();
        assert_eq!(crawl.stop_reason(), Some(CrawlStopV1::FrontierExhausted));
        assert_eq!(crawl.finish_inventory().unwrap().discoveries.len(), 1);
    }

    #[test]
    fn inventory_distinguishes_depth_remainder_from_redirect_reached() {
        let mut crawl = CrawlFrontierV1::new_inventory(request()).unwrap();
        let (root, _) = crawl.next_request().unwrap().unwrap();
        crawl
            .complete(
                &root,
                10,
                100,
                CrawlPageOutcomeV1::Captured {
                    final_url: root.url.clone(),
                    links: vec!["/a".into(), "/b".into()],
                },
            )
            .unwrap();
        let (next, _) = crawl.next_request().unwrap().unwrap();
        assert_eq!(next.url, "https://example.org/a");
        crawl
            .complete(
                &next,
                10,
                100,
                CrawlPageOutcomeV1::Captured {
                    final_url: "https://example.org/b".into(),
                    links: vec!["/deeper".into()],
                },
            )
            .unwrap();
        assert!(crawl.next_request().unwrap().is_none());
        assert_eq!(crawl.stop_reason(), Some(CrawlStopV1::FrontierExhausted));
        let inventory = crawl.finish_inventory().unwrap();
        let depth_limited = inventory
            .discoveries
            .iter()
            .find(|entry| entry.target.url.ends_with("/deeper"))
            .unwrap();
        assert_eq!(depth_limited.target.depth, 2);
        assert_eq!(depth_limited.disposition, CrawlDispositionV2::DepthLimited);
        assert_eq!(
            depth_limited.discovered_from.as_deref(),
            Some("https://example.org/b")
        );
        let redirected = inventory
            .discoveries
            .iter()
            .find(|entry| entry.target.url.ends_with("/b"))
            .unwrap();
        assert_eq!(
            redirected.disposition,
            CrawlDispositionV2::ReachedByRedirect
        );
    }

    #[test]
    fn inventory_retains_pending_targets_at_byte_and_time_limits() {
        for (total_bytes, elapsed, expected_stop) in [
            (100, 100, CrawlStopV1::ByteLimit),
            (10, 10_000, CrawlStopV1::TimeLimit),
        ] {
            let mut crawl = CrawlFrontierV1::new_inventory(request()).unwrap();
            let (root, _) = crawl.next_request().unwrap().unwrap();
            crawl
                .complete(
                    &root,
                    total_bytes,
                    elapsed,
                    CrawlPageOutcomeV1::Captured {
                        final_url: root.url.clone(),
                        links: vec!["/next".into(), "/other".into()],
                    },
                )
                .unwrap();
            if expected_stop == CrawlStopV1::ByteLimit {
                let (next, _) = crawl.next_request().unwrap().unwrap();
                crawl
                    .complete(
                        &next,
                        50,
                        100,
                        CrawlPageOutcomeV1::Captured {
                            final_url: next.url.clone(),
                            links: Vec::new(),
                        },
                    )
                    .unwrap();
            } else {
                assert!(crawl.next_request_at(11_500).unwrap().is_none());
            }
            assert_eq!(crawl.stop_reason(), Some(expected_stop));
            let inventory = crawl.finish_inventory().unwrap();
            let pending = inventory
                .discoveries
                .iter()
                .filter(|entry| entry.disposition == CrawlDispositionV2::Pending)
                .count();
            let expected_pending = if expected_stop == CrawlStopV1::TimeLimit {
                2
            } else {
                1
            };
            assert_eq!(pending, expected_pending);
        }
    }

    #[test]
    fn oversized_inventory_rejects_completion_without_silent_truncation() {
        let mut crawl = CrawlFrontierV1::new_inventory(request()).unwrap();
        let (root, _) = crawl.next_request().unwrap().unwrap();
        let suffix = "x".repeat(3000);
        let links = (0..MAX_CRAWL_LINKS_PER_PAGE_V1)
            .map(|index| format!("/{index}/{suffix}"))
            .collect();
        assert_eq!(
            crawl.complete(
                &root,
                10,
                100,
                CrawlPageOutcomeV1::Captured {
                    final_url: root.url.clone(),
                    links,
                },
            ),
            Err(SiteCrawlPolicyErrorV1::LinkBudgetExceeded)
        );
        assert_eq!(crawl.progress().observed_body_bytes, 0);
        assert!(crawl.stop_reason().is_none());
        assert!(crawl.finish_inventory().is_none());
    }

    #[test]
    fn exact_contract_and_elapsed_budget_are_independent() {
        let contract = WebSiteCrawlV1::contract();
        assert_eq!(contract.reference.id.as_str(), "web.site.crawl");
        assert_eq!(
            contract.inputs[&PortId::from("seed")].id.as_str(),
            "web.crawl_seed"
        );
        assert_eq!(
            contract.outputs[&PortId::from("sources")].id.as_str(),
            "web.crawl_result"
        );
        assert_eq!(contract.idempotency, IdempotencyPolicy::AtMostOnce);
        assert!(contract
            .effects
            .contains(&EffectId::from(CRAWL_EFFECT_ID_V1)));
        assert!(!contract
            .effects
            .contains(&EffectId::from(crate::EFFECT_ID_V1)));
        let mut crawl = CrawlFrontierV1::new(request()).unwrap();
        let (target, issued) = crawl.next_request_at(4000).unwrap().unwrap();
        assert_eq!(issued.timeout_seconds, 8);
        assert!(crawl.stop_reason().is_none());
        assert_eq!(
            crawl.complete(&target, 1, 8001, CrawlPageOutcomeV1::Failed),
            Err(SiteCrawlPolicyErrorV1::TimeBudgetExceeded)
        );
        crawl
            .complete(
                &target,
                1,
                7000,
                CrawlPageOutcomeV1::Captured {
                    final_url: target.url.clone(),
                    links: vec!["/next".into()],
                },
            )
            .unwrap();
        assert!(crawl.next_request_at(11_500).unwrap().is_none());
        assert_eq!(crawl.stop_reason(), Some(CrawlStopV1::TimeLimit));
    }

    #[test]
    fn caller_limits_cannot_expand_independent_operator_authority() {
        let mut request = request();
        let operator = OperatorSiteCrawlPolicyV1 {
            fetch: OperatorFetchPolicyV1 {
                authorized_tenant_id: "tenant-1".into(),
                allowed_hosts: BTreeSet::from(["example.org".into()]),
                max_response_bytes: 100,
                max_redirects: 2,
                timeout_seconds: 10,
            },
            max_pages: 3,
            max_depth: 1,
            max_total_bytes: 150,
            max_total_seconds: 12,
        };
        operator.authorize(&request).unwrap();
        request.seed.allowed_hosts.insert("foreign.org".into());
        assert_eq!(
            operator.authorize(&request),
            Err(SiteCrawlPolicyErrorV1::OperatorBudgetOrHostDenied)
        );
        request.seed.allowed_hosts.remove("foreign.org");
        request.max_total_seconds = 13;
        assert_eq!(
            operator.authorize(&request),
            Err(SiteCrawlPolicyErrorV1::OperatorBudgetOrHostDenied)
        );
        request.max_total_seconds = 12;
        request.seed.tenant_id = "foreign".into();
        assert_eq!(
            operator.authorize(&request),
            Err(SiteCrawlPolicyErrorV1::FetchPolicy(
                RuntimeWebFetchError::TenantNotAdmitted
            ))
        );
    }

    #[test]
    fn invalid_budget_and_cross_host_redirect_are_denied() {
        let mut bad = request();
        bad.max_pages = MAX_CRAWL_PAGES_V1 + 1;
        assert!(matches!(
            CrawlFrontierV1::new(bad),
            Err(SiteCrawlPolicyErrorV1::InvalidBudget)
        ));
        let mut crawl = CrawlFrontierV1::new(request()).unwrap();
        let (root, _) = crawl.next_request().unwrap().unwrap();
        assert!(matches!(
            crawl.complete(
                &root,
                10,
                1,
                CrawlPageOutcomeV1::Captured {
                    final_url: "https://foreign.org/".into(),
                    links: Vec::new(),
                }
            ),
            Err(SiteCrawlPolicyErrorV1::InvalidSeed(
                WebFetchPolicyError::HostNotAllowed
            ))
        ));
    }
}
