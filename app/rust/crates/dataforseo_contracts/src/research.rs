//! Typed competitor and backlink observations, independent of transport.
//! These are provider estimates, not verified claims or permission to spend.

use crate::{
    valid_language_code, valid_request_scope, Operation, OperationContract, RunScope,
    MAX_REQUEST_COST_USD_MICROS, SCHEMA_REVISION,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use thiserror::Error;

const MAX_COMPETITOR_ROWS: u32 = 1000;
const MAX_RANK_GROUP: u32 = 100;

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Error, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ResearchFailureV1 {
    #[error("dataforseo.research.invalid_revision")]
    Revision,
    #[error("dataforseo.research.invalid_scope")]
    Scope,
    #[error("dataforseo.research.invalid_target")]
    Target,
    #[error("dataforseo.research.invalid_selection")]
    Selection,
    #[error("dataforseo.research.invalid_budget")]
    Budget,
    #[error("dataforseo.research.invalid_evidence")]
    Evidence,
    #[error("dataforseo.research.encoding")]
    Encoding,
    #[error("dataforseo.research.invalid_page")]
    Page,
    #[error("dataforseo.research.invalid_owner_invocation")]
    InvalidOwnerInvocation,
    #[error("dataforseo.research.invalid_owner_validation")]
    InvalidOwnerValidation,
    #[error(transparent)]
    Paid(#[from] crate::DataForSeoPaidFailureV1),
}

pub(crate) fn valid_domain(domain: &str) -> bool {
    domain.len() <= 253
        && domain.contains('.')
        && !domain.ends_with('.')
        && matches!(url::Host::parse(domain), Ok(url::Host::Domain(ref host)) if host == domain)
        && domain.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        })
}

