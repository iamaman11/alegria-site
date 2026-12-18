//! Author a structural change set against an observed planning snapshot.
//! No demand evidence, provider calls, database access or publication.
pub mod preview;

use std::collections::{BTreeMap, BTreeSet};

use operation_protocol::{
    IdempotencyPolicy, Operation, OperationContract, OperationRef, OwnerPureOperation, TypedPort,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    reconcile::{validate_current_snapshot, ReconcileSite, SiteReconcileFailureV1},
    PlannedLinkV1, PlannedPageV1, SiteChangesV1, SiteReconcileInputV1, SiteSnapshotV1,
};
use planning_domain::identity::seo_artifact_key;

const MAX_PAGE_EDITS: usize = 64;
const MAX_LINK_EDITS: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PageReferenceV1 {
    /// Stable human-assigned key, independent of the public URL.
    Authored { key: String },
    /// Existing imported/researched page identity from the observed plan.
    Existing { page_node_key: String },
    /// Address in the observed snapshot, not an address created by this edit.
    Url { path: String },
}

impl PageReferenceV1 {
    fn validate(&self) -> Result<(), AuthorPlanFailureV1> {
        match self {
            Self::Url { path } => slug(path).map(|_| ()),
            _ => self.resolve("validate").map(|_| ()),
        }
    }

    fn resolve_in(
        &self,
        scope: &str,
        current: &SiteSnapshotV1,
    ) -> Result<String, AuthorPlanFailureV1> {
        let Self::Url { path } = self else {
            return self.resolve(scope);
        };
        self.validate()?;
        // The validated snapshot already guarantees unique paths modulo a
        // trailing slash. Resolve against that immutable base, never edits
        // applied earlier in this request.
        current
            .tree
            .page_nodes
            .iter()
            .find(|page| {
                page.canonical_url_path.trim_end_matches('/') == path.trim_end_matches('/')
            })
            .map(|page| page.page_node_key.clone())
            .ok_or(AuthorPlanFailureV1::UnknownPage)
    }

