//! Candidate information architecture and internal link recommendations.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt;

use contracts::generated::alegria::temporal::v1::KeywordClusterState;
use editorial_core::owner_pure_operations::pure_contract;
use operation_protocol::{Operation, OperationContract, OwnerPureOperation};
use planning_contracts::PlanningScopeV1;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::search_demand::OpportunityKeywordClusterV1;

// PL-04 and PL-05 expose the actual existing planning algorithms. These
// are candidate decisions, not verified support, publication, or graph writes.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IaBuildInputV1 {
    pub scope: PlanningScopeV1,
    pub keyword_clusters: Vec<OpportunityKeywordClusterV1>,
}

pub use planning_contracts::{
    IaBuildOutputV1, PlannedBlueprintV1, PlannedPageV1, PlanningConflictV1,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "code", rename_all = "snake_case", deny_unknown_fields)]
pub enum PlanningFailureV1 {
    InvalidScope,
    InvalidCluster,
    InvalidPage,
    InvalidBudget,
}

impl operation_protocol::OwnerFailureSchema for PlanningFailureV1 {
    const SCHEMA_ID: &'static str = "planning.failure";
    const SCHEMA_REVISION: u32 = 1;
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
        let scope = input
            .scope
            .normalized()
            .map_err(|_| PlanningFailureV1::InvalidScope)?;
        let signature = scope
            .signature()
            .map_err(|_| PlanningFailureV1::InvalidScope)?;
        if input.keyword_clusters.len() > MAX_PLANNING_PAGES - 2 {
            return Err(PlanningFailureV1::InvalidBudget);
        }
        let mut keys = BTreeSet::new();
        let mut natural_keys = BTreeSet::new();
        let mut clusters = Vec::new();
        for cluster in &input.keyword_clusters {
            if cluster.scope_signature != signature {
                return Err(PlanningFailureV1::InvalidScope);
            }
            if !cluster.valid_for(&signature)
                || !keys.insert(cluster.cluster_key.as_str())
                || !natural_keys.insert((cluster.seed_keyword.as_str(), cluster.cluster_version))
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
        let wire = contracts::generated::alegria::temporal::v1::IaBuildInputPayload {
            keyword_clusters: clusters,
            verified_support: Vec::new(),
            ..Default::default()
        };
        let output = match &scope {
            PlanningScopeV1::Visa(visa) => crate::ia_build_step::execute(
                &contracts::generated::alegria::temporal::v1::IaBuildInputPayload {
                    scope: Some(visa.into()),
                    ..wire
                },
            ),
            PlanningScopeV1::Topic(topic) => {
                crate::ia_build_step::execute_topic(&wire, topic, signature)
            }
        }
        .map_err(|_| PlanningFailureV1::InvalidScope)?;
        let mut keyword_clusters = input.keyword_clusters.clone();
        keyword_clusters.sort_by(|a, b| a.cluster_key.cmp(&b.cluster_key));
        Ok(IaBuildOutputV1 {
            keyword_clusters,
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

pub use planning_contracts::{LinkPlanOutputV1, PlannedLinkV1};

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

pub mod graph_links;