fn validate_common(
    revision: u16,
    scope: &RunScope,
    expected: &RunScope,
    cap: u64,
) -> Result<(), ResearchFailureV1> {
    if revision != SCHEMA_REVISION {
        return Err(ResearchFailureV1::Revision);
    }
    if !valid_request_scope(scope, expected)
        || uuid::Uuid::parse_str(&scope.run_id).is_ok_and(|run| run.is_nil())
    {
        return Err(ResearchFailureV1::Scope);
    }
    if !(1..=MAX_REQUEST_COST_USD_MICROS).contains(&cap) {
        return Err(ResearchFailureV1::Budget);
    }
    Ok(())
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum CompetitorItemTypeV1 {
    Organic,
    Paid,
    FeaturedSnippet,
    LocalPack,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompetitorDomainsRequestV1 {
    #[schemars(extend("const" = SCHEMA_REVISION))]
    pub schema_revision: u16,
    pub scope: RunScope,
    pub domain: String,
    #[schemars(range(min = 1))]
    pub location_code: i64,
    #[schemars(length(min = 2, max = 8), regex(pattern = "^[a-z]+(-[a-z]+)?$"))]
    pub language_code: String,
    /// Order is significant to the provider.
    #[schemars(length(min = 1), extend("uniqueItems" = true))]
    pub item_types: Vec<CompetitorItemTypeV1>,
    #[schemars(range(min = 1, max = MAX_COMPETITOR_ROWS))]
    pub limit: u32,
    pub offset: u32,
    #[schemars(range(min = 1, max = MAX_RANK_GROUP))]
    pub max_rank_group: u32,
    pub exclude_top_domains: bool,
    #[schemars(range(min = 1, max = MAX_REQUEST_COST_USD_MICROS))]
    pub max_cost_usd_micros: u64,
}

impl CompetitorDomainsRequestV1 {
    pub fn validate(&self, expected: &RunScope) -> Result<(), ResearchFailureV1> {
        validate_common(
            self.schema_revision,
            &self.scope,
            expected,
            self.max_cost_usd_micros,
        )?;
        if !valid_domain(&self.domain) || self.domain.starts_with("www.") {
            return Err(ResearchFailureV1::Target);
        }
        let unique: BTreeSet<_> = self.item_types.iter().copied().collect();
        if self.location_code <= 0
            || !valid_language_code(&self.language_code)
            || self.item_types.is_empty()
            || unique.len() != self.item_types.len()
            || !(1..=MAX_COMPETITOR_ROWS).contains(&self.limit)
            || !(1..=MAX_RANK_GROUP).contains(&self.max_rank_group)
            || self.offset.checked_add(self.limit).is_none()
        {
            return Err(ResearchFailureV1::Selection);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum BacklinkTargetV1 {
    Domain(String),
    Page(String),
}

impl BacklinkTargetV1 {
    pub fn provider_value(&self) -> &str {
        match self {
            Self::Domain(value) | Self::Page(value) => value,
        }
    }

    fn valid(&self) -> bool {
        match self {
            Self::Domain(domain) => valid_domain(domain) && !domain.starts_with("www."),
            Self::Page(page) => {
                page.len() <= 2048
                    && url::Url::parse(page).is_ok_and(|url| {
                        matches!(url.scheme(), "http" | "https")
                            && url.username().is_empty()
                            && url.password().is_none()
                            && url.fragment().is_none()
                            && url.port().is_none()
                            && url.host_str().is_some_and(valid_domain)
                            && url.as_str() == page
                    })
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BacklinkStatusV1 {
    All,
    Live,
    Lost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BacklinkRankScaleV1 {
    OneHundred,
    OneThousand,
}

impl BacklinkRankScaleV1 {
    pub fn maximum(self) -> u16 {
        match self {
            Self::OneHundred => 100,
            Self::OneThousand => 1000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BacklinksSummaryRequestV1 {
    #[schemars(extend("const" = SCHEMA_REVISION))]
    pub schema_revision: u16,
    pub scope: RunScope,
    pub target: BacklinkTargetV1,
    pub include_subdomains: bool,
    pub include_indirect_links: bool,
    pub exclude_internal_backlinks: bool,
    pub status: BacklinkStatusV1,
    pub rank_scale: BacklinkRankScaleV1,
    #[schemars(range(min = 1, max = MAX_REQUEST_COST_USD_MICROS))]
    pub max_cost_usd_micros: u64,
}

impl BacklinksSummaryRequestV1 {
    pub fn validate(&self, expected: &RunScope) -> Result<(), ResearchFailureV1> {
        validate_common(
            self.schema_revision,
            &self.scope,
            expected,
            self.max_cost_usd_micros,
        )?;
        if !self.target.valid()
            || (matches!(&self.target, BacklinkTargetV1::Page(_)) && self.include_subdomains)
        {
            return Err(ResearchFailureV1::Target);
        }
        Ok(())
    }
}

/// A bounded decoded provider observation, not an authenticated paid receipt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResearchEvidenceV1 {
    pub provider_task_id: uuid::Uuid,
    pub input_hash: String,
    pub provider_response_hash: String,
    pub provider_reported_cost_usd_micros: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SearchExposureV1 {
    pub keyword_count: Option<u64>,
    pub estimated_traffic_volume: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompetitorDomainV1 {
    pub domain: String,
    pub intersecting_keywords: u64,
    pub average_intersection_position: Option<f64>,
    pub full_domain_metrics: Option<CompetitorMetricsV1>,
    pub intersection_metrics: Option<CompetitorMetricsV1>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompetitorMetricsV1 {
    pub organic: Option<SearchExposureV1>,
    pub paid: Option<SearchExposureV1>,
    pub featured_snippet: Option<SearchExposureV1>,
    pub local_pack: Option<SearchExposureV1>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompetitorDomainsEvidenceV1 {
    pub request: CompetitorDomainsRequestV1,
    pub evidence: ResearchEvidenceV1,
    pub total_count: u64,
    /// Provider order, including the target itself if returned.
    pub domains: Vec<CompetitorDomainV1>,
}

/// Compact paid result. The complete checked rows are reconstructed from
/// the original immutable provider bytes, never copied into History.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompetitorDomainsResultV1 {
    pub request: CompetitorDomainsRequestV1,
    pub evidence: ResearchEvidenceV1,
    pub total_count: u64,
    pub returned_count: u32,
    pub archive: crate::demand::DemandArchiveRefV1,
}

pub const MAX_COMPETITOR_READ_PAGE_ROWS: u32 = 100;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompetitorDomainsPageV1 {
    pub result: CompetitorDomainsResultV1,
    pub offset: u32,
    pub next_offset: Option<u32>,
    pub domains: Vec<CompetitorDomainV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BacklinksSummaryEvidenceV1 {
    pub request: BacklinksSummaryRequestV1,
    pub evidence: ResearchEvidenceV1,
    /// None is absent data. Rank and spam are provider-specific scores.
    pub rank: Option<u16>,
    pub backlinks: Option<u64>,
    pub referring_domains: Option<u64>,
    pub referring_main_domains: Option<u64>,
    pub referring_pages: Option<u64>,
    pub broken_backlinks: Option<u64>,
    pub broken_pages: Option<u64>,
    pub backlinks_spam_score: Option<u8>,
}

pub struct DiscoverCompetitorDomainsV1;
pub struct ReadBacklinksSummaryV1;

fn research_contract(
    id: &str,
    input: &str,
    output: &str,
    effect: &str,
) -> crate::OperationContract {
    use crate::*;
    OperationContract {
        reference: OperationRef {
            id: OperationId::from(id),
            revision: 1,
        },
        owner: OperationOwnerId::from(OWNER_ID),
        inputs: BTreeMap::from([(
            PortId::from("input"),
            ArtifactSchema {
                id: ArtifactTypeId::from(input),
                revision: 1,
            },
        )]),
        outputs: BTreeMap::from([(
            PortId::from("output"),
            ArtifactSchema {
                id: ArtifactTypeId::from(output),
                revision: 1,
            },
        )]),
        invalidates: BTreeSet::new(),
        effects: BTreeSet::from([EffectId::from(effect)]),
        idempotency: IdempotencyPolicy::AtMostOnce,
    }
}

impl Operation for DiscoverCompetitorDomainsV1 {
    type Input = CompetitorDomainsRequestV1;
    type Output = CompetitorDomainsResultV1;
    type Failure = ResearchFailureV1;

    fn contract() -> OperationContract {
        research_contract(
            "dataforseo.competitor_domains.discover",
            "dataforseo.competitor_domains.request",
            "dataforseo.competitor_domains.evidence",
            "dataforseo.competitor_domains.paid_task_post",
        )
    }
}

impl Operation for ReadBacklinksSummaryV1 {
    type Input = BacklinksSummaryRequestV1;
    type Output = BacklinksSummaryEvidenceV1;
    type Failure = ResearchFailureV1;

    fn contract() -> OperationContract {
        research_contract(
            "dataforseo.backlinks_summary.read",
            "dataforseo.backlinks_summary.request",
            "dataforseo.backlinks_summary.evidence",
            "dataforseo.backlinks_summary.paid_task_post",
        )
    }
}

pub fn competitor_domains_schema_v3(
) -> Result<operation_protocol::PinnedOwnerOperationSchemaV3, operation_protocol::OwnerSchemaErrorV3>
{
    crate::owner_schema_v3::<DiscoverCompetitorDomainsV1>("dataforseo.competitor_domains.failure")
}

pub fn backlinks_summary_schema_v3(
) -> Result<operation_protocol::PinnedOwnerOperationSchemaV3, operation_protocol::OwnerSchemaErrorV3>
{
    crate::owner_schema_v3::<ReadBacklinksSummaryV1>("dataforseo.backlinks_summary.failure")
}
