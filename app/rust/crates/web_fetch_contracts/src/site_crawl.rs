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

/// Exact previous committed execution identity. The reference itself grants
/// no authority; the live owner must load and attest its receipt and History.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CrawlContinuationRefV2 {
    pub dispatch_key: String,
    pub result_content_hash: String,
}

impl CrawlContinuationRefV2 {
    pub fn is_well_formed(&self) -> bool {
        [&self.dispatch_key, &self.result_content_hash]
            .into_iter()
            .all(|value| {
                value.len() == 64
                    && value
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            })
    }
}

/// Each round has a freshly authorized budget. Only a previous committed
/// crawl result may supply the next frontier, never a caller URL list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteCrawlRequestV2 {
    pub crawl: SiteCrawlRequestV1,
    pub resume_from: Option<CrawlContinuationRefV2>,
}

#[derive(Debug, Error, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CrawlContinuationErrorV2 {
    #[error("previous committed crawl receipt or checkpoint differs")]
    InvalidPreviousResult,
    #[error("continuation must keep tenant, seed and host scope; depth cannot shrink")]
    ScopeMismatch,
    #[error("no admitted remainder for this depth")]
    NothingToContinue,
    #[error(transparent)]
    Policy(#[from] SiteCrawlPolicyErrorV1),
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
    PreviouslyAttempted,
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
    /// Exact issuance order in this round; inherited attempts are separate.
    pub attempt_order: Vec<CrawlTargetV1>,
    /// Exact remaining breadth-first queue, not URL alphabetical order.
    pub pending_order: Vec<CrawlTargetV1>,
    /// Cumulative skip counts across all continued rounds.
    pub skipped_links: CrawlSkippedLinksV2,
}

