//! Independent, planning-only reconciliation. The current snapshot is an
//! explicit input, not a database read or an authorization to publish.
use std::collections::{BTreeMap, BTreeSet};

use contracts::generated::alegria::temporal::v1::{
    CannibalizationConflictState, GlobalSiteReconcileInputPayload, GraphPlanningContextState,
    IaBuildOutputPayload, LinkRecommendOutputPayload, LinkRecommendationState, PageBlueprintState,
    PageNodeState, SeoScopePayload,
};
use operation_protocol::{
    ArtifactSchema, EffectId, IdempotencyPolicy, Operation, OperationContract, OperationRef,
    OwnerPureOperation,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::owner_pure_operations::{
    IaBuildOutputV1, LinkPlanOutputV1, PlannedLinkV1, PlannedPageV1, PlanningScopeV1,
};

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SiteReconcileFailureV1 {
    InvalidScope,
    InvalidTree,
    InvalidLinks,
    InvalidSnapshot,
    PublishedIdentityChanged,
    ReconcileRejected,
}

impl std::fmt::Display for SiteReconcileFailureV1 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "planning.site_reconcile: {self:?}")
    }
}

impl std::error::Error for SiteReconcileFailureV1 {}

pub struct ReconcileSite;

fn schema(id: &str) -> ArtifactSchema {
    ArtifactSchema {
        id: id.into(),
        revision: 1,
    }
}

impl Operation for ReconcileSite {
    type Input = SiteReconcileInputV1;
    type Output = SiteChangesV1;
    type Failure = SiteReconcileFailureV1;

    fn contract() -> OperationContract {
        let mut contract = editorial_core::owner_pure_operations::pure_contract(
            "planning.site_reconcile",
            "planning.site_tree",
            "planning.site_changes",
        );
        contract.inputs = BTreeMap::from([
            ("tree".into(), schema("planning.site_tree")),
            ("links".into(), schema("planning.link_plan")),
            ("current".into(), schema("planning.site_snapshot")),
        ]);
        contract.outputs = BTreeMap::from([("changes".into(), schema("planning.site_changes"))]);
        contract
    }
}

fn identity(value: &str) -> bool {
    !value.is_empty() && value.trim() == value && !value.chars().any(char::is_control)
}

fn validate_tree(tree: &IaBuildOutputV1, scope: &str) -> Result<(), SiteReconcileFailureV1> {
    let mut keys = BTreeSet::new();
    let mut paths = BTreeSet::new();
    let mut blueprints = BTreeSet::new();
    for blueprint in &tree.page_blueprints {
        if !identity(&blueprint.blueprint_key)
            || !blueprints.insert(blueprint.blueprint_key.as_str())
        {
            return Err(SiteReconcileFailureV1::InvalidTree);
        }
    }
    for page in &tree.page_nodes {
        if page.scope_signature != scope
            || !identity(&page.page_node_key)
            || !identity(&page.canonical_slug)
            || !identity(&page.canonical_url_path)
            || !page.canonical_url_path.starts_with('/')
            || page.canonical_url_path.starts_with("//")
            || page.canonical_url_path.contains(['?', '#', '\\'])
            || !keys.insert(page.page_node_key.as_str())
            || !paths.insert(page.canonical_url_path.as_str())
            || (!page.blueprint_key.is_empty() && !blueprints.contains(page.blueprint_key.as_str()))
            || !matches!(
                page.lifecycle_state.as_str(),
                "candidate"
                    | "planned"
                    | "blocked"
                    | "draft_ready"
                    | "review_required"
                    | "approved"
                    | "published"
                    | "deprecated"
                    | "stale"
                    | "needs_rebuild"
            )
        {
            return Err(SiteReconcileFailureV1::InvalidTree);
        }
    }
    let parents: BTreeMap<_, _> = tree
        .page_nodes
        .iter()
        .map(|page| {
            (
                page.page_node_key.as_str(),
                page.parent_page_node_key.as_str(),
            )
        })
        .collect();
    for mut key in parents.keys().copied() {
        let mut visited = BTreeSet::new();
        while !key.is_empty() {
            if !visited.insert(key) {
                return Err(SiteReconcileFailureV1::InvalidTree);
            }
            key = parents
                .get(key)
                .copied()
                .ok_or(SiteReconcileFailureV1::InvalidTree)?;
        }
    }
    let mut conflicts = BTreeSet::new();
    for conflict in &tree.cannibalization_conflicts {
        if conflict.scope_signature != scope
            || !identity(&conflict.conflict_key)
            || !conflicts.insert(conflict.conflict_key.as_str())
            // IA records suppressed duplicate candidates as diagnostics;
            // the rejected candidate need not have a persisted page node.
            || !identity(&conflict.page_key_a)
            || !identity(&conflict.page_key_b)
            || (!keys.contains(conflict.page_key_a.as_str())
                && !keys.contains(conflict.page_key_b.as_str()))
        {
            return Err(SiteReconcileFailureV1::InvalidTree);
        }
    }
    Ok(())
}

