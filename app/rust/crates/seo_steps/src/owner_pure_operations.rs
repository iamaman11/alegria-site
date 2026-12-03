//! Independent, versioned source-owner contracts for pure SEO decisions.
//!
//! These owner DTOs intentionally do not replace permissive historical
//! Temporal V1 protobuf payloads. They are strict, directly schema-generatable
//! boundaries for a separately deployed owner Child/ValidateOnly adapter.
//! Registration here never creates a route, grants source authority, or starts
//! a provider effect. A new owner release does not require editing the DAG.

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::error::Error;
use std::fmt;

use contracts::generated::alegria::temporal::v1::{
    ContentGapState, GraphPlanningContextState, GraphPlanningCoverageSignalState,
    GraphPlanningTopicSignalState, GraphPlanningTripleSignalState, KeywordClusterState,
    OpportunityBuildInputPayload, PageNodeState, SeoScopePayload, SerpNormalizeInputPayload,
    SerpPatternState,
};
use operation_protocol::{
    ArtifactSchema, ContractCatalog, IdempotencyPolicy, Operation, OperationContract, OperationId,
    OperationOwnerId, OperationRef, PlanError, PortId,
};
use runtime_models::RuleRoleType;
use schemars::JsonSchema;
use seo_domain::extraction::entity_spans::EntityMention;
use serde::{Deserialize, Serialize};

use crate::{opportunity_build_step, procedural_extraction_step, serp_normalize_step};

/// A real pure evaluator; its Failure is a type owned by this source crate.
/// The Temporal adapter must serialize a typed failure, never treat errors as
/// an empty successful result or retry a provider operation behind this trait.
pub trait OwnerPureOperation: Operation {
    fn evaluate(input: &Self::Input) -> Result<Self::Output, Self::Failure>;
}

fn pure_contract(id: &str, input: &str, output: &str) -> OperationContract {
    OperationContract {
        reference: OperationRef {
            id: OperationId::from(id),
            revision: 1,
        },
        owner: OperationOwnerId::from("seo_steps"),
        inputs: BTreeMap::from([(
            PortId::from("input"),
            ArtifactSchema {
                id: input.into(),
                revision: 1,
            },
        )]),
        outputs: BTreeMap::from([(
            PortId::from("output"),
            ArtifactSchema {
                id: output.into(),
                revision: 1,
            },
        )]),
        invalidates: BTreeSet::new(),
        effects: BTreeSet::new(),
        idempotency: IdempotencyPolicy::Pure,
    }
}

/// The source owner's explicit, versioned contract list; it is not a
/// separately installed trusted route catalog or worker readiness proof.
pub fn owner_pure_contracts() -> Result<ContractCatalog, PlanError> {
    let mut catalog = ContractCatalog::default();
    catalog.register::<ExtractProceduralRules>()?;
    catalog.register::<NormalizeSerpQueries>()?;
    catalog.register::<BuildSeoOpportunities>()?;
    catalog.register::<PrepareOpportunityInput>()?;
    catalog.register::<BuildInformationArchitecture>()?;
    catalog.register::<RecommendInternalLinks>()?;
    catalog.register::<RedactEditorialPii>()?;
    catalog.register::<AssessEditorialContentContract>()?;
    catalog.register::<AssessEditorialDraftQuality>()?;
    catalog.register::<AssessEditorialPageAdmissibility>()?;
    catalog.register::<AssembleEditorialDraft>()?;
    catalog.register::<NormalizeEditorialDraft>()?;
    Ok(catalog)
}

// EX-04: only the semantic rule decision. The section read, durable journal,
// and any authorized Truth write are separate effect owners.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProceduralRulesInputV1 {
    pub section_id: String,
    pub raw_text: String,
    pub mentions: Vec<StrictEntityMentionV1>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StrictEntityMentionV1 {
    pub raw_text: String,
    pub entity_type: String,
    pub has_numeric: bool,
    pub is_central: bool,
    pub confidence: f32,
}