impl CrawlInventoryV2 {
    /// Structural checkpoint validation: before any restoration, every URL
    /// and queue entry must be inside the exact previously authorized scope.
    /// The caller still needs authenticated receipt and archive evidence.
    pub fn validate_checkpoint(
        &self,
        request: &SiteCrawlRequestV1,
    ) -> Result<(), CrawlContinuationErrorV2> {
        let invalid = || CrawlContinuationErrorV2::InvalidPreviousResult;
        CrawlFrontierV1::new(request.clone())?;
        let seed = Url::parse(&request.seed.source_url)
            .map_err(|_| invalid())?
            .to_string();
        let mut discoveries = BTreeMap::new();
        let mut pending = BTreeSet::new();
        let mut attempted = BTreeSet::new();
        for entry in &self.discoveries {
            let url = entry.target.url.as_str();
            let mut fetch = request.seed.clone();
            fetch.source_url = url.to_owned();
            if validate_static_web_fetch_request_v1(&fetch).is_err()
                || Url::parse(url).map_err(|_| invalid())?.as_str() != url
                || discoveries.insert(url, entry).is_some()
                || entry.target.depth > request.max_depth + 1
            {
                return Err(invalid());
            }
            match entry.disposition {
                CrawlDispositionV2::Pending => {
                    pending.insert(url);
                }
                CrawlDispositionV2::Attempted => {
                    attempted.insert(url);
                }
                CrawlDispositionV2::DepthLimited if entry.target.depth <= request.max_depth => {
                    return Err(invalid());
                }
                _ => {}
            }
            if matches!(
                entry.disposition,
                CrawlDispositionV2::Pending
                    | CrawlDispositionV2::Attempted
                    | CrawlDispositionV2::PreviouslyAttempted
            ) && entry.target.depth > request.max_depth
            {
                return Err(invalid());
            }
        }
        let root = discoveries.get(seed.as_str()).ok_or_else(invalid)?;
        if root.target.depth != 0 || root.discovered_from.is_some() {
            return Err(invalid());
        }
        for entry in &self.discoveries {
            if entry.target.url == seed {
                continue;
            }
            let source = entry.discovered_from.as_deref().ok_or_else(invalid)?;
            if source == entry.target.url || !discoveries.contains_key(source) {
                return Err(invalid());
            }
        }
        if !self
            .discoveries
            .windows(2)
            .all(|pair| pair[0].target.url < pair[1].target.url)
            || !self
                .pending_order
                .windows(2)
                .all(|pair| pair[0].depth <= pair[1].depth)
        {
            return Err(invalid());
        }
        for (order, expected) in [
            (&self.pending_order, &pending),
            (&self.attempt_order, &attempted),
        ] {
            let mut actual = BTreeSet::new();
            for target in order {
                let url = target.url.as_str();
                if discoveries.get(url).map(|entry| &entry.target) != Some(target)
                    || !actual.insert(url)
                {
                    return Err(invalid());
                }
            }
            if &actual != expected {
                return Err(invalid());
            }
        }
        Ok(())
    }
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
        if charged > MAX_CRAWL_RESULT_BYTES_V2 {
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

    fn finish(self, pending_order: Vec<CrawlTargetV1>) -> CrawlInventoryV2 {
        CrawlInventoryV2 {
            discoveries: self.discoveries.into_values().collect(),
            attempt_order: self.attempt_order,
            pending_order,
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
    pub resume_from: Option<CrawlContinuationRefV2>,
    pub pages: Vec<ArchivedCrawlPageV1>,
    pub non_pages: Vec<ArchivedCrawlNonPageV2>,
    pub progress: CrawlProgressV1,
    pub stop: CrawlStopV1,
    pub inventory: CrawlInventoryV2,
    pub page_evidence: Vec<CrawlPageEvidenceV2>,
}

impl SiteCrawlInventoryResultV2 {
    pub fn validate_round(
        &self,
        request: &SiteCrawlRequestV2,
    ) -> Result<(), CrawlContinuationErrorV2> {
        self.inventory.validate_checkpoint(&request.crawl)?;
        let progress = self.progress;
        let bounds = &request.crawl;
        let valid_reference = request
            .resume_from
            .as_ref()
            .is_none_or(CrawlContinuationRefV2::is_well_formed);
        if self.tenant_id != bounds.seed.tenant_id
            || self.resume_from != request.resume_from
            || !valid_reference
            || progress.attempted_pages > bounds.max_pages
            || progress.observed_body_bytes > bounds.max_total_bytes
            || progress.elapsed_millis > u64::from(bounds.max_total_seconds) * 1000
            || progress.queued_pages != self.inventory.pending_order.len()
            || usize::from(progress.attempted_pages) != self.inventory.attempt_order.len()
            || usize::from(progress.attempted_pages) != self.pages.len() + self.non_pages.len()
        {
            return Err(CrawlContinuationErrorV2::InvalidPreviousResult);
        }
        let stop = if progress.queued_pages == 0 {
            Some(CrawlStopV1::FrontierExhausted)
        } else if progress.attempted_pages == bounds.max_pages {
            Some(CrawlStopV1::PageLimit)
        } else if progress.observed_body_bytes == bounds.max_total_bytes {
            Some(CrawlStopV1::ByteLimit)
        } else if u64::from(bounds.max_total_seconds) * 1000 - progress.elapsed_millis < 1000 {
            Some(CrawlStopV1::TimeLimit)
        } else {
            None
        };
        if stop != Some(self.stop)
            || (self.resume_from.is_none()
                && self
                    .inventory
                    .discoveries
                    .iter()
                    .any(|entry| entry.disposition == CrawlDispositionV2::PreviouslyAttempted))
        {
            return Err(CrawlContinuationErrorV2::InvalidPreviousResult);
        }
        Ok(())
    }
}

#[derive(Debug, Error, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum SiteCrawlFailureV2 {
    #[error(transparent)]
    Capture(#[from] SiteCrawlFailureV1),
    #[error(transparent)]
    Continuation(#[from] CrawlContinuationErrorV2),
}

impl operation_protocol::OwnerFailureSchema for SiteCrawlFailureV2 {
    const SCHEMA_ID: &'static str = "web.site_crawl_failure";
    const SCHEMA_REVISION: u32 = 2;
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
/// The live Web owner's existing immutable PG receipt limits raw result bytes.
pub const MAX_CRAWL_RESULT_BYTES_V2: usize = 512 * 1024;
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

/// Inventory route. Installation requires the exact durable owner
/// admission, receipt readback and native route; this grants no network access.
pub struct WebSiteCrawlV2;

impl Operation for WebSiteCrawlV2 {
    type Input = SiteCrawlRequestV2;
    type Output = SiteCrawlInventoryResultV2;
    type Failure = SiteCrawlFailureV2;

    fn contract() -> OperationContract {
        let mut contract = WebSiteCrawlV1::contract();
        contract.reference = OperationRef {
            id: "web.site.crawl".into(),
            revision: 2,
        };
        contract.inputs = BTreeMap::from([(
            PortId::from("seed"),
            ArtifactSchema {
                id: "web.crawl_seed".into(),
                revision: 2,
            },
        )]);
        contract.outputs = BTreeMap::from([(
            PortId::from("sources"),
            ArtifactSchema {
                id: "web.crawl_result".into(),
                revision: 2,
            },
        )]);
        contract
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

    /// Restore the deterministic frontier from an independently authenticated
    /// previous round. This pure function cannot authorize network effects.
    /// The native owner must verify the previous receipt and archive first.
    pub fn continue_inventory(
        request: SiteCrawlRequestV1,
        previous_request: &SiteCrawlRequestV1,
        previous: &CrawlInventoryV2,
    ) -> Result<Self, CrawlContinuationErrorV2> {
        if request.seed.tenant_id != previous_request.seed.tenant_id
            || request.seed.source_url != previous_request.seed.source_url
            || request.seed.allowed_hosts != previous_request.seed.allowed_hosts
            || request.max_depth < previous_request.max_depth
        {
            return Err(CrawlContinuationErrorV2::ScopeMismatch);
        }
        let mut frontier = Self::new(request)?;
        previous.validate_checkpoint(previous_request)?;
        let mut inventory = CrawlInventoryBuilder {
            skipped_links: previous.skipped_links.clone(),
            ..Default::default()
        };
        let mut queued = VecDeque::from(previous.pending_order.clone());
        for discovery in &previous.discoveries {
            let mut entry = discovery.clone();
            if entry.disposition == CrawlDispositionV2::Attempted {
                entry.disposition = CrawlDispositionV2::PreviouslyAttempted;
            } else if entry.disposition == CrawlDispositionV2::DepthLimited
                && entry.target.depth <= frontier.request.max_depth
            {
                entry.disposition = CrawlDispositionV2::Pending;
                // All depth-limited entries were found at previous max+1.
                // Append them in canonical URL order after the old BFS queue.
                queued.push_back(entry.target.clone());
            }
            inventory.insert(entry)?;
        }
        if queued.is_empty() {
            return Err(CrawlContinuationErrorV2::NothingToContinue);
        }
        frontier.seen = inventory.discoveries.keys().cloned().collect();
        frontier.queued = queued;
        frontier.inventory = Some(inventory);
        Ok(frontier)
    }

    pub fn finish_inventory(self) -> Option<CrawlInventoryV2> {
        self.stop_reason()?;
        let pending_order = self.queued.into_iter().collect();
        self.inventory
            .map(|inventory| inventory.finish(pending_order))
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
        // Preserve redirect destinations that were never discovered as links.
        // On continuation these URLs must remain seen too.
        if base.as_str() != target.url && !inventory.discoveries.contains_key(base.as_str()) {
            additions.insert(CrawlDiscoveryV2 {
                target: CrawlTargetV1 {
                    url: base.to_string(),
                    depth: target.depth,
                },
                discovered_from: Some(target.url.clone()),
                disposition: CrawlDispositionV2::ReachedByRedirect,
            })?;
        }
        if inventory.charged_bytes + additions.charged_bytes > MAX_CRAWL_RESULT_BYTES_V2 {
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
    fn continuation_preserves_queue_and_redirect_identity_across_rounds() {
        let mut first_request = request();
        first_request.max_pages = 2;
        first_request.max_depth = 2;
        let mut first = CrawlFrontierV1::new_inventory(first_request.clone()).unwrap();
        let (root, _) = first.next_request().unwrap().unwrap();
        first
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
        let (a, _) = first.next_request().unwrap().unwrap();
        first
            .complete(
                &a,
                10,
                100,
                CrawlPageOutcomeV1::Captured {
                    final_url: "https://example.org/redirected".into(),
                    links: vec!["/z".into()],
                },
            )
            .unwrap();
        assert_eq!(first.stop_reason(), Some(CrawlStopV1::PageLimit));
        let inventory = first.finish_inventory().unwrap();
        inventory.validate_checkpoint(&first_request).unwrap();
        assert_eq!(
            inventory
                .pending_order
                .iter()
                .map(|target| target.url.as_str())
                .collect::<Vec<_>>(),
            [
                "https://example.org/b",
                "https://example.org/c",
                "https://example.org/z"
            ]
        );
        let mut second =
            CrawlFrontierV1::continue_inventory(first_request.clone(), &first_request, &inventory)
                .unwrap();
        assert_eq!(second.progress().observed_body_bytes, 0);
        assert_eq!(second.progress().attempted_pages, 0);
        let (b, _) = second.next_request().unwrap().unwrap();
        assert_eq!(b.url, "https://example.org/b");
        second
            .complete(
                &b,
                10,
                100,
                CrawlPageOutcomeV1::Captured {
                    final_url: b.url.clone(),
                    links: vec!["/redirected".into(), "/a".into(), "/z".into()],
                },
            )
            .unwrap();
        let (c, _) = second.next_request().unwrap().unwrap();
        assert_eq!(c.url, "https://example.org/c");
        second
            .complete(
                &c,
                10,
                100,
                CrawlPageOutcomeV1::Captured {
                    final_url: c.url.clone(),
                    links: Vec::new(),
                },
            )
            .unwrap();
        let second_inventory = second.finish_inventory().unwrap();
        second_inventory
            .validate_checkpoint(&first_request)
            .unwrap();
        assert_eq!(second_inventory.attempt_order, vec![b, c]);
        assert_eq!(second_inventory.pending_order.len(), 1);
        assert_eq!(second_inventory.skipped_links.duplicate, 3);
        assert_eq!(
            second_inventory
                .discoveries
                .iter()
                .filter(|entry| entry.disposition == CrawlDispositionV2::PreviouslyAttempted)
                .count(),
            2
        );
        let mut third = CrawlFrontierV1::continue_inventory(
            first_request.clone(),
            &first_request,
            &second_inventory,
        )
        .unwrap();
        let (z, _) = third.next_request().unwrap().unwrap();
        assert_eq!(z.url, "https://example.org/z");
        third
            .complete(
                &z,
                10,
                100,
                CrawlPageOutcomeV1::Captured {
                    final_url: z.url.clone(),
                    links: Vec::new(),
                },
            )
            .unwrap();
        let third_inventory = third.finish_inventory().unwrap();
        assert!(matches!(
            CrawlFrontierV1::continue_inventory(
                first_request.clone(),
                &first_request,
                &third_inventory
            ),
            Err(CrawlContinuationErrorV2::NothingToContinue)
        ));
    }

    #[test]
    fn continuation_promotes_depth_remainder_only_under_new_explicit_bounds() {
        let mut original = request();
        original.max_depth = 0;
        let mut first = CrawlFrontierV1::new_inventory(original.clone()).unwrap();
        let (root, _) = first.next_request().unwrap().unwrap();
        first
            .complete(
                &root,
                10,
                100,
                CrawlPageOutcomeV1::Captured {
                    final_url: root.url.clone(),
                    links: vec!["/b".into(), "/a".into()],
                },
            )
            .unwrap();
        let inventory = first.finish_inventory().unwrap();
        assert!(inventory.pending_order.is_empty());
        assert!(matches!(
            CrawlFrontierV1::continue_inventory(original.clone(), &original, &inventory),
            Err(CrawlContinuationErrorV2::NothingToContinue)
        ));
        let mut deeper = original.clone();
        deeper.max_depth = 1;
        let mut resumed =
            CrawlFrontierV1::continue_inventory(deeper.clone(), &original, &inventory).unwrap();
        let (target, _) = resumed.next_request().unwrap().unwrap();
        assert_eq!(target.url, "https://example.org/a");
        assert_eq!(target.depth, 1);
        deeper.seed.allowed_hosts.insert("foreign.org".into());
        assert!(matches!(
            CrawlFrontierV1::continue_inventory(deeper, &original, &inventory),
            Err(CrawlContinuationErrorV2::ScopeMismatch)
        ));
    }

    #[test]
    fn continuation_rejects_missing_or_foreign_pending_entry() {
        let mut original = request();
        original.max_pages = 1;
        let mut first = CrawlFrontierV1::new_inventory(original.clone()).unwrap();
        let (root, _) = first.next_request().unwrap().unwrap();
        first
            .complete(
                &root,
                10,
                100,
                CrawlPageOutcomeV1::Captured {
                    final_url: root.url.clone(),
                    links: vec!["/a".into()],
                },
            )
            .unwrap();
        let mut inventory = first.finish_inventory().unwrap();
        let target = inventory.pending_order.pop().unwrap();
        assert!(matches!(
            CrawlFrontierV1::continue_inventory(original.clone(), &original, &inventory),
            Err(CrawlContinuationErrorV2::InvalidPreviousResult)
        ));
        inventory.pending_order.push(target);
        inventory.pending_order[0].url = "https://foreign.org/".into();
        assert!(matches!(
            CrawlFrontierV1::continue_inventory(original.clone(), &original, &inventory),
            Err(CrawlContinuationErrorV2::InvalidPreviousResult)
        ));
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