fn validate_links(
    links: &LinkPlanOutputV1,
    tree: &IaBuildOutputV1,
    scope: &str,
) -> Result<(), SiteReconcileFailureV1> {
    let pages: BTreeSet<_> = tree
        .page_nodes
        .iter()
        .map(|page| page.page_node_key.as_str())
        .collect();
    let mut keys = BTreeSet::new();
    for link in &links.links {
        if link.scope_signature != scope
            || !identity(&link.key)
            || !keys.insert(link.key.as_str())
            || !pages.contains(link.source_key.as_str())
            || !pages.contains(link.target_key.as_str())
            || link.source_key == link.target_key
            || !(0.0..=1.0).contains(&link.score)
            || !(0.0..=1.0).contains(&link.graph_confidence)
            || !matches!(
                link.status.as_str(),
                "candidate" | "accepted" | "applied" | "deprecated" | "rejected" | "expired"
            )
        {
            return Err(SiteReconcileFailureV1::InvalidLinks);
        }
    }
    Ok(())
}

fn wire_page(page: &PlannedPageV1) -> PageNodeState {
    PageNodeState {
        page_node_key: page.page_node_key.clone(),
        scope_signature: page.scope_signature.clone(),
        keyword_cluster_key: page.keyword_cluster_key.clone(),
        blueprint_key: page.blueprint_key.clone(),
        page_type_key: page.page_type_key.clone(),
        dominant_intent: page.dominant_intent.clone(),
        canonical_slug: page.canonical_slug.clone(),
        canonical_url_path: page.canonical_url_path.clone(),
        lifecycle_state: page.lifecycle_state.clone(),
        parent_page_node_key: page.parent_page_node_key.clone(),
        hierarchy_depth: page.hierarchy_depth,
        menu_group: page.menu_group.clone(),
        breadcrumb_policy: page.breadcrumb_policy.clone(),
        canonical_url_family: page.canonical_url_family.clone(),
        ..Default::default()
    }
}

fn wire_link(link: &PlannedLinkV1) -> LinkRecommendationState {
    LinkRecommendationState {
        link_recommendation_key: link.key.clone(),
        scope_signature: link.scope_signature.clone(),
        source_page_key: link.source_key.clone(),
        target_page_key: link.target_key.clone(),
        link_role: link.role.clone(),
        anchor_strategy: link.anchor_strategy.clone(),
        required_flag: link.required,
        score: link.score,
        status: link.status.clone(),
        reason_code: link.reason.clone(),
        topic_keys: link.shared_topics.clone(),
        graph_confidence: link.graph_confidence,
        ..Default::default()
    }
}

fn typed_link(link: LinkRecommendationState) -> PlannedLinkV1 {
    PlannedLinkV1 {
        key: link.link_recommendation_key,
        scope_signature: link.scope_signature,
        source_key: link.source_page_key,
        target_key: link.target_page_key,
        role: link.link_role,
        anchor_strategy: link.anchor_strategy,
        required: link.required_flag,
        score: link.score,
        status: link.status,
        reason: link.reason_code,
        shared_topics: link.topic_keys,
        graph_confidence: link.graph_confidence,
    }
}