    fn resolve(&self, scope: &str) -> Result<String, AuthorPlanFailureV1> {
        match self {
            Self::Authored { key } if business_key(key) => {
                Ok(seo_artifact_key("authored_page_v1", &[scope, key]))
            }
            Self::Existing { page_node_key } if text_key(page_node_key, 128) => {
                Ok(page_node_key.clone())
            }
            _ => Err(AuthorPlanFailureV1::InvalidPage),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AuthoredPageKindV1 {
    Home,
    Section,
    Article,
    Listing,
    Detail,
    Landing,
    Contact,
    Legal,
}

impl AuthoredPageKindV1 {
    pub(crate) fn page_type(self) -> &'static str {
        match self {
            Self::Home => "home_page",
            Self::Section => "hub_page",
            Self::Article => "article_page",
            Self::Listing => "listing_page",
            Self::Detail => "detail_page",
            Self::Landing => "landing_page",
            Self::Contact => "contact_page",
            Self::Legal => "legal_page",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AuthoredIntentV1 {
    Informational,
    Navigational,
    Commercial,
    Transactional,
}

impl AuthoredIntentV1 {
    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Informational => "informational",
            Self::Navigational => "navigational",
            Self::Commercial => "commercial",
            Self::Transactional => "transactional",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum PageEditV1 {
    Create {
        key: String,
        url_path: String,
        parent: Option<PageReferenceV1>,
        kind: AuthoredPageKindV1,
        intent: AuthoredIntentV1,
        menu_group: String,
    },
    Move {
        page: PageReferenceV1,
        url_path: String,
        parent: Option<PageReferenceV1>,
        menu_group: String,
    },
    Retire {
        page: PageReferenceV1,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum LinkEditV1 {
    Add {
        from: PageReferenceV1,
        to: PageReferenceV1,
    },
    Remove {
        from: PageReferenceV1,
        to: PageReferenceV1,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(extend("anyOf" = [
    {"properties": {"pages": {"minItems": 1}}},
    {"properties": {"links": {"minItems": 1}}}
]))]
pub struct SitePlanEditsV1 {
    #[schemars(length(max = MAX_PAGE_EDITS))]
    pub pages: Vec<PageEditV1>,
    #[schemars(length(max = MAX_LINK_EDITS))]
    pub links: Vec<LinkEditV1>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AuthorSitePlanInputV1 {
    pub current: SiteSnapshotV1,
    pub edits: SitePlanEditsV1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum AuthorPlanFailureV1 {
    InvalidBudget,
    InvalidPage,
    InvalidPath,
    InvalidLink,
    DuplicateEdit,
    UnknownPage,
    ProtectedPage,
    ProtectedLink,
    EmptyPlan,
    Reconcile { reason: SiteReconcileFailureV1 },
}

impl operation_protocol::OwnerFailureSchema for AuthorPlanFailureV1 {
    const SCHEMA_ID: &'static str = "planning.site_plan.author_failure";
    const SCHEMA_REVISION: u32 = 1;
}

impl std::fmt::Display for AuthorPlanFailureV1 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "planning.site_plan.author: {self:?}")
    }
}

impl std::error::Error for AuthorPlanFailureV1 {}

fn business_key(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
}

fn text_key(value: &str, max: usize) -> bool {
    (1..=max).contains(&value.len())
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

fn slug(path: &str) -> Result<String, AuthorPlanFailureV1> {
    crate::authored_url_slug(path)
        .map(str::to_owned)
        .ok_or(AuthorPlanFailureV1::InvalidPath)
}

fn parent_key(
    parent: &Option<PageReferenceV1>,
    scope: &str,
    current: &SiteSnapshotV1,
) -> Result<String, AuthorPlanFailureV1> {
    parent
        .as_ref()
        .map(|page| page.resolve_in(scope, current))
        .transpose()
        .map(Option::unwrap_or_default)
}

/// Location is local diagnostic context, outside the versioned failure DTO.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditLocation {
    Page(u32),
    Link(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthorError {
    pub failure: AuthorPlanFailureV1,
    pub location: Option<EditLocation>,
}

impl From<AuthorPlanFailureV1> for AuthorError {
    fn from(failure: AuthorPlanFailureV1) -> Self {
        Self {
            failure,
            location: None,
        }
    }
}

/// Use the same coordinates for local checks and snapshot-dependent edits.
/// Whole-plan invariants are checked outside this loop and have no single index.
fn for_each_edit<T>(
    edits: &[T],
    location: fn(u32) -> EditLocation,
    mut apply: impl FnMut(&T) -> Result<(), AuthorPlanFailureV1>,
) -> Result<(), AuthorError> {
    for (index, edit) in edits.iter().enumerate() {
        apply(edit).map_err(|failure| AuthorError {
            failure,
            location: Some(location(index as u32)),
        })?;
    }
    Ok(())
}

impl PageEditV1 {
    fn validate(&self) -> Result<(), AuthorPlanFailureV1> {
        use AuthorPlanFailureV1 as F;
        match self {
            PageEditV1::Create {
                key,
                url_path,
                parent,
                menu_group,
                ..
            } => {
                if !business_key(key) || !text_key(menu_group, 128) {
                    return Err(F::InvalidPage);
                }
                slug(url_path)?;
                if let Some(parent) = parent {
                    parent.validate()?;
                }
            }
            PageEditV1::Move {
                page,
                url_path,
                parent,
                menu_group,
            } => {
                page.validate()?;
                if !text_key(menu_group, 128) {
                    return Err(F::InvalidPage);
                }
                slug(url_path)?;
                if let Some(parent) = parent {
                    parent.validate()?;
                }
            }
            PageEditV1::Retire { page } => {
                page.validate()?;
            }
        }

        Ok(())
    }

    fn apply(
        &self,
        scope: &str,
        current: &SiteSnapshotV1,
        pages: &mut BTreeMap<String, PlannedPageV1>,
        touched: &mut BTreeSet<String>,
    ) -> Result<(), AuthorPlanFailureV1> {
        use AuthorPlanFailureV1 as F;
        let key = match self {
            PageEditV1::Create { key, .. } => {
                PageReferenceV1::Authored { key: key.clone() }.resolve(scope)?
            }
            PageEditV1::Move { page, .. } | PageEditV1::Retire { page } => {
                page.resolve_in(scope, current)?
            }
        };
        if !touched.insert(key.clone()) {
            return Err(F::DuplicateEdit);
        }
        match self {
            PageEditV1::Create {
                url_path,
                parent,
                kind,
                intent,
                menu_group,
                ..
            } => {
                if pages.contains_key(&key) {
                    return Err(F::DuplicateEdit);
                }
                let parent = parent_key(parent, scope, current)?;
                pages.insert(
                    key.clone(),
                    PlannedPageV1 {
                        page_node_key: key,
                        scope_signature: scope.to_owned(),
                        keyword_cluster_key: String::new(),
                        blueprint_key: String::new(),
                        page_type_key: kind.page_type().into(),
                        dominant_intent: intent.key().into(),
                        canonical_slug: slug(url_path)?,
                        canonical_url_path: url_path.clone(),
                        lifecycle_state: "planned".into(),
                        parent_page_node_key: parent.clone(),
                        hierarchy_depth: 1,
                        menu_group: menu_group.clone(),
                        breadcrumb_policy: "path_segments".into(),
                        canonical_url_family: if parent.is_empty() {
                            "site_root".into()
                        } else {
                            "site_child".into()
                        },
                    },
                );
            }
            PageEditV1::Move {
                url_path,
                parent,
                menu_group,
                ..
            } => {
                let page = pages.get_mut(&key).ok_or(F::UnknownPage)?;
                if protected(page, current) {
                    return Err(F::ProtectedPage);
                }
                page.canonical_slug = slug(url_path)?;
                page.canonical_url_path = url_path.clone();
                page.parent_page_node_key = parent_key(parent, scope, current)?;
                page.hierarchy_depth = 1;
                if matches!(
                    page.canonical_url_family.as_str(),
                    "site_root" | "site_child"
                ) {
                    page.canonical_url_family = if page.parent_page_node_key.is_empty() {
                        "site_root".into()
                    } else {
                        "site_child".into()
                    };
                }
                page.menu_group = menu_group.clone();
            }
            PageEditV1::Retire { .. } => {
                let page = pages.get_mut(&key).ok_or(F::UnknownPage)?;
                if protected(page, current)
                    || current.links.links.iter().any(|link| {
                        link.status == "applied"
                            && (link.source_key == key || link.target_key == key)
                    })
                {
                    return Err(F::ProtectedPage);
                }
                page.lifecycle_state = "deprecated".into();
            }
        }
        Ok(())
    }
}

impl LinkEditV1 {
    fn validate(&self) -> Result<(), AuthorPlanFailureV1> {
        use AuthorPlanFailureV1 as F;
        let (from, to) = match self {
            LinkEditV1::Add { from, to } | LinkEditV1::Remove { from, to } => (from, to),
        };
        from.validate()?;
        to.validate()?;
        if from == to {
            return Err(F::InvalidLink);
        }

        Ok(())
    }

    fn apply(
        &self,
        scope: &str,
        current: &SiteSnapshotV1,
        pages: &BTreeMap<String, PlannedPageV1>,
        links: &mut crate::LinkPlanOutputV1,
        pairs: &mut BTreeSet<(String, String)>,
    ) -> Result<(), AuthorPlanFailureV1> {
        use AuthorPlanFailureV1 as F;
        let (from, to, adding) = match self {
            LinkEditV1::Add { from, to } => (from, to, true),
            LinkEditV1::Remove { from, to } => (from, to, false),
        };
        let source = from.resolve_in(scope, current)?;
        let target = to.resolve_in(scope, current)?;
        if source == target || !pairs.insert((source.clone(), target.clone())) {
            return Err(F::InvalidLink);
        }
        for key in [&source, &target] {
            if pages.get(key).is_none_or(|page| {
                adding
                    && !planning_domain::link_recommendation::linkable_state(&page.lifecycle_state)
            }) {
                return Err(F::UnknownPage);
            }
        }
        let matching = |link: &PlannedLinkV1| {
            link.source_key == source && link.target_key == target && live_link(link)
        };
        if adding {
            let mut found = false;
            for link in links.links.iter_mut().filter(|link| matching(link)) {
                found = true;
                if link.status == "candidate" {
                    link.status = "accepted".into();
                }
            }
            if found {
                return Ok(());
            }
            // Same canonical optional link identity as the existing
            // structural policy. Explicit author choice is not graph evidence.
            let key = seo_artifact_key(
                "link_recommendation",
                &[
                    scope,
                    &source,
                    &target,
                    "contextual",
                    "descriptive",
                    "seo_link_score@1",
                ],
            );
            links.links.retain(|link| link.key != key);
            links.links.push(PlannedLinkV1 {
                key,
                scope_signature: scope.to_owned(),
                source_key: source,
                target_key: target,
                role: "contextual".into(),
                anchor_strategy: "descriptive".into(),
                required: false,
                score: 0.0,
                status: "accepted".into(),
                reason: "authored_link".into(),
                shared_topics: Vec::new(),
                graph_confidence: 0.0,
            });
        } else {
            if pages[&source].parent_page_node_key == target
                || pages[&target].parent_page_node_key == source
                || links
                    .links
                    .iter()
                    .any(|link| matching(link) && (link.required || link.status == "applied"))
            {
                return Err(F::ProtectedLink);
            }
            if !links.links.iter().any(matching) {
                return Err(F::InvalidLink);
            }
            links.links.retain(|link| !matching(link));
        }
        Ok(())
    }
}

impl SitePlanEditsV1 {
    pub fn validate(&self) -> Result<(), AuthorPlanFailureV1> {
        self.validate_located().map_err(|error| error.failure)
    }

    /// Check external edits even when the current snapshot is deferred.
    pub fn validate_located(&self) -> Result<(), AuthorError> {
        if self.pages.len() > MAX_PAGE_EDITS
            || self.links.len() > MAX_LINK_EDITS
            || (self.pages.is_empty() && self.links.is_empty())
        {
            return Err(AuthorPlanFailureV1::InvalidBudget.into());
        }
        for_each_edit(&self.pages, EditLocation::Page, PageEditV1::validate)?;
        for_each_edit(&self.links, EditLocation::Link, LinkEditV1::validate)
    }
}

pub struct AuthorSitePlan;

impl AuthorSitePlan {
    pub const CURRENT: TypedPort<SiteSnapshotV1> =
        TypedPort::new("current", "planning.site_snapshot", 1);
    pub const EDITS: TypedPort<SitePlanEditsV1> =
        TypedPort::new("edits", "planning.site_plan.edits", 1);
    pub const CHANGES: TypedPort<SiteChangesV1> =
        TypedPort::new("changes", "planning.site_changes", 1);
}

impl Operation for AuthorSitePlan {
    type Input = AuthorSitePlanInputV1;
    type Output = SiteChangesV1;
    type Failure = AuthorPlanFailureV1;

    fn contract() -> OperationContract {
        OperationContract {
            reference: OperationRef {
                id: "planning.site_plan.author".into(),
                revision: 1,
            },
            owner: "seo_steps".into(),
            inputs: BTreeMap::from([Self::CURRENT.declaration(), Self::EDITS.declaration()]),
            outputs: BTreeMap::from([Self::CHANGES.declaration()]),
            invalidates: BTreeSet::new(),
            effects: BTreeSet::new(),
            idempotency: IdempotencyPolicy::Pure,
        }
    }
}

fn protected(page: &PlannedPageV1, current: &SiteSnapshotV1) -> bool {
    current.published_page_keys.contains(&page.page_node_key)
        || !matches!(
            page.lifecycle_state.as_str(),
            "candidate" | "planned" | "blocked" | "stale" | "needs_rebuild"
        )
}

fn live_link(link: &PlannedLinkV1) -> bool {
    matches!(link.status.as_str(), "candidate" | "accepted" | "applied")
}

impl OwnerPureOperation for AuthorSitePlan {
    fn evaluate(input: &Self::Input) -> Result<Self::Output, Self::Failure> {
        Self::evaluate_located(input).map_err(|error| error.failure)
    }
}

impl AuthorSitePlan {
    pub fn evaluate_located(input: &AuthorSitePlanInputV1) -> Result<SiteChangesV1, AuthorError> {
        use AuthorPlanFailureV1 as F;
        input.edits.validate_located()?;
        let current = &input.current;
        let scope = current.scope.signature().map_err(|_| F::Reconcile {
            reason: SiteReconcileFailureV1::InvalidScope,
        })?;
        validate_current_snapshot(current, &scope).map_err(|reason| F::Reconcile { reason })?;
        let mut tree = current.tree.clone();
        let mut pages: BTreeMap<_, _> = tree
            .page_nodes
            .drain(..)
            .map(|page| (page.page_node_key.clone(), page))
            .collect();
        let mut touched = BTreeSet::new();
        for_each_edit(&input.edits.pages, EditLocation::Page, |edit| {
            edit.apply(&scope, current, &mut pages, &mut touched)
        })?;
        // Keep every untouched identity, including deprecated history.
        // A live page must not be left underneath a retired or unknown parent.
        let mut paths = BTreeSet::new();
        for page in pages.values() {
            if !paths.insert(page.canonical_url_path.trim_end_matches('/')) {
                return Err(F::InvalidPath.into());
            }
            if !page.parent_page_node_key.is_empty()
                && pages.get(&page.parent_page_node_key).is_none_or(|parent| {
                    page.lifecycle_state != "deprecated" && parent.lifecycle_state == "deprecated"
                })
            {
                return Err(F::InvalidPage.into());
            }
        }
        if input
            .edits
            .pages
            .iter()
            .any(|edit| matches!(edit, PageEditV1::Retire { .. }))
            && pages
                .values()
                .all(|page| matches!(page.lifecycle_state.as_str(), "deprecated" | "blocked"))
        {
            // Whole-scope retirement is a separate lifecycle decision. Keep
            // this authoring operation able to resume a normal active plan.
            return Err(F::EmptyPlan.into());
        }
        let mut links = current.links.clone();
        let obsolete_required = |link: &PlannedLinkV1| {
            link.required
                && live_link(link)
                && pages
                    .get(&link.source_key)
                    .zip(pages.get(&link.target_key))
                    .is_some_and(|(source, target)| {
                        source.parent_page_node_key != target.page_node_key
                            && target.parent_page_node_key != source.page_node_key
                    })
        };
        if links
            .links
            .iter()
            .any(|link| obsolete_required(link) && link.status == "applied")
        {
            return Err(F::ProtectedLink.into());
        }
        links.links.retain(|link| !obsolete_required(link));
        let mut pairs = BTreeSet::new();
        for_each_edit(&input.edits.links, EditLocation::Link, |edit| {
            edit.apply(&scope, current, &pages, &mut links, &mut pairs)
        })?;
        tree.page_nodes = pages.into_values().collect();
        ReconcileSite::evaluate(&SiteReconcileInputV1 {
            tree,
            links,
            current: current.clone(),
        })
        .map_err(|reason| F::Reconcile { reason }.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{IaBuildOutputV1, LinkPlanOutputV1, PlanningScopeV1, TopicPlanningScopeV1};

    fn current() -> SiteSnapshotV1 {
        SiteSnapshotV1 {
            scope: PlanningScopeV1::Topic(TopicPlanningScopeV1 {
                market: "global".into(),
                locale: "en".into(),
                site_key: "example".into(),
                topic_key: "guides".into(),
                raw_scope_tuple: None,
                scope_signature: None,
            }),
            tree: IaBuildOutputV1 {
                keyword_clusters: Vec::new(),
                page_nodes: Vec::new(),
                page_blueprints: Vec::new(),
                cannibalization_conflicts: Vec::new(),
            },
            links: LinkPlanOutputV1 { links: Vec::new() },
            published_page_keys: Vec::new(),
        }
    }

    fn reference(key: &str) -> PageReferenceV1 {
        PageReferenceV1::Authored { key: key.into() }
    }

    fn create(key: &str, path: &str, parent: Option<&str>) -> PageEditV1 {
        PageEditV1::Create {
            key: key.into(),
            url_path: path.into(),
            parent: parent.map(reference),
            kind: AuthoredPageKindV1::Section,
            intent: AuthoredIntentV1::Informational,
            menu_group: "guides".into(),
        }
    }

    fn first() -> SiteChangesV1 {
        AuthorSitePlan::evaluate(&AuthorSitePlanInputV1 {
            current: current(),
            edits: SitePlanEditsV1 {
                pages: vec![
                    create("cities", "/cities/", Some("guides")),
                    create("guides", "/guides/", None),
                    create("trains", "/trains/", None),
                ],
                links: vec![LinkEditV1::Add {
                    from: reference("cities"),
                    to: reference("trains"),
                }],
            },
        })
        .unwrap()
    }

    fn saved(changes: &SiteChangesV1) -> SiteSnapshotV1 {
        SiteSnapshotV1 {
            scope: changes.source.current.scope.clone(),
            tree: changes.tree.clone(),
            links: changes.links.clone(),
            published_page_keys: Vec::new(),
        }
    }

    #[test]
    fn authors_without_demand_and_reuses_canonical_writer() {
        let changes = first();
        let diff = preview::preview(&changes);
        assert_eq!(diff.pages.len(), 3);
        assert!(diff
            .pages
            .iter()
            .all(|change| change.before.is_none() && change.after.is_some()));
        assert_eq!(diff.links.len(), 3);
        assert_eq!(changes.tree.page_nodes.len(), 3);
        assert!(changes.tree.keyword_clusters.is_empty());
        assert_eq!(changes.links.links.len(), 3);
        assert!(changes.links.links.iter().any(|link| {
            link.reason == "authored_link"
                && link.status == "accepted"
                && link.graph_confidence == 0.0
        }));
        let prepared =
            crate::reconcile::prepare_site_plan_write(&changes, &changes.source.current).unwrap();
        assert_eq!(prepared.ia.page_nodes.len(), 3);
        let scope = changes.source.current.scope.signature().unwrap();
        let key = reference("cities").resolve(&scope).unwrap();
        let page = changes
            .tree
            .page_nodes
            .iter()
            .find(|p| p.page_node_key == key)
            .unwrap();
        assert_eq!(page.hierarchy_depth, 2);
    }

    #[test]
    fn move_preserves_identity_and_expires_obsolete_structural_links() {
        let snapshot = saved(&first());
        let scope = snapshot.scope.signature().unwrap();
        let key = reference("cities").resolve(&scope).unwrap();
        let old_parent = reference("guides").resolve(&scope).unwrap();
        let changes = AuthorSitePlan::evaluate(&AuthorSitePlanInputV1 {
            current: snapshot,
            edits: SitePlanEditsV1 {
                pages: vec![PageEditV1::Move {
                    page: reference("cities"),
                    url_path: "/destinations/cities/".into(),
                    parent: Some(reference("trains")),
                    menu_group: "destinations".into(),
                }],
                links: Vec::new(),
            },
        })
        .unwrap();
        let diff = preview::preview(&changes);
        let moved = diff.pages.iter().find(|row| row.key == key).unwrap();
        assert_eq!(moved.before.unwrap().url_path, "/cities/");
        assert_eq!(moved.after.unwrap().url_path, "/destinations/cities/");
        assert!(diff
            .links
            .iter()
            .any(|change| change.after.is_some_and(|link| link.from == key
                && link.to == old_parent
                && link.status == "expired")));
        assert!(diff.pages.iter().all(|row| row.before != row.after));
        let page = changes
            .tree
            .page_nodes
            .iter()
            .find(|p| p.page_node_key == key)
            .unwrap();
        assert_eq!(page.canonical_url_path, "/destinations/cities/");
        assert_eq!(
            page.parent_page_node_key,
            reference("trains").resolve(&scope).unwrap()
        );
        assert!(changes.links.links.iter().any(|link| {
            link.source_key == key && link.target_key == old_parent && link.status == "expired"
        }));
        assert!(!changes.links.links.iter().any(|link| {
            link.source_key == key && link.target_key == old_parent && live_link(link)
        }));
    }

    #[test]
    fn explicit_retirement_is_counted_and_protected_identity_is_denied() {
        let snapshot = saved(&first());
        let scope = snapshot.scope.signature().unwrap();
        let key = reference("cities").resolve(&scope).unwrap();
        let edits = SitePlanEditsV1 {
            pages: vec![PageEditV1::Retire {
                page: reference("cities"),
            }],
            links: Vec::new(),
        };
        let changes = AuthorSitePlan::evaluate(&AuthorSitePlanInputV1 {
            current: snapshot.clone(),
            edits: edits.clone(),
        })
        .unwrap();
        assert_eq!(changes.retired_page_keys, vec![key.clone()]);
        assert_eq!(
            changes
                .tree
                .page_nodes
                .iter()
                .find(|page| page.page_node_key == key)
                .unwrap()
                .lifecycle_state,
            "deprecated"
        );
        assert!(crate::reconcile::prepare_site_plan_write(&changes, &snapshot).is_ok());
        let mut published = snapshot;
        published.published_page_keys.push(key);
        assert_eq!(
            AuthorSitePlan::evaluate(&AuthorSitePlanInputV1 {
                current: published,
                edits,
            }),
            Err(AuthorPlanFailureV1::ProtectedPage)
        );
    }

    #[test]
    fn observed_url_selects_stable_identity_without_exposing_hashes() {
        let snapshot = saved(&first());
        let scope = snapshot.scope.signature().unwrap();
        let key = reference("cities").resolve(&scope).unwrap();
        let edits = SitePlanEditsV1 {
            pages: vec![PageEditV1::Move {
                page: PageReferenceV1::Url {
                    path: "/cities".into(),
                },
                url_path: "/destinations/cities/".into(),
                parent: Some(PageReferenceV1::Url {
                    path: "/trains/".into(),
                }),
                menu_group: "destinations".into(),
            }],
            links: Vec::new(),
        };
        let changes = AuthorSitePlan::evaluate(&AuthorSitePlanInputV1 {
            current: snapshot.clone(),
            edits: edits.clone(),
        })
        .unwrap();
        let page = changes
            .tree
            .page_nodes
            .iter()
            .find(|page| page.page_node_key == key)
            .unwrap();
        assert_eq!(page.canonical_url_path, "/destinations/cities/");
        assert_eq!(
            page.parent_page_node_key,
            reference("trains").resolve(&scope).unwrap()
        );
        let mut protected_snapshot = snapshot.clone();
        protected_snapshot.published_page_keys.push(key);
        assert_eq!(
            AuthorSitePlan::evaluate(&AuthorSitePlanInputV1 {
                current: protected_snapshot,
                edits,
            }),
            Err(AuthorPlanFailureV1::ProtectedPage)
        );
        assert_eq!(
            AuthorSitePlan::evaluate(&AuthorSitePlanInputV1 {
                current: snapshot,
                edits: SitePlanEditsV1 {
                    pages: vec![PageEditV1::Retire {
                        page: PageReferenceV1::Url {
                            path: "/unknown/".into(),
                        },
                    }],
                    links: Vec::new(),
                },
            }),
            Err(AuthorPlanFailureV1::UnknownPage)
        );
    }

    #[test]
    fn snapshot_dependent_refusals_point_to_the_edit_that_failed() {
        use AuthorPlanFailureV1 as F;
        let add = |from, to| LinkEditV1::Add {
            from: reference(from),
            to: reference(to),
        };
        let mut input = AuthorSitePlanInputV1 {
            current: saved(&first()),
            edits: SitePlanEditsV1 {
                pages: vec![],
                links: vec![add("guides", "trains"), add("cities", "missing")],
            },
        };
        let rejected = |input: &AuthorSitePlanInputV1, failure, location| {
            assert_eq!(input.edits.validate_located(), Ok(()));
            assert_eq!(
                AuthorSitePlan::evaluate_located(input),
                Err(AuthorError { failure, location })
            );
            assert_eq!(AuthorSitePlan::evaluate(input), Err(failure));
        };
        rejected(&input, F::UnknownPage, Some(EditLocation::Link(1)));
        input.edits.links[1] = input.edits.links[0].clone();
        rejected(&input, F::InvalidLink, Some(EditLocation::Link(1)));
        input.edits.links[1] = LinkEditV1::Remove {
            from: reference("cities"),
            to: reference("guides"),
        };
        rejected(&input, F::ProtectedLink, Some(EditLocation::Link(1)));
        input.edits.links.clear();
        input.edits.pages = vec![create("new", "/new/", None), create("new", "/other/", None)];
        rejected(&input, F::DuplicateEdit, Some(EditLocation::Page(1)));
        input.edits.pages[1] = PageEditV1::Retire {
            page: reference("missing"),
        };
        rejected(&input, F::UnknownPage, Some(EditLocation::Page(1)));
        input.edits.pages[1] = create("other", "/new", None);
        rejected(&input, F::InvalidPath, None);
    }

    #[test]
    fn rejects_url_collisions_and_invalid_hierarchy() {
        let edits = |pages| AuthorSitePlanInputV1 {
            current: current(),
            edits: SitePlanEditsV1 {
                pages,
                links: Vec::new(),
            },
        };
        assert_eq!(
            AuthorSitePlan::evaluate(&edits(vec![
                create("a", "/same/", None),
                create("b", "/same", None),
            ])),
            Err(AuthorPlanFailureV1::InvalidPath)
        );
        assert!(AuthorSitePlan::evaluate(&edits(vec![
            create("a", "/a/", Some("b")),
            create("b", "/b/", Some("a")),
        ]))
        .is_err());
        assert_eq!(
            AuthorSitePlan::evaluate(&edits(vec![create("a", "/../invalid/", None),])),
            Err(AuthorPlanFailureV1::InvalidPath)
        );
    }
}
