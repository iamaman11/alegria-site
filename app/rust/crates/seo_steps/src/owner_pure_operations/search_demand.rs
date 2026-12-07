//! SERP query normalization and opportunity decisions; no provider or storage I/O.

use std::collections::BTreeSet;
use std::error::Error;
use std::fmt;

use contracts::generated::alegria::temporal::v1::{
    ContentGapState, GraphPlanningContextState, GraphPlanningCoverageSignalState,
    GraphPlanningTopicSignalState, GraphPlanningTripleSignalState, KeywordClusterState,
    OpportunityBuildInputPayload, PageNodeState, SerpNormalizeInputPayload, SerpPatternState,
};
use editorial_core::owner_pure_operations::pure_contract;
use operation_protocol::{Operation, OperationContract, OwnerPureOperation};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{opportunity_build_step, serp_normalize_step};

// PL-02: SERP query normalization is an independent pure algorithm. It does
// not read the Google API or infer that a SERP result was fetched or verified.
pub use planning_contracts::{PlanningScopeV1, TopicPlanningScopeV1, VisaPlanningScopeV1};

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
        let signature = planning_contracts::scope::planning_signature(input.scope.as_ref())
            .map_err(|_| SerpNormalizeFailureV1::InvalidScope)?;
        let result = serp_normalize_step::execute_scoped(
            &SerpNormalizeInputPayload {
                run_id: input.run_id.clone(),
                query_batch_key: input.query_batch_key.clone().unwrap_or_default(),
                scope: None,
                queries: input.queries.clone(),
            },
            signature,
        );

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
        // A prepared batch already carries its scope. Absence of the
        // optional full scope must not disable validation of that identity.
        let signature = match &input.scope {
            Some(scope) => scope.signature(),
            None => match input.serp_patterns.first() {
                Some(pattern) => Ok(pattern.scope_signature.clone()),
                None => match &input.graph_context {
                    Some(context) => Ok(context.scope_signature.clone()),
                    None => planning_contracts::scope::planning_signature(None),
                },
            },
        }
        .map_err(|_| OpportunityBuildFailureV1::InvalidScope)?;
        if signature.trim().is_empty()
            || input.serp_patterns.iter().any(|pattern| {
                pattern.scope_signature != signature
                    || !(0.0..=1.0).contains(&pattern.reliability_score)
            })
            || input.graph_context.as_ref().is_some_and(|context| {
                context.scope_signature != signature
                    || context
                        .page_scopes
                        .iter()
                        .any(|page| page.scope_signature != signature)
                    || context
                        .topic_signals
                        .iter()
                        .any(|signal| !(0.0..=1.0).contains(&signal.graph_confidence))
                    || context
                        .coverage_signals
                        .iter()
                        .any(|signal| !(0.0..=1.0).contains(&signal.graph_confidence))
            })
        {
            return Err(OpportunityBuildFailureV1::InvalidScope);
        }
        let output = opportunity_build_step::execute_scoped(
            &OpportunityBuildInputPayload {
                run_id: String::new(), // not read by this pure decision
                scope: None,
                serp_patterns: input
                    .serp_patterns
                    .iter()
                    .map(SerpPatternState::from)
                    .collect(),
                graph_context: input
                    .graph_context
                    .as_ref()
                    .map(GraphPlanningContextState::from),
            },
            signature,
        );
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