impl From<&StrictEntityMentionV1> for EntityMention {
    fn from(mention: &StrictEntityMentionV1) -> Self {
        Self {
            raw_text: mention.raw_text.clone(),
            entity_type: mention.entity_type.clone(),
            has_numeric: mention.has_numeric,
            is_central: mention.is_central,
            confidence: mention.confidence,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProceduralRuleV1 {
    pub rule_key: String,
    pub role_type: ProceduralRoleV1,
    pub numeric_tokens: Vec<String>,
    pub confidence: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProceduralRoleV1 {
    MustProvide,
    MustPay,
    MustSatisfy,
    Allows,
    Forbids,
    Timeline,
    DocumentRequired,
    EligibilityRule,
    FeeItem,
    TimelineItem,
    WhereToApply,
    AppointmentRule,
    FormRequired,
    Step,
}

impl From<RuleRoleType> for ProceduralRoleV1 {
    fn from(role: RuleRoleType) -> Self {
        match role {
            RuleRoleType::MustProvide => Self::MustProvide,
            RuleRoleType::MustPay => Self::MustPay,
            RuleRoleType::MustSatisfy => Self::MustSatisfy,
            RuleRoleType::Allows => Self::Allows,
            RuleRoleType::Forbids => Self::Forbids,
            RuleRoleType::Timeline => Self::Timeline,
            RuleRoleType::DocumentRequired => Self::DocumentRequired,
            RuleRoleType::EligibilityRule => Self::EligibilityRule,
            RuleRoleType::FeeItem => Self::FeeItem,
            RuleRoleType::TimelineItem => Self::TimelineItem,
            RuleRoleType::WhereToApply => Self::WhereToApply,
            RuleRoleType::AppointmentRule => Self::AppointmentRule,
            RuleRoleType::FormRequired => Self::FormRequired,
            RuleRoleType::Step => Self::Step,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProceduralRulesOutputV1 {
    pub rules: Vec<ProceduralRuleV1>,
}

pub struct ExtractProceduralRules;

impl Operation for ExtractProceduralRules {
    type Input = ProceduralRulesInputV1;
    type Output = ProceduralRulesOutputV1;
    type Failure = Infallible;

    fn contract() -> OperationContract {
        pure_contract(
            "seo_steps.extract_procedural_rules",
            "seo_steps.procedural_rules_input",
            "seo_steps.procedural_rules_output",
        )
    }
}

impl OwnerPureOperation for ExtractProceduralRules {
    fn evaluate(input: &Self::Input) -> Result<Self::Output, Self::Failure> {
        let result = procedural_extraction_step::execute(
            &procedural_extraction_step::ProceduralExtractionInput {
                section_id: input.section_id.clone(),
                raw_text: input.raw_text.clone(),
                mentions: input.mentions.iter().map(EntityMention::from).collect(),
            },
        );
        Ok(ProceduralRulesOutputV1 {
            rules: result
                .rules
                .into_iter()
                .map(|rule| ProceduralRuleV1 {
                    rule_key: rule.rule_key,
                    role_type: rule.role_type.into(),
                    numeric_tokens: rule.numeric_tokens,
                    confidence: rule.confidence,
                })
                .collect(),
        })
    }
}

// PL-02: SERP query normalization is an independent pure algorithm. It does
// not read the Google API or infer that a SERP result was fetched or verified.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlanningScopeV1 {
    pub market: String,
    pub locale: String,
    pub country_code: String,
    pub visa_type: String,
    pub applicant_profile: String,
    #[serde(default)]
    pub raw_scope_tuple: Option<String>,
    #[serde(default)]
    pub scope_signature: Option<String>,
}

impl From<&PlanningScopeV1> for SeoScopePayload {
    fn from(scope: &PlanningScopeV1) -> Self {
        Self {
            market: scope.market.clone(),
            locale: scope.locale.clone(),
            country_code: scope.country_code.clone(),
            visa_type: scope.visa_type.clone(),
            applicant_profile: scope.applicant_profile.clone(),
            raw_scope_tuple: scope.raw_scope_tuple.clone().unwrap_or_default(),
            scope_signature: scope.scope_signature.clone().unwrap_or_default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SerpQueryNormalizeInputV1 {
    pub run_id: String,
    #[serde(default)]
    pub query_batch_key: Option<String>,
    #[serde(default)]
    pub scope: Option<PlanningScopeV1>,
    pub queries: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NormalizedSerpPatternV1 {
    pub serp_pattern_key: String,
    pub query_batch_key: String,
    pub scope_signature: String,
    pub query: String,
    pub pattern_type: String,
    pub dominant_intent: String,
    pub reliability_score: f64,
    pub evidence_ref: String,
    pub status: String,
}

impl From<SerpPatternState> for NormalizedSerpPatternV1 {
    fn from(pattern: SerpPatternState) -> Self {
        Self {
            serp_pattern_key: pattern.serp_pattern_key,
            query_batch_key: pattern.query_batch_key,
            scope_signature: pattern.scope_signature,
            query: pattern.query,
            pattern_type: pattern.pattern_type,
            dominant_intent: pattern.dominant_intent,
            reliability_score: pattern.reliability_score,
            evidence_ref: pattern.evidence_ref,
            status: pattern.status,
        }
    }
}

impl From<&NormalizedSerpPatternV1> for SerpPatternState {
    fn from(pattern: &NormalizedSerpPatternV1) -> Self {
        Self {
            serp_pattern_key: pattern.serp_pattern_key.clone(),
            query_batch_key: pattern.query_batch_key.clone(),
            scope_signature: pattern.scope_signature.clone(),
            query: pattern.query.clone(),
            pattern_type: pattern.pattern_type.clone(),
            dominant_intent: pattern.dominant_intent.clone(),
            reliability_score: pattern.reliability_score,
            evidence_ref: pattern.evidence_ref.clone(),
            status: pattern.status.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SerpQueryNormalizeOutputV1 {
    pub scope_signature: String,
    pub normalized_query_count: u32,
    pub serp_patterns: Vec<NormalizedSerpPatternV1>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(tag = "code", rename_all = "snake_case", deny_unknown_fields)]
pub enum SerpNormalizeFailureV1 {
    MissingRunId,
    InvalidScope,
}

impl fmt::Display for SerpNormalizeFailureV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingRunId => write!(f, "normalized SERP run_id must be nonempty"),
            Self::InvalidScope => write!(f, "invalid canonical planning scope"),
        }
    }
}

impl Error for SerpNormalizeFailureV1 {}

pub struct NormalizeSerpQueries;

impl Operation for NormalizeSerpQueries {
    type Input = SerpQueryNormalizeInputV1;
    type Output = SerpQueryNormalizeOutputV1;
    type Failure = SerpNormalizeFailureV1;

    fn contract() -> OperationContract {
        pure_contract(
            "seo_steps.normalize_serp_queries",
            "seo_steps.serp_query_normalize_input",
            "seo_steps.serp_query_normalize_output",
        )
    }
}

impl OwnerPureOperation for NormalizeSerpQueries {
    fn evaluate(input: &Self::Input) -> Result<Self::Output, Self::Failure> {
        if input.run_id.trim().is_empty() {
            return Err(SerpNormalizeFailureV1::MissingRunId);
        }
        let result = serp_normalize_step::execute(&SerpNormalizeInputPayload {
            run_id: input.run_id.clone(),
            query_batch_key: input.query_batch_key.clone().unwrap_or_default(),
            scope: input.scope.as_ref().map(SeoScopePayload::from),
            queries: input.queries.clone(),
        })
        .map_err(|_| SerpNormalizeFailureV1::InvalidScope)?;

        Ok(SerpQueryNormalizeOutputV1 {
            scope_signature: result.scope_signature,
            normalized_query_count: result.normalized_query_count,
            serp_patterns: result
                .serp_patterns
                .into_iter()
                .map(NormalizedSerpPatternV1::from)
                .collect(),
        })
    }
}

// PL-03: this is only the deterministic opportunity/coverage decision.
// Durable clusters, Neo4j reads, SERP provenance and persistence are separate
// owner effects, never silently performed by this pure contract.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OpportunityTopicSignalV1 {
    pub topic_key: String,
    pub support_refs: Vec<String>,
    pub graph_confidence: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OpportunityTripleSignalV1 {
    pub triple_id: String,
    pub object_key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OpportunityCoverageSignalV1 {
    pub page_node_key: String,
    pub missing_topic_keys: Vec<String>,
    pub graph_confidence: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OpportunityPageScopeV1 {
    pub page_node_key: String,
    pub scope_signature: String,
}

/// Only the graph fields that the existing opportunity decision actually
/// reads. Unlike its V1 Temporal transport DTO, there are no ignored fields
/// for stored keyword clusters, graph neighbors or provider routes.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OpportunityGraphContextV1 {
    pub scope_signature: String,
    pub topic_signals: Vec<OpportunityTopicSignalV1>,
    pub triple_signals: Vec<OpportunityTripleSignalV1>,
    pub coverage_signals: Vec<OpportunityCoverageSignalV1>,
    pub page_scopes: Vec<OpportunityPageScopeV1>,
}

impl From<&OpportunityGraphContextV1> for GraphPlanningContextState {
    fn from(context: &OpportunityGraphContextV1) -> Self {
        Self {
            scope_signature: context.scope_signature.clone(),
            topic_signals: context
                .topic_signals
                .iter()
                .map(|signal| GraphPlanningTopicSignalState {
                    topic_key: signal.topic_key.clone(),
                    support_refs: signal.support_refs.clone(),
                    graph_confidence: signal.graph_confidence,
                    ..Default::default()
                })
                .collect(),
            triple_signals: context
                .triple_signals
                .iter()
                .map(|signal| GraphPlanningTripleSignalState {
                    triple_id: signal.triple_id.clone(),
                    object_key: signal.object_key.clone(),
                    ..Default::default()
                })
                .collect(),
            coverage_signals: context
                .coverage_signals
                .iter()
                .map(|signal| GraphPlanningCoverageSignalState {
                    page_node_key: signal.page_node_key.clone(),
                    missing_topic_keys: signal.missing_topic_keys.clone(),
                    graph_confidence: signal.graph_confidence,
                    ..Default::default()
                })
                .collect(),
            page_nodes: context
                .page_scopes
                .iter()
                .map(|page| PageNodeState {
                    page_node_key: page.page_node_key.clone(),
                    scope_signature: page.scope_signature.clone(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OpportunityBuildInputV1 {
    #[serde(default)]
    pub scope: Option<PlanningScopeV1>,
    pub serp_patterns: Vec<NormalizedSerpPatternV1>,
    #[serde(default)]
    pub graph_context: Option<OpportunityGraphContextV1>,
}

/// Technical, explicitly typed bridge from PL-02 to PL-03. It does not
/// invent graph evidence or reconstruct a planning scope from its signature.
/// Each normalized pattern already carries the canonical scope signature.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "code", rename_all = "snake_case", deny_unknown_fields)]
pub enum PrepareOpportunityInputFailureV1 {
    InvalidScope,
    CountMismatch,
    InvalidPattern,
}

impl fmt::Display for PrepareOpportunityInputFailureV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidScope => write!(f, "normalized SERP scope signature is absent"),
            Self::CountMismatch => write!(f, "normalized SERP pattern count differs"),
            Self::InvalidPattern => write!(f, "normalized SERP pattern is inconsistent"),
        }
    }
}

impl Error for PrepareOpportunityInputFailureV1 {}

pub struct PrepareOpportunityInput;

impl Operation for PrepareOpportunityInput {
    type Input = SerpQueryNormalizeOutputV1;
    type Output = OpportunityBuildInputV1;
    type Failure = PrepareOpportunityInputFailureV1;

    fn contract() -> OperationContract {
        pure_contract(
            "seo_steps.prepare_opportunity_input",
            "seo_steps.serp_query_normalize_output",
            "seo_steps.opportunity_build_input",
        )
    }
}

impl OwnerPureOperation for PrepareOpportunityInput {
    fn evaluate(input: &Self::Input) -> Result<Self::Output, Self::Failure> {
        if input.scope_signature.trim().is_empty() {
            return Err(PrepareOpportunityInputFailureV1::InvalidScope);
        }
        if usize::try_from(input.normalized_query_count).ok() != Some(input.serp_patterns.len()) {
            return Err(PrepareOpportunityInputFailureV1::CountMismatch);
        }
        let mut keys = BTreeSet::new();
        let mut queries = BTreeSet::new();
        for pattern in &input.serp_patterns {
            if pattern.scope_signature != input.scope_signature
                || pattern.serp_pattern_key.trim().is_empty()
                || pattern.query_batch_key.trim().is_empty()
                || pattern.query.trim().is_empty()
                || pattern.query.trim() != pattern.query
                || pattern.query.to_lowercase() != pattern.query
                || !(0.0..=1.0).contains(&pattern.reliability_score)
                || !keys.insert(pattern.serp_pattern_key.as_str())
                || !queries.insert(pattern.query.as_str())
            {
                return Err(PrepareOpportunityInputFailureV1::InvalidPattern);
            }
        }
        Ok(OpportunityBuildInputV1 {
            scope: None,
            serp_patterns: input.serp_patterns.clone(),
            graph_context: None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OpportunityKeywordClusterV1 {
    pub cluster_key: String,
    pub scope_signature: String,
    pub seed_keyword: String,
    pub dominant_intent: String,
    pub status: String,
    pub cluster_version: u32,
    pub reason_code: String,
    pub topic_keys: Vec<String>,
    pub triple_refs: Vec<String>,
    pub graph_confidence: f64,
    pub support_refs: Vec<String>,
}

impl From<KeywordClusterState> for OpportunityKeywordClusterV1 {
    fn from(cluster: KeywordClusterState) -> Self {
        Self {
            cluster_key: cluster.cluster_key,
            scope_signature: cluster.scope_signature,
            seed_keyword: cluster.seed_keyword,
            dominant_intent: cluster.dominant_intent,
            status: cluster.status,
            cluster_version: cluster.cluster_version,
            reason_code: cluster.reason_code,
            topic_keys: cluster.topic_keys,
            triple_refs: cluster.triple_refs,
            graph_confidence: cluster.graph_confidence,
            support_refs: cluster.support_refs,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OpportunityContentGapV1 {
    pub content_gap_key: String,
    pub scope_signature: String,
    pub page_node_key: String,
    pub missing_topic: String,
    pub severity: String,
    pub status: String,
    pub reason_code: String,
    pub topic_keys: Vec<String>,
    pub triple_refs: Vec<String>,
    pub graph_confidence: f64,
    pub support_refs: Vec<String>,
}

impl From<ContentGapState> for OpportunityContentGapV1 {
    fn from(gap: ContentGapState) -> Self {
        Self {
            content_gap_key: gap.content_gap_key,
            scope_signature: gap.scope_signature,
            page_node_key: gap.page_node_key,
            missing_topic: gap.missing_topic,
            severity: gap.severity,
            status: gap.status,
            reason_code: gap.reason_code,
            topic_keys: gap.topic_keys,
            triple_refs: gap.triple_refs,
            graph_confidence: gap.graph_confidence,
            support_refs: gap.support_refs,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OpportunityBuildOutputV1 {
    pub keyword_clusters: Vec<OpportunityKeywordClusterV1>,
    pub content_gaps: Vec<OpportunityContentGapV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "code", rename_all = "snake_case", deny_unknown_fields)]
pub enum OpportunityBuildFailureV1 {
    InvalidScope,
}

impl fmt::Display for OpportunityBuildFailureV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid canonical opportunity scope")
    }
}

impl Error for OpportunityBuildFailureV1 {}

pub struct BuildSeoOpportunities;

impl Operation for BuildSeoOpportunities {
    type Input = OpportunityBuildInputV1;
    type Output = OpportunityBuildOutputV1;
    type Failure = OpportunityBuildFailureV1;

    fn contract() -> OperationContract {
        pure_contract(
            "seo_steps.build_seo_opportunities",
            "seo_steps.opportunity_build_input",
            "seo_steps.opportunity_build_output",
        )
    }
}

impl OwnerPureOperation for BuildSeoOpportunities {
    fn evaluate(input: &Self::Input) -> Result<Self::Output, Self::Failure> {
        let output = opportunity_build_step::execute(&OpportunityBuildInputPayload {
            run_id: String::new(), // not read by this pure decision
            scope: input.scope.as_ref().map(SeoScopePayload::from),
            serp_patterns: input
                .serp_patterns
                .iter()
                .map(SerpPatternState::from)
                .collect(),
            graph_context: input
                .graph_context
                .as_ref()
                .map(GraphPlanningContextState::from),
        })
        .map_err(|_| OpportunityBuildFailureV1::InvalidScope)?;
        Ok(OpportunityBuildOutputV1 {
            keyword_clusters: output
                .keyword_clusters
                .into_iter()
                .map(OpportunityKeywordClusterV1::from)
                .collect(),
            content_gaps: output
                .content_gaps
                .into_iter()
                .map(OpportunityContentGapV1::from)
                .collect(),
        })
    }
}

// PL-04 and PL-05 expose the actual existing planning algorithms. These
// are candidate decisions, not verified support, publication, or graph writes.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IaBuildInputV1 {
    pub scope: PlanningScopeV1,
    pub keyword_clusters: Vec<OpportunityKeywordClusterV1>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlannedPageV1 {
    pub page_node_key: String,
    pub scope_signature: String,
    pub keyword_cluster_key: String,
    pub blueprint_key: String,
    pub page_type_key: String,
    pub dominant_intent: String,
    pub canonical_slug: String,
    pub canonical_url_path: String,
    pub lifecycle_state: String,
    pub parent_page_node_key: String,
    pub hierarchy_depth: u32,
    pub menu_group: String,
    pub breadcrumb_policy: String,
    pub canonical_url_family: String,
}

impl From<PageNodeState> for PlannedPageV1 {
    fn from(page: PageNodeState) -> Self {
        Self {
            page_node_key: page.page_node_key,
            scope_signature: page.scope_signature,
            keyword_cluster_key: page.keyword_cluster_key,
            blueprint_key: page.blueprint_key,
            page_type_key: page.page_type_key,
            dominant_intent: page.dominant_intent,
            canonical_slug: page.canonical_slug,
            canonical_url_path: page.canonical_url_path,
            lifecycle_state: page.lifecycle_state,
            parent_page_node_key: page.parent_page_node_key,
            hierarchy_depth: page.hierarchy_depth,
            menu_group: page.menu_group,
            breadcrumb_policy: page.breadcrumb_policy,
            canonical_url_family: page.canonical_url_family,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlannedBlueprintV1 {
    pub blueprint_key: String,
    pub page_type_key: String,
    pub dominant_intent: String,
    pub scope_class: String,
    pub blueprint_version: u32,
    pub status: String,
    pub required_sections: Vec<String>,
    pub title_pattern: String,
    pub canonical_url_family: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlanningConflictV1 {
    pub conflict_key: String,
    pub scope_signature: String,
    pub page_key_a: String,
    pub page_key_b: String,
    pub conflict_reason: String,
    pub severity: String,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IaBuildOutputV1 {
    pub page_nodes: Vec<PlannedPageV1>,
    pub page_blueprints: Vec<PlannedBlueprintV1>,
    pub cannibalization_conflicts: Vec<PlanningConflictV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "code", rename_all = "snake_case", deny_unknown_fields)]
pub enum PlanningFailureV1 {
    InvalidScope,
    InvalidCluster,
    InvalidPage,
    InvalidBudget,
}

impl fmt::Display for PlanningFailureV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidScope => write!(f, "invalid or inconsistent planning scope"),
            Self::InvalidCluster => write!(f, "invalid or duplicate keyword cluster"),
            Self::InvalidPage => write!(f, "invalid or duplicate candidate page"),
            Self::InvalidBudget => write!(f, "planning input exceeds bounded page or link budget"),
        }
    }
}

impl Error for PlanningFailureV1 {}

const MAX_PLANNING_PAGES: usize = 64;
const MAX_OPTIONAL_LINKS: u32 = 16;

pub struct BuildInformationArchitecture;

impl Operation for BuildInformationArchitecture {
    type Input = IaBuildInputV1;
    type Output = IaBuildOutputV1;
    type Failure = PlanningFailureV1;

    fn contract() -> OperationContract {
        pure_contract(
            "planning.ia.build",
            "planning.ia_input",
            "planning.site_tree",
        )
    }
}

impl OwnerPureOperation for BuildInformationArchitecture {
    fn evaluate(input: &Self::Input) -> Result<Self::Output, Self::Failure> {
        let scope = SeoScopePayload::from(&input.scope);
        let signature = crate::seo_step_support::scope_signature(Some(&scope))
            .map_err(|_| PlanningFailureV1::InvalidScope)?;
        if input.keyword_clusters.len() > MAX_PLANNING_PAGES - 2 {
            return Err(PlanningFailureV1::InvalidBudget);
        }
        let mut keys = BTreeSet::new();
        let mut clusters = Vec::new();
        for cluster in &input.keyword_clusters {
            if cluster.scope_signature != signature {
                return Err(PlanningFailureV1::InvalidScope);
            }
            if cluster.cluster_key.trim().is_empty()
                || cluster.seed_keyword.trim().is_empty()
                || !(0.0..=1.0).contains(&cluster.graph_confidence)
                || !keys.insert(cluster.cluster_key.as_str())
            {
                return Err(PlanningFailureV1::InvalidCluster);
            }
            clusters.push(KeywordClusterState {
                cluster_key: cluster.cluster_key.clone(),
                scope_signature: signature.clone(),
                seed_keyword: cluster.seed_keyword.clone(),
                dominant_intent: cluster.dominant_intent.clone(),
                topic_keys: cluster.topic_keys.clone(),
                graph_confidence: cluster.graph_confidence,
                ..Default::default()
            });
        }
        let output = crate::ia_build_step::execute(
            &contracts::generated::alegria::temporal::v1::IaBuildInputPayload {
                scope: Some(scope),
                keyword_clusters: clusters,
                verified_support: Vec::new(),
                ..Default::default()
            },
        )
        .map_err(|_| PlanningFailureV1::InvalidScope)?;
        Ok(IaBuildOutputV1 {
            page_nodes: output
                .page_nodes
                .into_iter()
                .map(PlannedPageV1::from)
                .collect(),
            page_blueprints: output
                .page_blueprints
                .into_iter()
                .map(|b| PlannedBlueprintV1 {
                    blueprint_key: b.blueprint_key,
                    page_type_key: b.page_type_key,
                    dominant_intent: b.dominant_intent,
                    scope_class: b.scope_class,
                    blueprint_version: b.blueprint_version,
                    status: b.status,
                    required_sections: b.required_sections,
                    title_pattern: b.title_pattern,
                    canonical_url_family: b.canonical_url_family,
                })
                .collect(),
            cannibalization_conflicts: output
                .cannibalization_conflicts
                .into_iter()
                .map(|c| PlanningConflictV1 {
                    conflict_key: c.conflict_key,
                    scope_signature: c.scope_signature,
                    page_key_a: c.page_key_a,
                    page_key_b: c.page_key_b,
                    conflict_reason: c.conflict_reason,
                    severity: c.severity,
                    status: c.status,
                })
                .collect(),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LinkPlanInputV1 {
    pub tree: IaBuildOutputV1,
    pub max_optional_per_page: u32,
    #[serde(default)]
    pub topics_by_cluster: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlannedLinkV1 {
    pub key: String,
    pub scope_signature: String,
    pub source_key: String,
    pub target_key: String,
    pub role: String,
    pub anchor_strategy: String,
    pub required: bool,
    pub score: f64,
    pub status: String,
    pub reason: String,
    pub shared_topics: Vec<String>,
    pub graph_confidence: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LinkPlanOutputV1 {
    pub links: Vec<PlannedLinkV1>,
}

pub struct RecommendInternalLinks;

impl Operation for RecommendInternalLinks {
    type Input = LinkPlanInputV1;
    type Output = LinkPlanOutputV1;
    type Failure = PlanningFailureV1;

    fn contract() -> OperationContract {
        pure_contract(
            "planning.links.recommend",
            "planning.link_input",
            "planning.link_plan",
        )
    }
}

impl OwnerPureOperation for RecommendInternalLinks {
    fn evaluate(input: &Self::Input) -> Result<Self::Output, Self::Failure> {
        use seo_domain::link_recommendation::{recommend_links, LinkPage};

        if input.tree.page_nodes.len() > MAX_PLANNING_PAGES
            || input.max_optional_per_page == 0
            || input.max_optional_per_page > MAX_OPTIONAL_LINKS
        {
            return Err(PlanningFailureV1::InvalidBudget);
        }
        let mut keys = BTreeSet::new();
        let mut paths = BTreeSet::new();
        let mut pages = Vec::new();
        for page in &input.tree.page_nodes {
            if page.page_node_key.trim().is_empty()
                || page.scope_signature.trim().is_empty()
                || !page.canonical_url_path.starts_with('/')
                || page.canonical_url_path.starts_with("//")
                || !matches!(
                    page.lifecycle_state.as_str(),
                    "planned"
                        | "blocked"
                        | "published"
                        | "active"
                        | "deprecated"
                        | "stale"
                        | "needs_rebuild"
                )
                || !keys.insert(page.page_node_key.as_str())
                || !paths.insert((&page.scope_signature, &page.canonical_url_path))
            {
                return Err(PlanningFailureV1::InvalidPage);
            }
            pages.push(LinkPage {
                key: page.page_node_key.clone(),
                scope: page.scope_signature.clone(),
                page_type: page.page_type_key.clone(),
                lifecycle_state: page.lifecycle_state.clone(),
                canonical_slug: page.canonical_slug.clone(),
                url_path: page.canonical_url_path.clone(),
                url_family: page.canonical_url_family.clone(),
                parent_key: page.parent_page_node_key.clone(),
                cluster_key: page.keyword_cluster_key.clone(),
            });
        }
        pages.sort_by(|a, b| a.key.cmp(&b.key));
        let links = recommend_links(
            &pages,
            &input.topics_by_cluster,
            input.max_optional_per_page as usize,
        )
        .into_iter()
        .map(|link| PlannedLinkV1 {
            key: link.key,
            scope_signature: link.scope,
            source_key: link.source_key,
            target_key: link.target_key,
            role: link.role.into(),
            anchor_strategy: link.anchor_strategy.into(),
            required: link.required,
            score: link.score,
            status: link.status.into(),
            reason: link.reason.into(),
            shared_topics: link.shared_topics,
            graph_confidence: link.graph_confidence,
        })
        .collect();
        Ok(LinkPlanOutputV1 { links })
    }
}

/// ED-05: bounded, deterministic text redaction. This is not a PII
/// completeness certificate, anonymization guarantee or publication approval.
/// It uses the existing owner algorithm, independent of site/topic/Truth.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialPiiInputV1 {
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialPiiOutputV1 {
    pub text: String,
    pub changed: bool,
    pub coverage: EditorialPiiCoverageV1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditorialPiiCoverageV1 {
    EmailPhoneAndLabeledPassportPatterns,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditorialPiiFailureV1 {
    InputTooLarge,
    OutputTooLarge,
}

impl fmt::Display for EditorialPiiFailureV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InputTooLarge => write!(f, "editorial redaction input exceeds byte limit"),
            Self::OutputTooLarge => write!(f, "editorial redaction output exceeds byte limit"),
        }
    }
}

impl Error for EditorialPiiFailureV1 {}

pub const MAX_EDITORIAL_PII_TEXT_BYTES: usize = 64 * 1024;

pub struct RedactEditorialPii;

impl Operation for RedactEditorialPii {
    type Input = EditorialPiiInputV1;
    type Output = EditorialPiiOutputV1;
    type Failure = EditorialPiiFailureV1;

    fn contract() -> OperationContract {
        pure_contract(
            "editorial.pii.redact",
            "editorial.content_for_redaction",
            "editorial.redacted_content",
        )
    }
}

impl OwnerPureOperation for RedactEditorialPii {
    fn evaluate(input: &Self::Input) -> Result<Self::Output, Self::Failure> {
        if input.text.len() > MAX_EDITORIAL_PII_TEXT_BYTES {
            return Err(EditorialPiiFailureV1::InputTooLarge);
        }
        let text = crate::pii_redaction_prepass_step::sanitize_text(&input.text);
        if text.len() > MAX_EDITORIAL_PII_TEXT_BYTES {
            return Err(EditorialPiiFailureV1::OutputTooLarge);
        }
        Ok(EditorialPiiOutputV1 {
            changed: text != input.text,
            text,
            coverage: EditorialPiiCoverageV1::EmailPhoneAndLabeledPassportPatterns,
        })
    }
}

/// ED-04a: assess a caller-supplied draft against an explicit brief.
/// The existing domain rule checks content blocks and reference consistency.
/// Neither the input labels nor this assessment confer verified evidence.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialContractInputV1 {
    pub required_roles: Vec<String>,
    pub content: seo_domain::content_contract::operations::ContentContractInput,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditorialContractStatusV1 {
    StructurallyConsistent,
    NeedsRevision,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditorialContractEvidenceV1 {
    CallerSupplied,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialContractAssessmentV1 {
    pub status: EditorialContractStatusV1,
    pub evidence_basis: EditorialContractEvidenceV1,
    pub missing_required_roles: Vec<String>,
    pub violations: Vec<seo_domain::content_contract::operations::ContentContractViolation>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditorialContractFailureV1 {
    InvalidBrief,
    InvalidBlockRole,
    InputLimitExceeded,
}

impl fmt::Display for EditorialContractFailureV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidBrief => write!(f, "required content roles must be explicit and unique"),
            Self::InvalidBlockRole => {
                write!(f, "content block role must be nonempty and canonical")
            }
            Self::InputLimitExceeded => write!(f, "content assessment exceeds bounded input"),
        }
    }
}

impl Error for EditorialContractFailureV1 {}

pub struct AssessEditorialContentContract;

impl Operation for AssessEditorialContentContract {
    type Input = EditorialContractInputV1;
    type Output = EditorialContractAssessmentV1;
    type Failure = EditorialContractFailureV1;

    fn contract() -> OperationContract {
        pure_contract(
            "editorial.content_contract.validate",
            "editorial.content_contract_assessment_input",
            "editorial.contract_assessment",
        )
    }
}

fn canonical_editorial_role(role: &str) -> bool {
    !role.is_empty() && role.len() <= 80 && role.trim() == role
}

impl OwnerPureOperation for AssessEditorialContentContract {
    fn evaluate(input: &Self::Input) -> Result<Self::Output, Self::Failure> {
        use seo_domain::content_contract::operations::ValidateContentContract;

        let content = &input.content;
        if input.required_roles.len() > 64
            || content.blocks.len() > 128
            || content.claims.len() > 256
            || content.traceability.len() > 256
            || content.links.len() > 256
        {
            return Err(EditorialContractFailureV1::InputLimitExceeded);
        }
        let mut required = BTreeSet::new();
        if input.required_roles.is_empty()
            || input
                .required_roles
                .iter()
                .any(|role| !canonical_editorial_role(role) || !required.insert(role.as_str()))
        {
            return Err(EditorialContractFailureV1::InvalidBrief);
        }
        if content
            .blocks
            .iter()
            .any(|block| !canonical_editorial_role(&block.role))
        {
            return Err(EditorialContractFailureV1::InvalidBlockRole);
        }
        // The brief, rather than a flag provided by the draft author, owns
        // mandatory roles. Never let a required block be relabeled optional.
        let mut normalized = content.clone();
        let mut present_required = BTreeSet::new();
        for block in &mut normalized.blocks {
            if required.contains(block.role.as_str()) {
                block.required = true;
                present_required.insert(block.role.clone());
            }
        }
        let missing_required_roles = required
            .into_iter()
            .filter(|role| !present_required.contains(*role))
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let assessed = ValidateContentContract::evaluate(&normalized);
        let status = if assessed.valid && missing_required_roles.is_empty() {
            EditorialContractStatusV1::StructurallyConsistent
        } else {
            EditorialContractStatusV1::NeedsRevision
        };
        Ok(EditorialContractAssessmentV1 {
            status,
            evidence_basis: EditorialContractEvidenceV1::CallerSupplied,
            missing_required_roles,
            violations: assessed.violations,
        })
    }
}

/// ED-04b: independent conditional QA, using the existing full domain
/// policy. The policy's historical role/locale semantics remain explicit;
/// caller supplied evidence never establishes authenticity or publish rights.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditorialQualityPolicyV1 {
    ExistingTypedEditorial,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialQualityInputV1 {
    pub policy: EditorialQualityPolicyV1,
    pub draft: seo_domain::draft_quality::operations::DraftQualityInput,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditorialQualityStatusV1 {
    ConditionallyConsistent,
    NeedsRevision,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialQualityAssessmentV1 {
    pub policy: EditorialQualityPolicyV1,
    pub status: EditorialQualityStatusV1,
    pub evidence_basis: EditorialContractEvidenceV1,
    pub supported_claims: u32,
    pub unsupported_claims: u32,
    pub diagnostics: Vec<seo_domain::draft_quality::operations::DraftQualityDiagnostic>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditorialQualityFailureV1 {
    InvalidBrief,
    InputLimitExceeded,
}

impl fmt::Display for EditorialQualityFailureV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidBrief => {
                write!(f, "quality check needs explicit locale and required roles")
            }
            Self::InputLimitExceeded => write!(f, "draft quality input exceeds collection limits"),
        }
    }
}

impl Error for EditorialQualityFailureV1 {}

pub struct AssessEditorialDraftQuality;

impl Operation for AssessEditorialDraftQuality {
    type Input = EditorialQualityInputV1;
    type Output = EditorialQualityAssessmentV1;
    type Failure = EditorialQualityFailureV1;

    fn contract() -> OperationContract {
        pure_contract(
            "editorial.draft_quality.validate",
            "editorial.quality_assessment_input",
            "editorial.quality_assessment",
        )
    }
}

impl OwnerPureOperation for AssessEditorialDraftQuality {
    fn evaluate(input: &Self::Input) -> Result<Self::Output, Self::Failure> {
        use seo_domain::draft_quality::operations::ValidateDraftQuality;

        let draft = &input.draft;
        if draft.expected_required_sections.len() > 64
            || draft.sections.len() > 128
            || draft.blocks.len() > 128
            || draft.claims.len() > 256
            || draft.traceability.len() > 256
            || draft.verified_support.len() > 256
            || draft.supported_fragments.len() > 256
        {
            return Err(EditorialQualityFailureV1::InputLimitExceeded);
        }
        let mut roles = BTreeSet::new();
        if draft.locale.trim().is_empty()
            || draft.locale.trim() != draft.locale
            || draft.expected_required_sections.is_empty()
            || draft
                .expected_required_sections
                .iter()
                .any(|role| !canonical_editorial_role(role) || !roles.insert(role.as_str()))
        {
            return Err(EditorialQualityFailureV1::InvalidBrief);
        }
        let result = ValidateDraftQuality::evaluate(draft);
        Ok(EditorialQualityAssessmentV1 {
            policy: input.policy,
            status: if result.policy_passed {
                EditorialQualityStatusV1::ConditionallyConsistent
            } else {
                EditorialQualityStatusV1::NeedsRevision
            },
            evidence_basis: EditorialContractEvidenceV1::CallerSupplied,
            supported_claims: result.supported_claims,
            unsupported_claims: result.unsupported_claims,
            diagnostics: result.diagnostics,
        })
    }
}

/// ED-05: conditional page readiness with independent, caller-supplied
/// facts and assessments. The existing page policy remains the authority
/// for its historical roles. This check is not a CMS or release admission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditorialPageLifecycleV1 {
    Planned,
    Active,
    Published,
    Blocked,
    Stale,
    Deprecated,
    NeedsRebuild,
}

impl EditorialPageLifecycleV1 {
    fn as_str(self) -> &'static str {
        match self {
            Self::Planned => "planned",
            Self::Active => "active",
            Self::Published => "published",
            Self::Blocked => "blocked",
            Self::Stale => "stale",
            Self::Deprecated => "deprecated",
            Self::NeedsRebuild => "needs_rebuild",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialPageGapV1 {
    pub page_node_key: String,
    pub status: String,
    pub reason_code: String,
    pub missing_topic: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialPageAdmissibilityInputV1 {
    pub page_node_key: String,
    pub revision_id: String,
    pub lifecycle: EditorialPageLifecycleV1,
    pub canonical_slug: String,
    pub canonical_url_path: String,
    pub required_roles: Vec<String>,
    pub support: Vec<seo_domain::draft_quality::operations::VerifiedSupportInput>,
    pub gaps: Vec<EditorialPageGapV1>,
    pub contract_assessment: EditorialContractAssessmentV1,
    pub quality_assessment: EditorialQualityAssessmentV1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditorialPageAdmissibilityStatusV1 {
    Retired,
    Blocked,
    ConditionallyEligible,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "code", rename_all = "snake_case", deny_unknown_fields)]
pub enum EditorialPageAdmissibilityIssueV1 {
    PagePolicyBlocked { detail: String },
    ContentContractNeedsRevision,
    DraftQualityNeedsRevision,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialPageAdmissibilityOutputV1 {
    pub page_node_key: String,
    pub revision_id: String,
    pub status: EditorialPageAdmissibilityStatusV1,
    pub evidence_basis: EditorialContractEvidenceV1,
    pub issues: Vec<EditorialPageAdmissibilityIssueV1>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditorialPageAdmissibilityFailureV1 {
    InvalidPage,
    InvalidBrief,
    InconsistentAssessment,
    InputLimitExceeded,
}

impl fmt::Display for EditorialPageAdmissibilityFailureV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPage => write!(f, "invalid page identity or canonical path"),
            Self::InvalidBrief => write!(f, "required roles must be explicit and unique"),
            Self::InconsistentAssessment => write!(f, "inconsistent supplied assessment"),
            Self::InputLimitExceeded => write!(f, "page assessment exceeds collection limits"),
        }
    }
}

impl Error for EditorialPageAdmissibilityFailureV1 {}

pub struct AssessEditorialPageAdmissibility;

impl Operation for AssessEditorialPageAdmissibility {
    type Input = EditorialPageAdmissibilityInputV1;
    type Output = EditorialPageAdmissibilityOutputV1;
    type Failure = EditorialPageAdmissibilityFailureV1;

    fn contract() -> OperationContract {
        pure_contract(
            "editorial.page_admissibility.check",
            "editorial.page_admissibility_input",
            "editorial.admissibility",
        )
    }
}

impl OwnerPureOperation for AssessEditorialPageAdmissibility {
    fn evaluate(input: &Self::Input) -> Result<Self::Output, Self::Failure> {
        use seo_domain::editorial::VerifiedSupport;
        use seo_domain::page_readiness::{
            page_admissibility, ContentGap, PageAdmissibility, PageNode,
        };

        let contract = &input.contract_assessment;
        let quality = &input.quality_assessment;
        if input.required_roles.len() > 64
            || input.support.len() > 256
            || input.gaps.len() > 256
            || contract.missing_required_roles.len() > 64
            || contract.violations.len() > 256
            || quality.diagnostics.len() > 256
        {
            return Err(EditorialPageAdmissibilityFailureV1::InputLimitExceeded);
        }
        let valid_identity =
            |value: &str| !value.is_empty() && value.len() <= 256 && value.trim() == value;
        if !valid_identity(&input.page_node_key)
            || !valid_identity(&input.revision_id)
            || !valid_identity(&input.canonical_slug)
            || input.canonical_slug.contains('/')
            || !input.canonical_url_path.starts_with('/')
            || input.canonical_url_path.starts_with("//")
            || input.canonical_url_path.len() > 2048
            || input
                .canonical_url_path
                .chars()
                .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '?' | '#' | '\\'))
        {
            return Err(EditorialPageAdmissibilityFailureV1::InvalidPage);
        }
        let mut roles = BTreeSet::new();
        if input.required_roles.is_empty()
            || input
                .required_roles
                .iter()
                .any(|role| !canonical_editorial_role(role) || !roles.insert(role.as_str()))
        {
            return Err(EditorialPageAdmissibilityFailureV1::InvalidBrief);
        }
        let contract_pass = contract.status == EditorialContractStatusV1::StructurallyConsistent;
        let quality_pass = quality.status == EditorialQualityStatusV1::ConditionallyConsistent;
        if contract_pass
            != (contract.missing_required_roles.is_empty() && contract.violations.is_empty())
            || quality_pass != quality.diagnostics.is_empty()
            || (quality_pass && quality.unsupported_claims != 0)
            || contract
                .missing_required_roles
                .iter()
                .any(|role| !roles.contains(role.as_str()))
        {
            return Err(EditorialPageAdmissibilityFailureV1::InconsistentAssessment);
        }
        let support = input
            .support
            .iter()
            .map(|entry| VerifiedSupport {
                role_type: &entry.role_type,
                support_ref: &entry.support_ref,
                fragment_text: &entry.fragment_text,
                freshness_class: &entry.freshness_class,
                source_url: &entry.source_url,
            })
            .collect::<Vec<_>>();
        let gaps = input
            .gaps
            .iter()
            .map(|gap| ContentGap {
                page_node_key: &gap.page_node_key,
                status: &gap.status,
                reason_code: &gap.reason_code,
                missing_topic: &gap.missing_topic,
            })
            .collect::<Vec<_>>();
        let page = page_admissibility(
            PageNode {
                page_node_key: &input.page_node_key,
                lifecycle_state: input.lifecycle.as_str(),
                canonical_slug: &input.canonical_slug,
                canonical_url_path: &input.canonical_url_path,
            },
            &input.required_roles,
            &support,
            &gaps,
            true,
        );
        let mut issues = Vec::new();
        if !contract_pass {
            issues.push(EditorialPageAdmissibilityIssueV1::ContentContractNeedsRevision);
        }
        if !quality_pass {
            issues.push(EditorialPageAdmissibilityIssueV1::DraftQualityNeedsRevision);
        }
        let status = match page {
            PageAdmissibility::Retired => EditorialPageAdmissibilityStatusV1::Retired,
            PageAdmissibility::Blocked(detail) => {
                issues.push(EditorialPageAdmissibilityIssueV1::PagePolicyBlocked { detail });
                EditorialPageAdmissibilityStatusV1::Blocked
            }
            PageAdmissibility::Eligible if issues.is_empty() => {
                EditorialPageAdmissibilityStatusV1::ConditionallyEligible
            }
            PageAdmissibility::Eligible => EditorialPageAdmissibilityStatusV1::Blocked,
        };
        Ok(EditorialPageAdmissibilityOutputV1 {
            page_node_key: input.page_node_key.clone(),
            revision_id: input.revision_id.clone(),
            status,
            evidence_basis: EditorialContractEvidenceV1::CallerSupplied,
            issues,
        })
    }
}

/// ED-01: build an explicit draft plan, not a generated or accepted draft.
/// The existing domain block planner supplies the historical block policy.
/// Caller-supplied evidence must be authenticated separately before use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialAssemblySectionV1 {
    pub role: String,
    pub heading: String,
    pub required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialAssemblyBriefV1 {
    pub page_node_key: String,
    pub title: String,
    pub locale: String,
    pub target_audience: String,
    pub expertise_goal: String,
    pub sections: Vec<EditorialAssemblySectionV1>,
    pub required_link_targets: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialAssemblyInputV1 {
    pub policy: EditorialQualityPolicyV1,
    pub brief: EditorialAssemblyBriefV1,
    pub support: Vec<seo_domain::draft_quality::operations::VerifiedSupportInput>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialAssemblyBlockV1 {
    pub role: String,
    pub block_type: String,
    pub heading: String,
    pub required: bool,
    pub deterministic_only: bool,
    pub candidate_support_refs: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditorialAssemblyStatusV1 {
    PlanPrepared,
    MissingRequiredSupport,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialAssemblyOutputV1 {
    pub policy: EditorialQualityPolicyV1,
    pub evidence_basis: EditorialContractEvidenceV1,
    pub brief: EditorialAssemblyBriefV1,
    pub status: EditorialAssemblyStatusV1,
    pub blocks: Vec<EditorialAssemblyBlockV1>,
    pub missing_required_roles: Vec<String>,
    pub excluded_support_refs: Vec<String>,
    pub candidate_support: Vec<seo_domain::draft_quality::operations::VerifiedSupportInput>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditorialAssemblyFailureV1 {
    InvalidBrief,
    InvalidSupportIdentity,
    InputLimitExceeded,
}

impl fmt::Display for EditorialAssemblyFailureV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidBrief => write!(f, "invalid or incomplete draft brief"),
            Self::InvalidSupportIdentity => write!(f, "empty or duplicate support identity"),
            Self::InputLimitExceeded => write!(f, "draft assembly exceeds collection limits"),
        }
    }
}

impl Error for EditorialAssemblyFailureV1 {}

pub struct AssembleEditorialDraft;

impl Operation for AssembleEditorialDraft {
    type Input = EditorialAssemblyInputV1;
    type Output = EditorialAssemblyOutputV1;
    type Failure = EditorialAssemblyFailureV1;

    fn contract() -> OperationContract {
        pure_contract(
            "editorial.draft.assemble",
            "editorial.draft_assembly_input",
            "editorial.draft_assembly",
        )
    }
}

impl OwnerPureOperation for AssembleEditorialDraft {
    fn evaluate(input: &Self::Input) -> Result<Self::Output, Self::Failure> {
        use seo_domain::editorial::{
            factual_role, planned_content_blocks, role_matches_section, SectionTemplate,
            VerifiedSupport,
        };

        let brief = &input.brief;
        if brief.sections.len() > 64
            || brief.required_link_targets.len() > 128
            || input.support.len() > 256
        {
            return Err(EditorialAssemblyFailureV1::InputLimitExceeded);
        }
        let nonblank = |value: &str| !value.trim().is_empty() && value.trim() == value;
        let mut roles = BTreeSet::new();
        let mut links = BTreeSet::new();
        if [
            &brief.page_node_key,
            &brief.title,
            &brief.locale,
            &brief.target_audience,
            &brief.expertise_goal,
        ]
        .iter()
        .any(|value| !nonblank(value))
            || !brief.sections.iter().any(|section| section.required)
            || brief.sections.iter().any(|section| {
                !canonical_editorial_role(&section.role)
                    || !nonblank(&section.heading)
                    || !roles.insert(section.role.as_str())
            })
            || brief
                .required_link_targets
                .iter()
                .any(|target| !nonblank(target) || !links.insert(target.as_str()))
            || (!links.is_empty() && !roles.contains("related_pages"))
            || links.contains(brief.page_node_key.as_str())
        {
            return Err(EditorialAssemblyFailureV1::InvalidBrief);
        }
        let mut refs = BTreeSet::new();
        let mut excluded_support_refs = Vec::new();
        let mut candidate_support = Vec::new();
        for entry in &input.support {
            if !nonblank(&entry.support_ref) || !refs.insert(entry.support_ref.as_str()) {
                return Err(EditorialAssemblyFailureV1::InvalidSupportIdentity);
            }
            if entry.freshness_class != "fresh"
                || !nonblank(&entry.role_type)
                || entry.fragment_text.trim().is_empty()
                || entry.source_url.trim().is_empty()
                || !brief
                    .sections
                    .iter()
                    .any(|section| role_matches_section(&entry.role_type, &section.role))
            {
                excluded_support_refs.push(entry.support_ref.clone());
            } else {
                candidate_support.push(entry.clone());
            }
        }
        let templates = brief
            .sections
            .iter()
            .map(|section| SectionTemplate {
                section_role: &section.role,
                heading: &section.heading,
                required: section.required
                    || (section.role == "related_pages" && !links.is_empty()),
            })
            .collect::<Vec<_>>();
        let support = candidate_support
            .iter()
            .map(|entry| VerifiedSupport {
                support_ref: &entry.support_ref,
                fragment_text: &entry.fragment_text,
                role_type: &entry.role_type,
                freshness_class: &entry.freshness_class,
                source_url: &entry.source_url,
            })
            .collect::<Vec<_>>();
        let blocks = planned_content_blocks(&templates, &support, !links.is_empty())
            .into_iter()
            .map(|block| {
                let candidate_support_refs = support
                    .iter()
                    .filter(|entry| role_matches_section(entry.role_type, &block.section_role))
                    .map(|entry| entry.support_ref.to_string())
                    .collect();
                EditorialAssemblyBlockV1 {
                    role: block.section_role,
                    block_type: block.block_type,
                    heading: block.heading,
                    required: block.required,
                    deterministic_only: block.deterministic_only,
                    candidate_support_refs,
                }
            })
            .collect::<Vec<_>>();
        let missing_required_roles = blocks
            .iter()
            .filter(|block| {
                block.required
                    && factual_role(&block.role)
                    && block.candidate_support_refs.is_empty()
            })
            .map(|block| block.role.clone())
            .collect::<Vec<_>>();
        let status = if missing_required_roles.is_empty() {
            EditorialAssemblyStatusV1::PlanPrepared
        } else {
            EditorialAssemblyStatusV1::MissingRequiredSupport
        };
        Ok(EditorialAssemblyOutputV1 {
            policy: input.policy,
            evidence_basis: EditorialContractEvidenceV1::CallerSupplied,
            brief: brief.clone(),
            status,
            blocks,
            missing_required_roles,
            excluded_support_refs,
            candidate_support,
        })
    }
}

/// ED-03: canonicalize the form of an existing draft without supplying
/// missing prose or references, authenticating evidence, or changing CMS state.
/// The original source quotations and claim ledger remain byte-for-byte intact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialDraftInputV1 {
    pub page_node_key: String,
    pub draft_key: String,
    pub title: String,
    pub meta_description: String,
    pub draft: seo_domain::draft_quality::operations::DraftQualityInput,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialNormalizedRevisionV1 {
    pub normalized: EditorialDraftInputV1,
    pub body_blake3: String,
    pub evidence_basis: EditorialContractEvidenceV1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditorialNormalizationFailureV1 {
    InvalidIdentity,
    InvalidSection,
    DuplicateRole,
    InconsistentContent,
    InputLimitExceeded,
}

impl fmt::Display for EditorialNormalizationFailureV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidIdentity => write!(f, "invalid draft identity, title or locale"),
            Self::InvalidSection => write!(f, "invalid section role, heading or required roles"),
            Self::DuplicateRole => write!(f, "duplicate draft section or block role"),
            Self::InconsistentContent => write!(f, "draft body, sections and blocks disagree"),
            Self::InputLimitExceeded => write!(f, "draft exceeds collection limits"),
        }
    }
}

impl Error for EditorialNormalizationFailureV1 {}

pub struct NormalizeEditorialDraft;

impl Operation for NormalizeEditorialDraft {
    type Input = EditorialDraftInputV1;
    type Output = EditorialNormalizedRevisionV1;
    type Failure = EditorialNormalizationFailureV1;

    fn contract() -> OperationContract {
        pure_contract(
            "editorial.draft.normalize",
            "editorial.draft",
            "editorial.revision",
        )
    }
}

fn canonical_editorial_newlines(value: &str) -> String {
    value.replace("\r\n", "\n").replace('\r', "\n")
}

impl OwnerPureOperation for NormalizeEditorialDraft {
    fn evaluate(input: &Self::Input) -> Result<Self::Output, Self::Failure> {
        use seo_domain::editorial::block_type_for_role;

        let mut normalized = input.clone();
        let draft = &mut normalized.draft;
        if draft.sections.len() > 128
            || draft.blocks.len() > 128
            || draft.expected_required_sections.len() > 64
            || draft.claims.len() > 256
            || draft.traceability.len() > 256
            || draft.verified_support.len() > 256
            || draft.supported_fragments.len() > 256
        {
            return Err(EditorialNormalizationFailureV1::InputLimitExceeded);
        }
        let identity = |value: &str| {
            !value.is_empty() && value.trim() == value && !value.chars().any(char::is_control)
        };
        if !identity(&normalized.page_node_key)
            || !identity(&normalized.draft_key)
            || !identity(&normalized.title)
            || !identity(&draft.locale)
        {
            return Err(EditorialNormalizationFailureV1::InvalidIdentity);
        }
        let mut required = BTreeSet::new();
        if draft.expected_required_sections.is_empty()
            || draft
                .expected_required_sections
                .iter()
                .any(|role| !canonical_editorial_role(role) || !required.insert(role.as_str()))
        {
            return Err(EditorialNormalizationFailureV1::InvalidSection);
        }
        let mut roles = BTreeSet::new();
        for section in &mut draft.sections {
            if !canonical_editorial_role(&section.role) || !identity(&section.heading) {
                return Err(EditorialNormalizationFailureV1::InvalidSection);
            }
            if !roles.insert(section.role.clone()) {
                return Err(EditorialNormalizationFailureV1::DuplicateRole);
            }
            section.body_markdown = canonical_editorial_newlines(&section.body_markdown);
        }
        let mut blocks_by_role = BTreeMap::new();
        for mut block in std::mem::take(&mut draft.blocks) {
            if !canonical_editorial_role(&block.role) {
                return Err(EditorialNormalizationFailureV1::InvalidSection);
            }
            block.markdown = canonical_editorial_newlines(&block.markdown);
            block.block_type = block_type_for_role(&block.role).to_owned();
            let role = block.role.clone();
            if blocks_by_role.insert(role, block).is_some() {
                return Err(EditorialNormalizationFailureV1::DuplicateRole);
            }
        }
        // Match the existing canonical typed editorial body rule. Never
        // discard arbitrary prose or fill in missing sections from evidence.
        for section in &draft.sections {
            let block = blocks_by_role
                .remove(&section.role)
                .ok_or(EditorialNormalizationFailureV1::InconsistentContent)?;
            if block.heading != section.heading
                || block.markdown != section.body_markdown
                || block.support_refs != section.support_refs
                || block.required != section.required
            {
                return Err(EditorialNormalizationFailureV1::InconsistentContent);
            }
            draft.blocks.push(block);
        }
        if !blocks_by_role.is_empty() || draft.sections.is_empty() {
            return Err(EditorialNormalizationFailureV1::InconsistentContent);
        }
        let sections_body = draft
            .sections
            .iter()
            .map(|section| format!("## {}\n\n{}\n", section.heading, section.body_markdown))
            .collect::<Vec<_>>()
            .join("\n");
        let body = format!("# {}\n\n{}", normalized.title, sections_body);
        if canonical_editorial_newlines(&draft.body_markdown) != body {
            return Err(EditorialNormalizationFailureV1::InconsistentContent);
        }
        draft.body_markdown = body;
        let body_blake3 = primitives::hash::content_hash_v1(&draft.body_markdown);
        Ok(EditorialNormalizedRevisionV1 {
            normalized,
            body_blake3,
            evidence_basis: EditorialContractEvidenceV1::CallerSupplied,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed_schema<T: JsonSchema>() {}

    #[test]
    fn pure_operations_have_real_strict_owner_dto_schema_bounds() {
        typed_schema::<ProceduralRulesInputV1>();
        typed_schema::<StrictEntityMentionV1>();
        typed_schema::<ProceduralRulesOutputV1>();
        typed_schema::<ProceduralRoleV1>();
        typed_schema::<SerpQueryNormalizeInputV1>();
        typed_schema::<SerpQueryNormalizeOutputV1>();
        typed_schema::<SerpNormalizeFailureV1>();
        typed_schema::<OpportunityBuildInputV1>();
        typed_schema::<OpportunityGraphContextV1>();
        typed_schema::<OpportunityBuildOutputV1>();
        typed_schema::<OpportunityBuildFailureV1>();
        typed_schema::<PrepareOpportunityInputFailureV1>();
        typed_schema::<IaBuildInputV1>();
        typed_schema::<IaBuildOutputV1>();
        typed_schema::<LinkPlanInputV1>();
        typed_schema::<LinkPlanOutputV1>();
        typed_schema::<PlanningFailureV1>();
        typed_schema::<EditorialPiiInputV1>();
        typed_schema::<EditorialPiiOutputV1>();
        typed_schema::<EditorialPiiFailureV1>();
        typed_schema::<EditorialContractInputV1>();
        typed_schema::<EditorialContractAssessmentV1>();
        typed_schema::<EditorialContractFailureV1>();
        typed_schema::<EditorialQualityInputV1>();
        typed_schema::<EditorialQualityAssessmentV1>();
        typed_schema::<EditorialQualityFailureV1>();
        typed_schema::<EditorialPageAdmissibilityInputV1>();
        typed_schema::<EditorialPageAdmissibilityOutputV1>();
        typed_schema::<EditorialPageAdmissibilityFailureV1>();
        typed_schema::<EditorialAssemblyInputV1>();
        typed_schema::<EditorialAssemblyOutputV1>();
        typed_schema::<EditorialAssemblyFailureV1>();
        typed_schema::<EditorialDraftInputV1>();
        typed_schema::<EditorialNormalizedRevisionV1>();
        typed_schema::<EditorialNormalizationFailureV1>();
        for contract in [
            ExtractProceduralRules::contract(),
            NormalizeSerpQueries::contract(),
            BuildSeoOpportunities::contract(),
            PrepareOpportunityInput::contract(),
            BuildInformationArchitecture::contract(),
            RecommendInternalLinks::contract(),
            RedactEditorialPii::contract(),
            AssessEditorialContentContract::contract(),
            AssessEditorialDraftQuality::contract(),
            AssessEditorialPageAdmissibility::contract(),
            AssembleEditorialDraft::contract(),
            NormalizeEditorialDraft::contract(),
        ] {
            assert_eq!(contract.owner, OperationOwnerId::from("seo_steps"));
            assert_eq!(contract.idempotency, IdempotencyPolicy::Pure);
            assert!(contract.effects.is_empty());
            assert_eq!(contract.inputs.len(), 1);
            assert_eq!(contract.outputs.len(), 1);
            assert!(contract.fingerprint().is_ok());
        }
        assert_eq!(owner_pure_contracts().unwrap().contracts().count(), 12);
    }

    #[test]
    fn draft_normalization_preserves_content_and_is_idempotent() {
        use seo_domain::content_contract::operations::ContentBlockInput;
        use seo_domain::draft_quality::operations::{DraftQualityInput, DraftSectionInput};

        let mut input = EditorialDraftInputV1 {
            page_node_key: "kitchen".into(),
            draft_key: "draft-1".into(),
            title: "Kitchen warranty".into(),
            meta_description: "Warranty terms".into(),
            draft: DraftQualityInput {
                body_markdown: "# Kitchen warranty\r\n\r\n## Coverage\r\n\r\nFive years\r\n"
                    .into(),
                locale: "en".into(),
                truth_snapshot_ref: "snapshot-1".into(),
                schema_markup_json: String::new(),
                sections: vec![DraftSectionInput {
                    role: "overview".into(),
                    heading: "Coverage".into(),
                    body_markdown: "Five years".into(),
                    support_refs: vec!["source-1".into()],
                    required: true,
                }],
                expected_required_sections: vec!["overview".into()],
                blocks: vec![ContentBlockInput {
                    role: "overview".into(),
                    block_type: "incorrect".into(),
                    heading: "Coverage".into(),
                    markdown: "Five years".into(),
                    support_refs: vec!["source-1".into()],
                    required: true,
                }],
                claims: Vec::new(),
                traceability: Vec::new(),
                verified_support: Vec::new(),
                supported_fragments: Vec::new(),
            },
        };
        let output = NormalizeEditorialDraft::evaluate(&input).unwrap();
        assert_eq!(output.normalized.draft.blocks[0].block_type, "prose");
        assert_eq!(
            output.normalized.draft.body_markdown,
            "# Kitchen warranty\n\n## Coverage\n\nFive years\n"
        );
        assert_eq!(output.normalized.draft.claims, input.draft.claims);
        assert_eq!(
            output.normalized.draft.sections[0].support_refs,
            input.draft.sections[0].support_refs
        );
        assert_eq!(
            NormalizeEditorialDraft::evaluate(&output.normalized).unwrap(),
            output
        );
        input.draft.blocks[0].markdown = "Ten years".into();
        assert_eq!(
            NormalizeEditorialDraft::evaluate(&input),
            Err(EditorialNormalizationFailureV1::InconsistentContent)
        );
        input.draft.blocks[0].markdown = "Five years".into();
        input.draft.body_markdown.push_str("Undeclared content");
        assert_eq!(
            NormalizeEditorialDraft::evaluate(&input),
            Err(EditorialNormalizationFailureV1::InconsistentContent)
        );
    }

    #[test]
    fn draft_assembly_uses_explicit_sections_and_excludes_stale_support() {
        let mut input = EditorialAssemblyInputV1 {
            policy: EditorialQualityPolicyV1::ExistingTypedEditorial,
            brief: EditorialAssemblyBriefV1 {
                page_node_key: "kitchen".into(),
                title: "Kitchen warranty".into(),
                locale: "en".into(),
                target_audience: "Homeowners".into(),
                expertise_goal: "Explain warranty coverage".into(),
                sections: vec![EditorialAssemblySectionV1 {
                    role: "overview".into(),
                    heading: "Coverage".into(),
                    required: true,
                }],
                required_link_targets: Vec::new(),
            },
            support: vec![
                seo_domain::draft_quality::operations::VerifiedSupportInput {
                    support_ref: "source-1".into(),
                    fragment_text: "Five years".into(),
                    role_type: "warranty".into(),
                    freshness_class: "fresh".into(),
                    source_url: "https://example.test/warranty".into(),
                },
            ],
        };
        let output = AssembleEditorialDraft::evaluate(&input).unwrap();
        assert_eq!(output.status, EditorialAssemblyStatusV1::PlanPrepared);
        assert_eq!(output.blocks.len(), 1);
        assert_eq!(output.blocks[0].candidate_support_refs, vec!["source-1"]);
        assert_eq!(
            output.evidence_basis,
            EditorialContractEvidenceV1::CallerSupplied
        );
        input.support[0].freshness_class = "stale".into();
        let output = AssembleEditorialDraft::evaluate(&input).unwrap();
        assert_eq!(
            output.status,
            EditorialAssemblyStatusV1::MissingRequiredSupport
        );
        assert_eq!(output.missing_required_roles, vec!["overview"]);
        assert_eq!(output.excluded_support_refs, vec!["source-1"]);
        assert!(output.candidate_support.is_empty());
        input.support.push(input.support[0].clone());
        assert_eq!(
            AssembleEditorialDraft::evaluate(&input),
            Err(EditorialAssemblyFailureV1::InvalidSupportIdentity)
        );
    }

    #[test]
    fn page_admissibility_respects_policy_and_untrusted_assessments() {
        let mut input = EditorialPageAdmissibilityInputV1 {
            page_node_key: "kitchen".into(),
            revision_id: "revision-1".into(),
            lifecycle: EditorialPageLifecycleV1::Planned,
            canonical_slug: "kitchen".into(),
            canonical_url_path: "/kitchen/".into(),
            required_roles: vec!["overview".into()],
            support: vec![
                seo_domain::draft_quality::operations::VerifiedSupportInput {
                    support_ref: "source-1".into(),
                    fragment_text: "Five years".into(),
                    role_type: "warranty".into(),
                    freshness_class: "fresh".into(),
                    source_url: "https://example.test/warranty".into(),
                },
            ],
            gaps: Vec::new(),
            contract_assessment: EditorialContractAssessmentV1 {
                status: EditorialContractStatusV1::StructurallyConsistent,
                evidence_basis: EditorialContractEvidenceV1::CallerSupplied,
                missing_required_roles: Vec::new(),
                violations: Vec::new(),
            },
            quality_assessment: EditorialQualityAssessmentV1 {
                policy: EditorialQualityPolicyV1::ExistingTypedEditorial,
                status: EditorialQualityStatusV1::ConditionallyConsistent,
                evidence_basis: EditorialContractEvidenceV1::CallerSupplied,
                supported_claims: 1,
                unsupported_claims: 0,
                diagnostics: Vec::new(),
            },
        };
        let output = AssessEditorialPageAdmissibility::evaluate(&input).unwrap();
        assert_eq!(
            output.status,
            EditorialPageAdmissibilityStatusV1::ConditionallyEligible
        );
        assert_eq!(
            output.evidence_basis,
            EditorialContractEvidenceV1::CallerSupplied
        );
        input.support[0].freshness_class = "stale".into();
        let output = AssessEditorialPageAdmissibility::evaluate(&input).unwrap();
        assert_eq!(output.status, EditorialPageAdmissibilityStatusV1::Blocked);
        assert!(matches!(
            &output.issues[0],
            EditorialPageAdmissibilityIssueV1::PagePolicyBlocked { detail }
                if detail.contains("page_missing_verified_support")
        ));
        input.lifecycle = EditorialPageLifecycleV1::Deprecated;
        assert_eq!(
            AssessEditorialPageAdmissibility::evaluate(&input)
                .unwrap()
                .status,
            EditorialPageAdmissibilityStatusV1::Retired
        );
        input.quality_assessment.unsupported_claims = 1;
        assert_eq!(
            AssessEditorialPageAdmissibility::evaluate(&input),
            Err(EditorialPageAdmissibilityFailureV1::InconsistentAssessment)
        );
    }

    #[test]
    fn editorial_quality_is_conditional_and_retains_domain_diagnostics() {
        let mut input = EditorialQualityInputV1 {
            policy: EditorialQualityPolicyV1::ExistingTypedEditorial,
            draft: seo_domain::draft_quality::operations::DraftQualityInput {
                body_markdown: String::new(),
                locale: "en".into(),
                truth_snapshot_ref: String::new(),
                schema_markup_json: String::new(),
                sections: Vec::new(),
                expected_required_sections: vec!["warranty".into()],
                blocks: Vec::new(),
                claims: Vec::new(),
                traceability: Vec::new(),
                verified_support: Vec::new(),
                supported_fragments: Vec::new(),
            },
        };
        let result = AssessEditorialDraftQuality::evaluate(&input).unwrap();
        assert_eq!(result.status, EditorialQualityStatusV1::NeedsRevision);
        assert_eq!(
            result.evidence_basis,
            EditorialContractEvidenceV1::CallerSupplied
        );
        assert!(result
            .diagnostics
            .iter()
            .any(|d| d.code == "missing_required_sections"));
        assert!(result
            .diagnostics
            .iter()
            .any(|d| d.code == "missing_claim_ledger"));
        input.draft.expected_required_sections.clear();
        assert_eq!(
            AssessEditorialDraftQuality::evaluate(&input),
            Err(EditorialQualityFailureV1::InvalidBrief)
        );
    }

    #[test]
    fn editorial_contract_uses_explicit_brief_and_never_authenticates_evidence() {
        use seo_domain::content_contract::operations::{
            ContentBlockInput, ContentContractInput, EvidenceInput,
        };

        let evidence = EvidenceInput {
            validation_verdict: "supported".into(),
            traceability_label: "verified_fact".into(),
            support_refs: vec!["source-ref".into()],
        };
        let mut input = EditorialContractInputV1 {
            required_roles: vec!["warranty".into()],
            content: ContentContractInput {
                blocks: vec![ContentBlockInput {
                    role: "warranty".into(),
                    block_type: "prose".into(),
                    heading: "Kitchen warranty".into(),
                    markdown: "Five years".into(),
                    required: false,
                    support_refs: vec!["source-ref".into()],
                }],
                claims: vec![evidence.clone()],
                traceability: vec![evidence],
                links: Vec::new(),
                publish_links: None,
            },
        };
        let output = AssessEditorialContentContract::evaluate(&input).unwrap();
        assert_eq!(
            output.status,
            EditorialContractStatusV1::StructurallyConsistent
        );
        assert_eq!(
            output.evidence_basis,
            EditorialContractEvidenceV1::CallerSupplied
        );
        input.content.traceability.clear();
        let output = AssessEditorialContentContract::evaluate(&input).unwrap();
        assert_eq!(output.status, EditorialContractStatusV1::NeedsRevision);
        assert!(output
            .violations
            .iter()
            .any(|violation| violation.code == "unmatched_factual_support_ref"));
        input.required_roles.push("installation".into());
        let output = AssessEditorialContentContract::evaluate(&input).unwrap();
        assert_eq!(output.missing_required_roles, vec!["installation"]);
        input.required_roles.push("warranty".into());
        assert_eq!(
            AssessEditorialContentContract::evaluate(&input),
            Err(EditorialContractFailureV1::InvalidBrief)
        );
    }

    #[test]
    fn pii_redaction_is_independent_bounded_and_not_a_privacy_certificate() {
        let input = EditorialPiiInputV1 {
            text: "Kitchen warranty: 5 years. Email demo@example.test; passport no AB123456."
                .into(),
        };
        let output = RedactEditorialPii::evaluate(&input).unwrap();
        assert!(output.changed);
        assert!(output.text.contains("Kitchen warranty: 5 years."));
        assert!(output.text.contains("[redacted:email]"));
        assert!(output.text.contains("[redacted:passport]"));
        assert!(!output.text.contains("AB123456"));
        assert_eq!(
            output.coverage,
            EditorialPiiCoverageV1::EmailPhoneAndLabeledPassportPatterns
        );
        let again = RedactEditorialPii::evaluate(&EditorialPiiInputV1 {
            text: output.text.clone(),
        })
        .unwrap();
        assert!(!again.changed);
        assert_eq!(again.text, output.text);
        let empty = RedactEditorialPii::evaluate(&EditorialPiiInputV1 {
            text: String::new(),
        })
        .unwrap();
        assert!(!empty.changed);
        assert_eq!(
            RedactEditorialPii::evaluate(&EditorialPiiInputV1 {
                text: "x".repeat(MAX_EDITORIAL_PII_TEXT_BYTES + 1),
            }),
            Err(EditorialPiiFailureV1::InputTooLarge)
        );
    }

    #[test]
    fn planning_uses_explicit_scope_and_recommends_only_candidate_links() {
        let input = IaBuildInputV1 {
            scope: PlanningScopeV1 {
                market: "alegria-site".into(),
                locale: "ru-RU".into(),
                country_code: "ES".into(),
                visa_type: "tourist".into(),
                applicant_profile: "standard".into(),
                raw_scope_tuple: None,
                scope_signature: None,
            },
            keyword_clusters: Vec::new(),
        };
        let tree = BuildInformationArchitecture::evaluate(&input).unwrap();
        assert_eq!(tree.page_nodes.len(), 2);
        assert!(tree.cannibalization_conflicts.is_empty());
        assert_eq!(
            tree,
            BuildInformationArchitecture::evaluate(&input).unwrap()
        );
        let mut link_input = LinkPlanInputV1 {
            tree,
            max_optional_per_page: 2,
            topics_by_cluster: BTreeMap::new(),
        };
        let links = RecommendInternalLinks::evaluate(&link_input).unwrap();
        assert_eq!(links.links.len(), 2);
        assert!(links
            .links
            .iter()
            .all(|l| l.required && l.status == "candidate"));
        link_input.tree.page_nodes.reverse();
        assert_eq!(
            links,
            RecommendInternalLinks::evaluate(&link_input).unwrap()
        );
        link_input.tree.page_nodes[0].scope_signature = "foreign".into();
        assert!(RecommendInternalLinks::evaluate(&link_input)
            .unwrap()
            .links
            .is_empty());
        link_input.max_optional_per_page = 0;
        assert!(matches!(
            RecommendInternalLinks::evaluate(&link_input),
            Err(PlanningFailureV1::InvalidBudget)
        ));
        let mut invalid = input;
        invalid.scope.scope_signature = Some("forged".into());
        assert!(matches!(
            BuildInformationArchitecture::evaluate(&invalid),
            Err(PlanningFailureV1::InvalidScope)
        ));
    }

    #[test]
    fn independently_extracts_rules_from_typed_mentions() {
        let output = ExtractProceduralRules::evaluate(&ProceduralRulesInputV1 {
            section_id: "section".into(),
            raw_text: "unverified context".into(),
            mentions: vec![StrictEntityMentionV1 {
                raw_text: "80 EUR".into(),
                entity_type: "fee".into(),
                has_numeric: true,
                is_central: true,
                confidence: 0.9,
            }],
        })
        .unwrap();
        assert_eq!(output.rules.len(), 1);
        assert_eq!(output.rules[0].rule_key, "consular_fee");
        assert_eq!(output.rules[0].role_type, ProceduralRoleV1::MustPay);
        assert_eq!(output.rules[0].numeric_tokens, vec!["80 EUR"]);
    }

    #[test]
    fn independent_serp_normalizer_refuses_invalid_scope_and_empty_run() {
        let input = SerpQueryNormalizeInputV1 {
            run_id: "run".into(),
            query_batch_key: None,
            scope: None,
            queries: vec![" price  of visa ".into(), "price of visa".into()],
        };
        let output = NormalizeSerpQueries::evaluate(&input).unwrap();
        // The existing owner algorithm trims and lowercases, but does not
        // collapse internal repeated whitespace. Preserve that exact rule.
        assert_eq!(output.normalized_query_count, 2);
        assert_eq!(output.serp_patterns[0].query, "price  of visa");
        assert_eq!(output.serp_patterns[1].query, "price of visa");
        assert_eq!(output.serp_patterns[0].dominant_intent, "commercial");
        assert_eq!(NormalizeSerpQueries::evaluate(&input).unwrap(), output);

        let missing = SerpQueryNormalizeInputV1 {
            run_id: " ".into(),
            ..input.clone()
        };
        assert_eq!(
            NormalizeSerpQueries::evaluate(&missing),
            Err(SerpNormalizeFailureV1::MissingRunId)
        );

        let invalid = SerpQueryNormalizeInputV1 {
            scope: Some(PlanningScopeV1 {
                market: "alegria-site".into(),
                locale: "ru-RU".into(),
                country_code: "ES".into(),
                visa_type: "tourist".into(),
                applicant_profile: "standard".into(),
                raw_scope_tuple: Some("forged".into()),
                scope_signature: None,
            }),
            ..input
        };
        assert_eq!(
            NormalizeSerpQueries::evaluate(&invalid),
            Err(SerpNormalizeFailureV1::InvalidScope)
        );
    }

    #[test]
    fn normalized_serp_bridge_preserves_scope_and_rejects_forged_patterns() {
        let normalized = NormalizeSerpQueries::evaluate(&SerpQueryNormalizeInputV1 {
            run_id: "bridge-run".into(),
            query_batch_key: None,
            scope: None,
            queries: vec!["visa fee".into(), "visa fee".into(), "visa".into()],
        })
        .unwrap();
        let prepared = PrepareOpportunityInput::evaluate(&normalized).unwrap();
        assert_eq!(prepared.serp_patterns, normalized.serp_patterns);
        assert!(prepared.scope.is_none() && prepared.graph_context.is_none());
        let opportunities = BuildSeoOpportunities::evaluate(&prepared).unwrap();
        assert_eq!(opportunities.keyword_clusters.len(), 2);
        assert!(opportunities.keyword_clusters.iter().all(|cluster| {
            cluster.scope_signature == normalized.scope_signature
                && cluster.triple_refs.is_empty()
                && cluster.support_refs.is_empty()
        }));
        let mut wrong_count = normalized.clone();
        wrong_count.normalized_query_count += 1;
        assert!(matches!(
            PrepareOpportunityInput::evaluate(&wrong_count),
            Err(PrepareOpportunityInputFailureV1::CountMismatch)
        ));
        let mut wrong_scope = normalized.clone();
        wrong_scope.serp_patterns[0].scope_signature = "other".into();
        assert!(matches!(
            PrepareOpportunityInput::evaluate(&wrong_scope),
            Err(PrepareOpportunityInputFailureV1::InvalidPattern)
        ));
        let mut wrong_score = normalized.clone();
        wrong_score.serp_patterns[0].reliability_score = f64::NAN;
        assert!(matches!(
            PrepareOpportunityInput::evaluate(&wrong_score),
            Err(PrepareOpportunityInputFailureV1::InvalidPattern)
        ));
        let mut duplicate = normalized;
        duplicate.serp_patterns[1] = duplicate.serp_patterns[0].clone();
        assert!(matches!(
            PrepareOpportunityInput::evaluate(&duplicate),
            Err(PrepareOpportunityInputFailureV1::InvalidPattern)
        ));
    }

    #[test]
    fn opportunity_builder_uses_only_typed_serp_and_graph_signals() {
        let input = OpportunityBuildInputV1 {
            scope: None,
            serp_patterns: vec![NormalizedSerpPatternV1 {
                serp_pattern_key: "pattern".into(),
                query_batch_key: "batch".into(),
                scope_signature: "scope".into(),
                query: "spain visa refusal guide".into(),
                pattern_type: "query_intent".into(),
                dominant_intent: "informational".into(),
                reliability_score: 0.72,
                evidence_ref: "batch".into(),
                status: "active".into(),
            }],
            graph_context: Some(OpportunityGraphContextV1 {
                scope_signature: "scope".into(),
                topic_signals: vec![OpportunityTopicSignalV1 {
                    topic_key: "spain visa refusal guide".into(),
                    support_refs: vec!["section://1".into()],
                    graph_confidence: 0.86,
                }],
                triple_signals: vec![OpportunityTripleSignalV1 {
                    triple_id: "truth-triple".into(),
                    object_key: "topic:spain visa refusal guide".into(),
                }],
                coverage_signals: vec![OpportunityCoverageSignalV1 {
                    page_node_key: "page".into(),
                    missing_topic_keys: vec!["missing-topic".into()],
                    graph_confidence: 0.5,
                }],
                page_scopes: vec![OpportunityPageScopeV1 {
                    page_node_key: "page".into(),
                    scope_signature: "scope".into(),
                }],
            }),
        };
        let output = BuildSeoOpportunities::evaluate(&input).unwrap();
        assert_eq!(output.keyword_clusters.len(), 1);
        assert_eq!(
            output.keyword_clusters[0].reason_code,
            "graph_topic_family_merge"
        );
        assert_eq!(output.keyword_clusters[0].triple_refs, vec!["truth-triple"]);
        assert_eq!(output.content_gaps.len(), 1);
        assert_eq!(output.content_gaps[0].missing_topic, "missing-topic");
        assert_eq!(BuildSeoOpportunities::evaluate(&input).unwrap(), output);

        let invalid = OpportunityBuildInputV1 {
            scope: Some(PlanningScopeV1 {
                market: "alegria-site".into(),
                locale: "ru-RU".into(),
                country_code: "ES".into(),
                visa_type: "tourist".into(),
                applicant_profile: "standard".into(),
                raw_scope_tuple: Some("forged".into()),
                scope_signature: None,
            }),
            ..input
        };
        assert_eq!(
            BuildSeoOpportunities::evaluate(&invalid),
            Err(OpportunityBuildFailureV1::InvalidScope)
        );
    }
}
