//! Google Ads keyword-demand contracts. No HTTP, paid admission or worker route.
//! The existing DataForSEO owner must bind these DTOs to its durable paid fence.
use super::*;

pub const KEYWORD_IDEAS_ID: &str = "dataforseo.keyword_ideas.discover";
pub const KEYWORD_METRICS_ID: &str = "dataforseo.keyword_metrics.query";
const MAX_KEYWORD_CHARS: usize = 80;
pub const MAX_IDEA_SEEDS: usize = 20;
pub const MAX_METRIC_KEYWORDS: usize = 1000;
pub const MAX_IDEA_RESULTS: usize = 20_000;

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct DemandMonthV1 {
    #[schemars(range(min = 2000))]
    pub year: u16,
    #[schemars(range(min = 1, max = 12))]
    pub month: u8,
}

impl DemandMonthV1 {
    pub fn valid(self) -> bool {
        self.year >= 2000 && (1..=12).contains(&self.month)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DemandPeriodV1 {
    pub from: DemandMonthV1,
    pub through: DemandMonthV1,
}

/// An execution method is part of the approved typed input, never a
/// worker-side fallback or a second operation. Standard is the default.
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum DemandModeV1 {
    #[default]
    Standard,
    Live,
}

impl DemandModeV1 {
    pub fn is_standard(&self) -> bool {
        *self == Self::Standard
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DemandTargetV1 {
    pub scope: RunScope,
    #[schemars(range(min = 1))]
    pub location_code: i64,
    #[schemars(length(min = 2, max = 8), regex(pattern = "^[a-z]+(-[a-z]+)?$"))]
    pub language_code: String,
    pub search_partners: bool,
    pub period: DemandPeriodV1,
    #[schemars(range(min = 1, max = MAX_REQUEST_COST_USD_MICROS))]
    pub max_cost_usd_micros: u64,
    #[serde(default, skip_serializing_if = "DemandModeV1::is_standard")]
    pub mode: DemandModeV1,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KeywordIdeasRequestV1 {
    #[schemars(extend("const" = SCHEMA_REVISION))]
    pub schema_revision: u16,
    pub target: DemandTargetV1,
    #[schemars(length(min = 1, max = MAX_IDEA_SEEDS), inner(length(min = 1, max = MAX_KEYWORD_CHARS)), extend("uniqueItems" = true))]
    pub seed_keywords: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KeywordMetricsRequestV1 {
    #[schemars(extend("const" = SCHEMA_REVISION))]
    pub schema_revision: u16,
    pub target: DemandTargetV1,
    #[schemars(length(min = 1, max = MAX_METRIC_KEYWORDS), inner(length(min = 1, max = MAX_KEYWORD_CHARS)), extend("uniqueItems" = true))]
    pub keywords: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PaidCompetitionV1 {
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MonthlyDemandV1 {
    pub period: DemandMonthV1,
    pub estimated_searches: Option<u64>,
}

/// None is unavailable data, not a measured zero. Competition is paid-ad
/// competition, never an organic ranking difficulty measurement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KeywordDemandRowV1 {
    pub keyword: String,
    pub corrected_keyword: Option<String>,
    pub estimated_monthly_searches: Option<u64>,
    pub paid_competition: Option<PaidCompetitionV1>,
    pub paid_competition_index: Option<u8>,
    pub cpc_usd_micros: Option<u64>,
    pub monthly_searches: Option<Vec<MonthlyDemandV1>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DemandEvidenceV1 {
    pub schema_revision: u16,
    pub target: DemandTargetV1,
    pub provider_task_id: uuid::Uuid,
    pub input_hash: String,
    pub provider_response_hash: String,
    pub provider_reported_cost_usd_micros: u64,
    pub provider_result_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KeywordIdeasEvidenceV1 {
    pub evidence: DemandEvidenceV1,
    pub seed_keywords: Vec<String>,
    pub suggestions: Vec<KeywordDemandRowV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KeywordMetricsEvidenceV1 {
    pub evidence: DemandEvidenceV1,
    pub keywords: Vec<String>,
    pub observations: Vec<KeywordDemandRowV1>,
    /// Exact requested terms not represented in the returned rows.
    pub unreturned_keywords: Vec<String>,
}

/// Locator of the original immutable paid receipt, not a read authorization.
/// The authenticated owner must reconstruct normalized evidence from the
/// saved provider bytes and verify both hashes before exposing any rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DemandArchiveRefV1 {
    pub admission_id: uuid::Uuid,
    pub dispatch_execution_key: String,
    pub raw_bytes: u64,
    pub normalized_bytes: u64,
    pub normalized_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KeywordIdeasResultV1 {
    pub evidence: DemandEvidenceV1,
    pub archive: DemandArchiveRefV1,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KeywordMetricsResultV1 {
    pub evidence: DemandEvidenceV1,
    pub archive: DemandArchiveRefV1,
}

/// Bounded pagination of a checked immutable result; offset is a row index
/// in provider order, not a cursor into a mutable current search.
pub const MAX_DEMAND_READ_PAGE_ROWS: u32 = 250;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DemandPageRequestV1 {
    pub offset: u32,
    pub limit: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DemandRowsPageV1 {
    pub archive: DemandArchiveRefV1,
    pub evidence: DemandEvidenceV1,
    pub offset: u32,
    pub next_offset: Option<u32>,
    pub rows: Vec<KeywordDemandRowV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DemandResultPageV1 {
    Ideas {
        page: DemandRowsPageV1,
        seed_keywords: Vec<String>,
    },
    Metrics {
        page: DemandRowsPageV1,
        keywords: Vec<String>,
        unreturned_keywords: Vec<String>,
    },
}

/// A user may locate one already completed independent Demand run. No
/// command, admission ID, credential or tenant assertion belongs here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DemandRunPageRequestV1 {
    pub canonical_run_id: uuid::Uuid,
    pub demand_page: DemandPageRequestV1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DemandRunPageStatusV1 {
    VerifiedDemandPage,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DemandRunPageV1 {
    pub status: DemandRunPageStatusV1,
    pub canonical_run_id: uuid::Uuid,
    pub parent_workflow_run_id: uuid::Uuid,
    pub page: DemandResultPageV1,
}

impl DemandRunPageRequestV1 {
    pub fn valid(&self) -> bool {
        !self.canonical_run_id.is_nil()
            && (1..=MAX_DEMAND_READ_PAGE_ROWS).contains(&self.demand_page.limit)
    }
}

impl DemandRunPageV1 {
    /// Verify transport identity and pagination shape after the trusted
    /// operator's exact History/SQL proof. Not a substitute for that proof.
    pub fn matches_request(&self, request: &DemandRunPageRequestV1) -> bool {
        let rows = match &self.page {
            DemandResultPageV1::Ideas { page, .. } | DemandResultPageV1::Metrics { page, .. } => {
                page
            }
        };
        let total = rows.evidence.provider_result_count;
        let offset = request.demand_page.offset;
        let end = offset.saturating_add(request.demand_page.limit).min(total);
        request.valid()
            && self.canonical_run_id == request.canonical_run_id
            && !self.parent_workflow_run_id.is_nil()
            && rows.evidence.target.scope.run_id == self.canonical_run_id.to_string()
            && rows.evidence.schema_revision == SCHEMA_REVISION
            && !rows.evidence.provider_task_id.is_nil()
            && !rows.archive.admission_id.is_nil()
            && rows.archive.raw_bytes > 0
            && rows.archive.normalized_bytes > 0
            && rows.offset == offset
            && offset <= total
            && rows.rows.len() == end.saturating_sub(offset) as usize
            && rows.next_offset == (end < total).then_some(end)
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Error, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum DemandFailureV1 {
    #[error("dataforseo.demand.invalid_revision")]
    Revision,
    #[error("dataforseo.demand.invalid_scope")]
    Scope,
    #[error("dataforseo.demand.invalid_keyword")]
    Keyword,
    #[error("dataforseo.demand.invalid_target")]
    Target,
    #[error("dataforseo.demand.invalid_period")]
    Period,
    #[error("dataforseo.demand.invalid_budget")]
    Budget,
    #[error("dataforseo.demand.invalid_evidence")]
    Evidence,
    #[error("dataforseo.demand.invalid_owner_invocation")]
    InvalidOwnerInvocation,
    #[error("dataforseo.demand.invalid_owner_validation")]
    InvalidOwnerValidation,
    #[error("dataforseo.demand.encoding")]
    Encoding,
    #[error("dataforseo.demand.invalid_page")]
    Page,
    #[error(transparent)]
    Paid(#[from] DataForSeoPaidFailureV1),
}

fn valid_keyword(keyword: &str) -> bool {
    !keyword.is_empty()
        && keyword.chars().count() <= MAX_KEYWORD_CHARS
        && keyword.trim() == keyword
        && !keyword.chars().any(char::is_control)
}

fn validate_request(
    revision: u16,
    target: &DemandTargetV1,
    terms: &[String],
    max_terms: usize,
    expected_scope: &RunScope,
) -> Result<(), DemandFailureV1> {
    if revision != SCHEMA_REVISION {
        return Err(DemandFailureV1::Revision);
    }
    if !valid_request_scope(&target.scope, expected_scope) {
        return Err(DemandFailureV1::Scope);
    }
    let mut seen = BTreeSet::new();
    if terms.is_empty()
        || terms.len() > max_terms
        || terms
            .iter()
            .any(|term| !valid_keyword(term) || !seen.insert(term.to_lowercase()))
    {
        return Err(DemandFailureV1::Keyword);
    }
    if target.location_code <= 0 || !valid_language_code(&target.language_code) {
        return Err(DemandFailureV1::Target);
    }
    let period = &target.period;
    if !period.from.valid() || !period.through.valid() || period.from > period.through {
        return Err(DemandFailureV1::Period);
    }
    if !(1..=MAX_REQUEST_COST_USD_MICROS).contains(&target.max_cost_usd_micros) {
        return Err(DemandFailureV1::Budget);
    }
    Ok(())
}

impl KeywordIdeasRequestV1 {
    pub fn validate(&self, scope: &RunScope) -> Result<(), DemandFailureV1> {
        validate_request(
            self.schema_revision,
            &self.target,
            &self.seed_keywords,
            MAX_IDEA_SEEDS,
            scope,
        )
    }
}

impl KeywordMetricsRequestV1 {
    pub fn validate(&self, scope: &RunScope) -> Result<(), DemandFailureV1> {
        validate_request(
            self.schema_revision,
            &self.target,
            &self.keywords,
            MAX_METRIC_KEYWORDS,
            scope,
        )?;
        if self
            .keywords
            .iter()
            .any(|term| term.split_whitespace().count() > 10)
        {
            return Err(DemandFailureV1::Keyword);
        }
        Ok(())
    }
}

fn valid_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn validate_evidence<T: Serialize>(
    evidence: &DemandEvidenceV1,
    target: &DemandTargetV1,
    input: &T,
    rows: &[KeywordDemandRowV1],
    max_rows: usize,
) -> Result<(), DemandFailureV1> {
    let bytes = serde_json::to_vec(input).map_err(|_| DemandFailureV1::Evidence)?;
    if evidence.schema_revision != SCHEMA_REVISION
        || &evidence.target != target
        || evidence.provider_task_id.is_nil()
        || evidence.input_hash != blake3::hash(&bytes).to_hex().to_string()
        || !valid_hash(&evidence.provider_response_hash)
        || evidence.provider_reported_cost_usd_micros > target.max_cost_usd_micros
        || rows.len() > max_rows
        || usize::try_from(evidence.provider_result_count).ok() != Some(rows.len())
    {
        return Err(DemandFailureV1::Evidence);
    }
    let mut keywords = BTreeSet::new();
    for row in rows {
        if !valid_keyword(&row.keyword)
            || !keywords.insert(row.keyword.to_lowercase())
            || row.paid_competition_index.is_some_and(|index| index > 100)
            || row
                .corrected_keyword
                .as_deref()
                .is_some_and(|term| !valid_keyword(term))
        {
            return Err(DemandFailureV1::Evidence);
        }
        let mut months = BTreeSet::new();
        if let Some(history) = &row.monthly_searches {
            for month in history {
                if !month.period.valid()
                    || month.period < target.period.from
                    || month.period > target.period.through
                    || !months.insert(month.period)
                {
                    return Err(DemandFailureV1::Evidence);
                }
            }
        }
    }
    Ok(())
}

impl KeywordIdeasEvidenceV1 {
    /// Shape and lineage only; the paid owner must authenticate raw evidence.
    pub fn validate(&self, input: &KeywordIdeasRequestV1) -> Result<(), DemandFailureV1> {
        input.validate(&input.target.scope)?;
        if self.seed_keywords != input.seed_keywords {
            return Err(DemandFailureV1::Evidence);
        }
        validate_evidence(
            &self.evidence,
            &input.target,
            input,
            &self.suggestions,
            MAX_IDEA_RESULTS,
        )
    }
}

impl KeywordMetricsEvidenceV1 {
    pub fn validate(&self, input: &KeywordMetricsRequestV1) -> Result<(), DemandFailureV1> {
        input.validate(&input.target.scope)?;
        if self.keywords != input.keywords {
            return Err(DemandFailureV1::Evidence);
        }
        validate_evidence(
            &self.evidence,
            &input.target,
            input,
            &self.observations,
            MAX_METRIC_KEYWORDS,
        )?;
        let observed: BTreeSet<_> = self
            .observations
            .iter()
            .map(|row| row.keyword.to_lowercase())
            .collect();
        let requested: BTreeSet<_> = input
            .keywords
            .iter()
            .map(|term| term.to_lowercase())
            .collect();
        if !observed.is_subset(&requested) {
            return Err(DemandFailureV1::Evidence);
        }
        let missing: Vec<_> = input
            .keywords
            .iter()
            .filter(|term| !observed.contains(&term.to_lowercase()))
            .cloned()
            .collect();
        if self.unreturned_keywords != missing {
            return Err(DemandFailureV1::Evidence);
        }
        Ok(())
    }
}

fn contract(id: &str, input: &str, output: &str, effect: &str) -> OperationContract {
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

pub struct DiscoverKeywordIdeasV1;

impl Operation for DiscoverKeywordIdeasV1 {
    type Input = KeywordIdeasRequestV1;
    type Output = KeywordIdeasResultV1;
    type Failure = DemandFailureV1;

    fn contract() -> OperationContract {
        contract(
            KEYWORD_IDEAS_ID,
            "dataforseo.keyword_ideas.request",
            "dataforseo.keyword_ideas.evidence",
            "dataforseo.keyword_ideas.paid_task_post",
        )
    }
}

pub struct QueryKeywordMetricsV1;

impl Operation for QueryKeywordMetricsV1 {
    type Input = KeywordMetricsRequestV1;
    type Output = KeywordMetricsResultV1;
    type Failure = DemandFailureV1;

    fn contract() -> OperationContract {
        contract(
            KEYWORD_METRICS_ID,
            "dataforseo.keyword_metrics.request",
            "dataforseo.keyword_metrics.evidence",
            "dataforseo.keyword_metrics.paid_task_post",
        )
    }
}

pub fn keyword_ideas_schema_v3(
) -> Result<operation_protocol::PinnedOwnerOperationSchemaV3, operation_protocol::OwnerSchemaErrorV3>
{
    owner_schema_v3::<DiscoverKeywordIdeasV1>("dataforseo.keyword_ideas.failure")
}

pub fn keyword_metrics_schema_v3(
) -> Result<operation_protocol::PinnedOwnerOperationSchemaV3, operation_protocol::OwnerSchemaErrorV3>
{
    owner_schema_v3::<QueryKeywordMetricsV1>("dataforseo.keyword_metrics.failure")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target() -> DemandTargetV1 {
        DemandTargetV1 {
            scope: RunScope {
                tenant_id: "tenant-a".into(),
                run_id: "123e4567-e89b-42d3-a456-426614174000".into(),
            },
            location_code: 2840,
            language_code: "en".into(),
            search_partners: false,
            period: DemandPeriodV1 {
                from: DemandMonthV1 {
                    year: 2025,
                    month: 1,
                },
                through: DemandMonthV1 {
                    year: 2025,
                    month: 12,
                },
            },
            max_cost_usd_micros: 100_000,
            mode: DemandModeV1::Standard,
        }
    }

    #[test]
    fn exact_contracts_are_distinct_paid_actions_with_native_schemas() {
        let ideas = DiscoverKeywordIdeasV1::contract();
        let metrics = QueryKeywordMetricsV1::contract();
        assert_ne!(ideas.reference, metrics.reference);
        assert_ne!(ideas.effects, metrics.effects);
        assert_eq!(ideas.owner, metrics.owner);
        assert_eq!(ideas.idempotency, IdempotencyPolicy::AtMostOnce);
        assert_eq!(metrics.idempotency, IdempotencyPolicy::AtMostOnce);
        keyword_ideas_schema_v3().unwrap();
        keyword_metrics_schema_v3().unwrap();
    }

    #[test]
    fn published_limits_distinguish_seeds_from_metric_keywords() {
        for (schema, field, limit) in [
            (
                schemars::schema_for!(KeywordIdeasRequestV1),
                "seed_keywords",
                MAX_IDEA_SEEDS,
            ),
            (
                schemars::schema_for!(KeywordMetricsRequestV1),
                "keywords",
                MAX_METRIC_KEYWORDS,
            ),
        ] {
            let properties = &schema.as_value()["properties"];
            assert_eq!(properties["schema_revision"]["const"], SCHEMA_REVISION);
            let terms = &properties[field];
            assert_eq!(terms["minItems"], 1);
            assert_eq!(terms["maxItems"], limit);
            assert_eq!(terms["uniqueItems"], true);
            assert_eq!(terms["items"]["maxLength"], MAX_KEYWORD_CHARS);
        }
    }

    #[test]
    fn validates_provider_limits_scope_and_duplicate_terms() {
        let mut input = KeywordIdeasRequestV1 {
            schema_revision: 1,
            target: target(),
            seed_keywords: vec!["Kitchen".into()],
        };
        let scope = input.target.scope.clone();
        assert!(input.validate(&scope).is_ok());
        input.seed_keywords.push("kitchen".into());
        assert_eq!(input.validate(&scope), Err(DemandFailureV1::Keyword));
        input.seed_keywords = (0..21).map(|i| format!("term {i}")).collect();
        assert_eq!(input.validate(&scope), Err(DemandFailureV1::Keyword));
        input.seed_keywords.truncate(20);
        assert!(input.validate(&scope).is_ok());
        let mut foreign = scope.clone();
        foreign.tenant_id = "other".into();
        assert_eq!(input.validate(&foreign), Err(DemandFailureV1::Scope));
        input.target.period.through.month = 13;
        assert_eq!(input.validate(&scope), Err(DemandFailureV1::Period));
    }

    #[test]
    fn missing_metrics_are_distinct_from_zero_and_foreign_rows_fail() {
        let input = KeywordMetricsRequestV1 {
            schema_revision: 1,
            target: target(),
            keywords: vec!["zero".into(), "missing".into()],
        };
        let mut output = KeywordMetricsEvidenceV1 {
            evidence: DemandEvidenceV1 {
                schema_revision: 1,
                target: input.target.clone(),
                provider_task_id: uuid::Uuid::parse_str(&input.target.scope.run_id).unwrap(),
                input_hash: blake3::hash(&serde_json::to_vec(&input).unwrap())
                    .to_hex()
                    .to_string(),
                provider_response_hash: "a".repeat(64),
                provider_reported_cost_usd_micros: 10,
                provider_result_count: 1,
            },
            keywords: input.keywords.clone(),
            observations: vec![KeywordDemandRowV1 {
                keyword: "zero".into(),
                corrected_keyword: None,
                estimated_monthly_searches: Some(0),
                paid_competition: None,
                paid_competition_index: None,
                cpc_usd_micros: None,
                monthly_searches: None,
            }],
            unreturned_keywords: vec!["missing".into()],
        };
        assert!(output.validate(&input).is_ok());
        output.unreturned_keywords.clear();
        assert_eq!(output.validate(&input), Err(DemandFailureV1::Evidence));
        output.unreturned_keywords.push("missing".into());
        output.observations[0].keyword = "foreign".into();
        assert_eq!(output.validate(&input), Err(DemandFailureV1::Evidence));
    }
}