impl OwnerPureOperation for ReconcileSite {
    fn evaluate(input: &Self::Input) -> Result<Self::Output, Self::Failure> {
        use SiteReconcileFailureV1 as F;

        let wire_scope = SeoScopePayload::from(&input.current.scope);
        let scope = crate::seo_step_support::scope_signature(Some(&wire_scope))
            .map_err(|_| F::InvalidScope)?;
        validate_tree(&input.tree, &scope)?;
        validate_tree(&input.current.tree, &scope)?;
        validate_links(&input.links, &input.tree, &scope)?;
        validate_links(&input.current.links, &input.current.tree, &scope)?;
        let prior: BTreeMap<_, _> = input
            .current
            .tree
            .page_nodes
            .iter()
            .map(|page| (page.page_node_key.as_str(), page))
            .collect();
        let desired: BTreeMap<_, _> = input
            .tree
            .page_nodes
            .iter()
            .map(|page| (page.page_node_key.as_str(), page))
            .collect();
        let mut published = BTreeSet::new();
        if input
            .current
            .published_page_keys
            .iter()
            .any(|key| !prior.contains_key(key.as_str()) || !published.insert(key.as_str()))
        {
            return Err(F::InvalidSnapshot);
        }
        let protected = |key: &str, page: &PlannedPageV1| {
            published.contains(key)
                || matches!(
                    page.lifecycle_state.as_str(),
                    "draft_ready" | "review_required" | "approved" | "published"
                )
        };
        for (key, page) in &prior {
            if protected(key, page) {
                if desired.get(key) != Some(page) {
                    return Err(F::PublishedIdentityChanged);
                }
                if !page.blueprint_key.is_empty() {
                    let before = input
                        .current
                        .tree
                        .page_blueprints
                        .iter()
                        .find(|blueprint| blueprint.blueprint_key == page.blueprint_key);
                    let after = input
                        .tree
                        .page_blueprints
                        .iter()
                        .find(|blueprint| blueprint.blueprint_key == page.blueprint_key);
                    if before != after {
                        return Err(F::PublishedIdentityChanged);
                    }
                }
            }
        }
        for (key, page) in &desired {
            if matches!(
                page.lifecycle_state.as_str(),
                "draft_ready" | "review_required" | "approved" | "published"
            ) && prior.get(key) != Some(page)
            {
                return Err(F::PublishedIdentityChanged);
            }
        }
        // Reuse the single existing structural reconciliation algorithm.
        // No verified support was supplied on these ports: do not infer
        // editorial readiness or generate factual coverage decisions.
        let mut pages = input.tree.page_nodes.clone();
        pages.sort_by(|left, right| left.page_node_key.cmp(&right.page_node_key));
        let result = crate::global_site_reconcile_step::execute(&GlobalSiteReconcileInputPayload {
            scope: Some(wire_scope),
            page_nodes: pages.iter().map(wire_page).collect(),
            link_recommendations: input.links.links.iter().map(wire_link).collect(),
            graph_context: Some(GraphPlanningContextState {
                link_recommendations: input.current.links.links.iter().map(wire_link).collect(),
                ..Default::default()
            }),
            ..Default::default()
        })
        .map_err(|_| F::ReconcileRejected)?;
        let tree = IaBuildOutputV1 {
            page_nodes: result
                .page_nodes
                .into_iter()
                .map(PlannedPageV1::from)
                .collect(),
            page_blueprints: input.tree.page_blueprints.clone(),
            cannibalization_conflicts: input.tree.cannibalization_conflicts.clone(),
        };
        validate_tree(&tree, &scope)?;
        for page in &tree.page_nodes {
            if prior
                .get(page.page_node_key.as_str())
                .is_some_and(|old| protected(&page.page_node_key, old) && *old != page)
            {
                return Err(F::PublishedIdentityChanged);
            }
        }
        let links = LinkPlanOutputV1 {
            links: result
                .link_recommendations
                .into_iter()
                .map(typed_link)
                .collect(),
        };
        validate_links(&links, &tree, &scope)?;
        let retired_page_keys = prior
            .iter()
            .filter(|(key, page)| {
                !desired.is_empty()
                    && !desired.contains_key(*key)
                    && matches!(
                        page.lifecycle_state.as_str(),
                        "candidate" | "planned" | "blocked" | "stale" | "needs_rebuild"
                    )
                    && (seo_domain::page_readiness::is_opaque_topic_identifier(
                        &page.canonical_slug,
                    ) || page
                        .canonical_url_path
                        .split('/')
                        .any(seo_domain::page_readiness::is_opaque_topic_identifier))
            })
            .map(|(key, _)| (*key).to_owned())
            .collect();
        Ok(SiteChangesV1 {
            source: input.clone(),
            tree,
            links,
            retired_page_keys,
            orphan_page_keys: result.orphan_page_node_keys,
            conflict_keys: result.cannibalization_conflict_keys,
        })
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
    PublishedIdentityChanged,
    PersistenceUnavailable,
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

/// The only mapper to the existing canonical IA and link persistence
/// functions. A worker cannot pass through an authored mutation decision.
pub struct PreparedSitePlanV1 {
    pub scope_signature: String,
    pub ia: IaBuildOutputPayload,
    pub links: LinkRecommendOutputPayload,
    pub retired_page_keys: Vec<String>,
    pub diagnostic_conflict_keys: Vec<String>,
}

fn normalized_snapshot(
    snapshot: &SiteSnapshotV1,
) -> Result<SiteSnapshotV1, SitePlanCommitFailureV1> {
    let scope =
        crate::seo_identity::derive_scope_from_payload(&SeoScopePayload::from(&snapshot.scope))
            .map_err(|_| SitePlanCommitFailureV1::InvalidChanges)?;
    let mut snapshot = snapshot.clone();
    snapshot.scope = PlanningScopeV1 {
        market: scope.market,
        locale: scope.locale,
        country_code: scope.country_code,
        visa_type: scope.visa_type,
        applicant_profile: scope.applicant_profile,
        raw_scope_tuple: Some(scope.raw_scope_tuple),
        scope_signature: Some(scope.scope_signature),
    };
    snapshot
        .tree
        .page_nodes
        .sort_by(|a, b| a.page_node_key.cmp(&b.page_node_key));
    snapshot
        .tree
        .page_blueprints
        .sort_by(|a, b| a.blueprint_key.cmp(&b.blueprint_key));
    snapshot
        .tree
        .cannibalization_conflicts
        .sort_by(|a, b| a.conflict_key.cmp(&b.conflict_key));
    snapshot.links.links.sort_by(|a, b| a.key.cmp(&b.key));
    snapshot.published_page_keys.sort();
    Ok(snapshot)
}

pub fn prepare_site_plan_write(
    changes: &SiteChangesV1,
    actual_current: &SiteSnapshotV1,
) -> Result<PreparedSitePlanV1, SitePlanCommitFailureV1> {
    use SitePlanCommitFailureV1 as F;
    let recomputed = ReconcileSite::evaluate(&changes.source).map_err(|failure| {
        if failure == SiteReconcileFailureV1::PublishedIdentityChanged {
            F::PublishedIdentityChanged
        } else {
            F::InvalidChanges
        }
    })?;
    if &recomputed != changes {
        return Err(F::InvalidChanges);
    }
    let actual = normalized_snapshot(actual_current)?;
    if normalized_snapshot(&changes.source.current)? != actual {
        return Err(F::StaleSnapshot);
    }

    // Parent FK insertion order must depend on actual hierarchy, not the
    // lexical hash or caller-provided hierarchy depth.
    let pages: BTreeMap<_, _> = changes
        .tree
        .page_nodes
        .iter()
        .map(|page| (page.page_node_key.as_str(), page))
        .collect();
    let mut ordered = Vec::with_capacity(pages.len());
    let mut inserted = BTreeSet::new();
    while ordered.len() < pages.len() {
        let start = ordered.len();
        for (key, page) in &pages {
            if !inserted.contains(key)
                && (page.parent_page_node_key.is_empty()
                    || inserted.contains(page.parent_page_node_key.as_str()))
            {
                inserted.insert(*key);
                ordered.push(wire_page(page));
            }
        }
        if ordered.len() == start {
            return Err(F::InvalidChanges);
        }
    }

    let existing_keys: BTreeSet<_> = actual
        .tree
        .page_nodes
        .iter()
        .map(|page| page.page_node_key.as_str())
        .chain(pages.keys().copied())
        .collect();
    let mut conflict_rows = Vec::new();
    let mut diagnostic_conflict_keys = Vec::new();
    for conflict in &changes.tree.cannibalization_conflicts {
        if conflict.page_key_a == conflict.page_key_b
            || !existing_keys.contains(conflict.page_key_a.as_str())
            || !existing_keys.contains(conflict.page_key_b.as_str())
        {
            diagnostic_conflict_keys.push(conflict.conflict_key.clone());
            continue;
        }
        conflict_rows.push(CannibalizationConflictState {
            conflict_key: conflict.conflict_key.clone(),
            scope_signature: conflict.scope_signature.clone(),
            page_key_a: conflict.page_key_a.clone(),
            page_key_b: conflict.page_key_b.clone(),
            conflict_reason: conflict.conflict_reason.clone(),
            severity: conflict.severity.clone(),
            status: conflict.status.clone(),
        });
    }
    diagnostic_conflict_keys.sort();
    Ok(PreparedSitePlanV1 {
        scope_signature: actual.scope.scope_signature.ok_or(F::InvalidChanges)?,
        ia: IaBuildOutputPayload {
            page_nodes: ordered,
            page_blueprints: changes
                .tree
                .page_blueprints
                .iter()
                .map(|blueprint| PageBlueprintState {
                    blueprint_key: blueprint.blueprint_key.clone(),
                    page_type_key: blueprint.page_type_key.clone(),
                    dominant_intent: blueprint.dominant_intent.clone(),
                    scope_class: blueprint.scope_class.clone(),
                    blueprint_version: blueprint.blueprint_version,
                    status: blueprint.status.clone(),
                    required_sections: blueprint.required_sections.clone(),
                    title_pattern: blueprint.title_pattern.clone(),
                    canonical_url_family: blueprint.canonical_url_family.clone(),
                })
                .collect(),
            cannibalization_conflicts: conflict_rows,
        },
        links: LinkRecommendOutputPayload {
            link_recommendations: changes.links.links.iter().map(wire_link).collect(),
        },
        retired_page_keys: changes.retired_page_keys.clone(),
        diagnostic_conflict_keys,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::owner_pure_operations::{BuildInformationArchitecture, IaBuildInputV1};

    fn input() -> SiteReconcileInputV1 {
        let scope = PlanningScopeV1 {
            market: "alegria-site".into(),
            locale: "ru-RU".into(),
            country_code: "ES".into(),
            visa_type: "tourist".into(),
            applicant_profile: "standard".into(),
            raw_scope_tuple: None,
            scope_signature: None,
        };
        let tree = BuildInformationArchitecture::evaluate(&IaBuildInputV1 {
            scope: scope.clone(),
            keyword_clusters: Vec::new(),
        })
        .unwrap();
        let links = LinkPlanOutputV1 { links: Vec::new() };
        SiteReconcileInputV1 {
            tree,
            links: links.clone(),
            current: SiteSnapshotV1 {
                scope,
                tree: IaBuildOutputV1 {
                    page_nodes: Vec::new(),
                    page_blueprints: Vec::new(),
                    cannibalization_conflicts: Vec::new(),
                },
                links,
                published_page_keys: Vec::new(),
            },
        }
    }

    #[test]
    fn exact_three_ports_and_independent_structural_result() {
        let contract = ReconcileSite::contract();
        assert_eq!(contract.inputs.len(), 3);
        assert!(contract.effects.is_empty());
        let input = input();
        let result = ReconcileSite::evaluate(&input).unwrap();
        assert_eq!(result.tree.page_nodes.len(), input.tree.page_nodes.len());
        assert!(result.retired_page_keys.is_empty());
        assert!(result.links.links.iter().all(|link| link.required));
    }

    #[test]
    fn duplicate_paths_foreign_scope_and_forged_publication_are_denied() {
        let mut value = input();
        value.tree.page_nodes[0].scope_signature = "foreign".into();
        assert_eq!(
            ReconcileSite::evaluate(&value).unwrap_err(),
            SiteReconcileFailureV1::InvalidTree
        );
        let mut value = input();
        value.tree.page_nodes.push(value.tree.page_nodes[0].clone());
        assert_eq!(
            ReconcileSite::evaluate(&value).unwrap_err(),
            SiteReconcileFailureV1::InvalidTree
        );
        let mut value = input();
        value.tree.page_nodes[0].lifecycle_state = "published".into();
        assert_eq!(
            ReconcileSite::evaluate(&value).unwrap_err(),
            SiteReconcileFailureV1::PublishedIdentityChanged
        );
    }

    #[test]
    fn duplicate_public_identity_and_blueprint_change_are_denied() {
        let mut value = input();
        value.current.tree = value.tree.clone();
        let key = value.tree.page_nodes[0].page_node_key.clone();
        value.current.published_page_keys = vec![key.clone(), key];
        assert_eq!(
            ReconcileSite::evaluate(&value).unwrap_err(),
            SiteReconcileFailureV1::InvalidSnapshot
        );
        value.current.published_page_keys.pop();
        let blueprint_key = value.tree.page_nodes[0].blueprint_key.clone();
        value
            .tree
            .page_blueprints
            .iter_mut()
            .find(|blueprint| blueprint.blueprint_key == blueprint_key)
            .unwrap()
            .title_pattern
            .push_str(" changed");
        assert_eq!(
            ReconcileSite::evaluate(&value).unwrap_err(),
            SiteReconcileFailureV1::PublishedIdentityChanged
        );
    }

    #[test]
    fn plan_commit_contract_recomputes_changes_and_pins_actual_snapshot() {
        let input = input();
        let changes = ReconcileSite::evaluate(&input).unwrap();
        let contract = CommitSitePlan::contract();
        assert_eq!(
            contract.inputs[&"changes".into()],
            ReconcileSite::contract().outputs[&"changes".into()]
        );
        assert_eq!(contract.idempotency, IdempotencyPolicy::AtMostOnce);
        let prepared = prepare_site_plan_write(&changes, &input.current).unwrap();
        assert_eq!(prepared.ia.page_nodes.len(), 2);
        assert!(prepared.ia.page_nodes[0].parent_page_node_key.is_empty());
        assert_eq!(
            prepared.ia.page_nodes[1].parent_page_node_key,
            prepared.ia.page_nodes[0].page_node_key
        );
        let mut forged = changes.clone();
        forged.tree.page_nodes[0].canonical_slug = "forged".into();
        assert!(matches!(
            prepare_site_plan_write(&forged, &input.current),
            Err(SitePlanCommitFailureV1::InvalidChanges)
        ));
        let mut actual = input.current.clone();
        actual.tree = input.tree.clone();
        assert!(matches!(
            prepare_site_plan_write(&changes, &actual),
            Err(SitePlanCommitFailureV1::StaleSnapshot)
        ));
    }

    #[test]
    fn a_published_identity_cannot_disappear() {
        let mut value = input();
        value.current.tree = value.tree.clone();
        value
            .current
            .published_page_keys
            .push(value.tree.page_nodes[0].page_node_key.clone());
        value.tree.page_nodes.clear();
        assert_eq!(
            ReconcileSite::evaluate(&value).unwrap_err(),
            SiteReconcileFailureV1::PublishedIdentityChanged
        );
    }
}
