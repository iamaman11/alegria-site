//! Shared planning wire types for independent pure and PostgreSQL owners.
//! No provider, database, workflow runtime, or SEO application dependency.
//! Protobuf conversions retain the existing transport identities exactly.
pub mod author;
pub mod global_reconcile;
pub mod link_wire;
pub mod monitoring;
pub mod operation_owner_schema_json;
pub mod page_route;
pub mod reconcile;
pub mod scope;
pub mod site_architecture;
pub mod site_identity;
pub mod site_inventory;
pub mod site_plan_read;
pub mod site_plan_upload;
pub mod site_project;
pub mod site_state;

use std::collections::{BTreeMap, BTreeSet};

use contracts::generated::alegria::temporal::v1::{
    KeywordClusterState, PageNodeState, SeoScopePayload,
};
use operation_protocol::{
    ArtifactSchema, EffectId, IdempotencyPolicy, Operation, OperationContract, OperationRef,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Validate a newly authored public path and derive its canonical final segment.
/// Unicode is allowed; URI delimiters, encoded segments, dot segments, whitespace,
/// controls and opaque technical slugs are not. Existing published paths are read
/// separately so historical URLs are not silently rewritten.
pub(crate) fn authored_url_slug(path: &str) -> Option<&str> {
    if path == "/" {
        return Some("home");
    }
    if path.len() > 512
        || !path.starts_with('/')
        || path.contains("//")
        || path.contains(['?', '#', '\\', '%'])
        || path.chars().any(|c| c.is_control() || c.is_whitespace())
        || path
            .trim_matches('/')
            .split('/')
            .any(|part| part.is_empty() || matches!(part, "." | ".."))
    {
        return None;
    }
    let segment = path.trim_end_matches('/').rsplit('/').next()?;
    if segment.is_empty()
        || segment.len() > 128
        || planning_domain::identity::is_opaque_topic_identifier(segment)
    {
        return None;
    }
    Some(segment)
}

/// A single planning scope with mutually exclusive subject shapes.
/// Visa payloads retain their exact historical field names. A topic scope
/// cannot contain visa fields, even as empty placeholders.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum PlanningScopeV1 {
    Visa(VisaPlanningScopeV1),
    Topic(TopicPlanningScopeV1),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VisaPlanningScopeV1 {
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

impl From<&VisaPlanningScopeV1> for SeoScopePayload {
    fn from(scope: &VisaPlanningScopeV1) -> Self {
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TopicPlanningScopeV1 {
    pub market: String,
    pub locale: String,
    pub site_key: String,
    pub topic_key: String,
    #[serde(default)]
    pub raw_scope_tuple: Option<String>,
    #[serde(default)]
    pub scope_signature: Option<String>,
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

impl OpportunityKeywordClusterV1 {
    pub fn valid_for(&self, scope: &str) -> bool {
        let identity = |value: &str| {
            !value.is_empty() && value.trim() == value && !value.chars().any(char::is_control)
        };
        self.scope_signature == scope
            && identity(scope)
            && identity(&self.cluster_key)
            && identity(&self.seed_keyword)
            && identity(&self.dominant_intent)
            && (1..=i32::MAX as u32).contains(&self.cluster_version)
            && (0.0..=1.0).contains(&self.graph_confidence)
            && matches!(
                self.status.as_str(),
                "candidate" | "accepted" | "rejected" | "deprecated"
            )
    }

    pub fn same_identity(&self, other: &Self) -> bool {
        self.cluster_key == other.cluster_key
            && self.scope_signature == other.scope_signature
            && self.seed_keyword == other.seed_keyword
            && self.cluster_version == other.cluster_version
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IaBuildOutputV1 {
    /// Explicit candidate inventory. An authored tree can have no search demand.
    #[serde(default)]
    pub keyword_clusters: Vec<OpportunityKeywordClusterV1>,
    pub page_nodes: Vec<PlannedPageV1>,
    pub page_blueprints: Vec<PlannedBlueprintV1>,
    pub cannibalization_conflicts: Vec<PlanningConflictV1>,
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteSnapshotV1 {
    pub scope: PlanningScopeV1,
    pub tree: IaBuildOutputV1,
    pub links: LinkPlanOutputV1,
    /// Exact public identities in the observed current snapshot.
    pub published_page_keys: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteReconcileInputV1 {
    pub tree: IaBuildOutputV1,
    pub links: LinkPlanOutputV1,
    pub current: SiteSnapshotV1,
}

/// The change set carries the original snapshot and desired input so that a
/// later authoritative writer can re-read the database and recompute it.
/// A caller-provided snapshot is not a trusted revision fence by itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteChangesV1 {
    pub source: SiteReconcileInputV1,
    pub tree: IaBuildOutputV1,
    pub links: LinkPlanOutputV1,
    pub retired_page_keys: Vec<String>,
    pub orphan_page_keys: Vec<String>,
    pub conflict_keys: Vec<String>,
}

fn schema(id: &str) -> ArtifactSchema {
    ArtifactSchema {
        id: id.into(),
        revision: 1,
    }
}

/// Independent effect; the writer must re-read and compare the actual
/// canonical snapshot under its transaction fence. A pure change set does
/// not confer write authority, and may be supplied independently.
pub struct CommitSitePlan;

pub const SITE_PLAN_COMMIT_EFFECT_V1: &str = "postgres.site_plan.commit";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SitePlanReceiptV1 {
    pub receipt_id: String,
    pub scope_signature: String,
    pub changes_sha256: String,
    pub page_count: u32,
    pub link_count: u32,
    pub retired_page_count: u32,
    /// Suppressed IA candidates have no canonical page row and cannot be
    /// inserted into the FK-backed conflict table. Retain their diagnostics.
    pub diagnostic_conflict_keys: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SitePlanCommitFailureV1 {
    InvalidChanges,
    StaleSnapshot,
    ScopeDenied,
    UrlConflict,
    PublishedIdentityChanged,
    PersistenceUnavailable,
}

impl operation_protocol::OwnerFailureSchema for SitePlanCommitFailureV1 {
    const SCHEMA_ID: &'static str = "planning.site_plan_commit_failure";
    const SCHEMA_REVISION: u32 = 1;
}

impl operation_protocol::owner_failure_diagnostic::PublicOwnerFailure for SitePlanCommitFailureV1 {
    fn public_code(&self) -> &'static str {
        match self {
            Self::InvalidChanges => "planning.site_plan.commit.invalid_changes",
            Self::StaleSnapshot => "planning.site_plan.commit.stale_snapshot",
            Self::ScopeDenied => "planning.site_plan.commit.scope_denied",
            Self::UrlConflict => "planning.site_plan.commit.url_conflict",
            Self::PublishedIdentityChanged => {
                "planning.site_plan.commit.published_identity_changed"
            }
            Self::PersistenceUnavailable => "planning.site_plan.commit.persistence_unavailable",
        }
    }
}

impl std::fmt::Display for SitePlanCommitFailureV1 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "planning.site_plan.commit: {self:?}")
    }
}

impl std::error::Error for SitePlanCommitFailureV1 {}

impl Operation for CommitSitePlan {
    type Input = SiteChangesV1;
    type Output = SitePlanReceiptV1;
    type Failure = SitePlanCommitFailureV1;

    fn contract() -> OperationContract {
        OperationContract {
            reference: OperationRef {
                id: "planning.site_plan.commit".into(),
                revision: 1,
            },
            owner: "postgres_store".into(),
            inputs: BTreeMap::from([("changes".into(), schema("planning.site_changes"))]),
            outputs: BTreeMap::from([("receipt".into(), schema("planning.plan_receipt"))]),
            invalidates: BTreeSet::new(),
            effects: BTreeSet::from([EffectId::from(SITE_PLAN_COMMIT_EFFECT_V1)]),
            idempotency: IdempotencyPolicy::AtMostOnce,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commit_is_an_independent_single_effect_with_exact_ports() {
        let contract = CommitSitePlan::contract();
        assert_eq!(contract.owner.0, "postgres_store");
        assert_eq!(contract.idempotency, IdempotencyPolicy::AtMostOnce);
        assert_eq!(
            contract.inputs,
            BTreeMap::from([("changes".into(), schema("planning.site_changes"))])
        );
        assert_eq!(
            contract.outputs,
            BTreeMap::from([("receipt".into(), schema("planning.plan_receipt"))])
        );
        assert_eq!(
            contract.effects,
            BTreeSet::from([EffectId::from(SITE_PLAN_COMMIT_EFFECT_V1)])
        );
    }

    #[test]
    fn scope_wire_conversion_keeps_explicit_identity_and_optional_fields() {
        let scope = PlanningScopeV1::Visa(VisaPlanningScopeV1 {
            market: "alegria-site".into(),
            locale: "ru-RU".into(),
            country_code: "ES".into(),
            visa_type: "tourist".into(),
            applicant_profile: "standard".into(),
            raw_scope_tuple: None,
            scope_signature: Some("exact-scope".into()),
        });
        let wire = scope.visa_payload().unwrap();
        assert!(wire.raw_scope_tuple.is_empty());
        assert_eq!(wire.scope_signature, "exact-scope");
        assert_eq!(wire.country_code, "ES");
    }
}
