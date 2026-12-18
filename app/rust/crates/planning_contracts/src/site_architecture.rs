//! Revisioned editorial decisions for a whole site. The preview and writer
//! use the same validation, including pages without a search assignment.
use crate::{
    author::{AuthoredIntentV1, AuthoredPageKindV1},
    authored_url_slug,
    site_project::{label, site_key, tenant_key, valid_locales},
    PlanningScopeV1, TopicPlanningScopeV1,
};
use operation_protocol::{Operation, OperationContract, OperationRef, OwnerPureOperation};
use planning_domain::identity::seo_artifact_key;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use truth_domain::{
    knowledge_schema_store::KnowledgeSchemaFailureV1 as Failure,
    verified_support_contract::contract,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MenuItem {
    pub group: String,
    pub label: String,
    pub position: u16,
    pub pinned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlanPage {
    pub key: String,
    pub topic_key: String,
    pub market: String,
    pub locale: String,
    pub path: String,
    pub parent: Option<String>,
    pub translation_group: Option<String>,
    pub kind: AuthoredPageKindV1,
    pub intent: AuthoredIntentV1,
    pub seo_title: String,
    pub h1: String,
    pub breadcrumb: String,
    pub menu: Option<MenuItem>,
    pub links: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Assignment {
    pub group: String,
    pub market: String,
    pub locale: String,
    pub queries: Vec<String>,
    pub visitor_task: String,
    /// None is an explicit deferral, including its reason.
    pub page: Option<String>,
    pub reason: String,
    pub observations: Vec<String>,
    pub alternatives: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Experiment {
    pub hypothesis: String,
    pub metric: String,
    pub review_on: String,
    pub groups: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SitePlan {
    pub pages: Vec<PlanPage>,
    pub assignments: Vec<Assignment>,
    pub exceptions: Vec<String>,
    pub experiment: Option<Experiment>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlanChange {
    pub tenant_id: String,
    pub site_key: String,
    pub expected_revision: u64,
    pub reason: String,
    pub plan: SitePlan,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AuthorRequest {
    pub changes: PlanChange,
    /// Observed pages, including existing addresses outside the edited topics.
    pub inventory: Vec<InventoryItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Problem {
    InvalidPage,
    DuplicateKey,
    DuplicateUrl,
    Orphan,
    Cycle,
    InvalidLink,
    DuplicateMenuPosition,
    DuplicateTranslation,
    ConflictingAssignment,
    InvalidExperiment,
    RouteChangeRequired,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Issue {
    pub problem: Problem,
    pub index: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlanAssessment {
    pub issues: Vec<Issue>,
    pub page_count: usize,
    pub deferred_groups: Vec<String>,
}

fn identity(tenant: &str, supplied: &str, site: &str) -> Result<(), Failure> {
    if !tenant_key(supplied, tenant) || !site_key(site) {
        return Err(Failure::AdmissionDenied);
    }
    Ok(())
}

fn unique_labels(values: &[String], limit: usize) -> bool {
    values.len() <= limit
        && values.iter().all(|v| label(v, 512))
        && values.iter().collect::<BTreeSet<_>>().len() == values.len()
}

impl PlanPage {
    fn scope(&self, site: &str) -> Result<String, Failure> {
        PlanningScopeV1::Topic(TopicPlanningScopeV1 {
            site_key: site.into(),
            topic_key: self.topic_key.clone(),
            market: self.market.clone(),
            locale: self.locale.clone(),
            raw_scope_tuple: None,
            scope_signature: None,
        })
        .signature()
        .map_err(|_| Failure::InvalidInput)
    }

    fn valid(&self, site: &str) -> bool {
        site_key(&self.key)
            && self.scope(site).is_ok()
            && valid_locales(std::slice::from_ref(&self.locale))
            && label(&self.market, 64)
            && authored_url_slug(&self.path).is_some()
            && [&self.seo_title, &self.h1, &self.breadcrumb]
                .iter()
                .all(|v| label(v, 512))
            && self.translation_group.as_deref().is_none_or(site_key)
            && self
                .menu
                .as_ref()
                .is_none_or(|m| label(&m.group, 128) && label(&m.label, 256))
            && unique_labels(&self.links, 128)
    }
}

impl PlanChange {
    pub fn assess(&self, inventory: &[InventoryItem]) -> Result<PlanAssessment, Failure> {
        identity(&self.tenant_id, &self.tenant_id, &self.site_key)?;
        let plan = &self.plan;
        if self.expected_revision >= i64::MAX as u64
            || !label(&self.reason, 2048)
            || !(1..=1000).contains(&plan.pages.len())
            || plan.assignments.len() > 2000
            || !unique_labels(&plan.exceptions, 128)
            || inventory.len() > 10000
        {
            return Err(Failure::InvalidInput);
        }
        let mut issues = Vec::new();
        let mut report = |problem, index| issues.push(Issue { problem, index });
        let mut pages = BTreeMap::new();
        let mut paths = BTreeSet::new();
        let mut positions = BTreeSet::new();
        let mut translations = BTreeSet::new();
        for (i, p) in plan.pages.iter().enumerate() {
            if !p.valid(&self.site_key) {
                report(Problem::InvalidPage, i);
            }
            if pages.insert(&p.key, p).is_some() {
                report(Problem::DuplicateKey, i);
            }
            if !paths.insert(p.path.trim_end_matches('/').to_lowercase()) {
                report(Problem::DuplicateUrl, i);
            }
            if let Some(menu) = &p.menu {
                if !positions.insert((
                    &p.market,
                    &p.locale,
                    &menu.group,
                    menu.pinned,
                    menu.position,
                )) {
                    report(Problem::DuplicateMenuPosition, i);
                }
            }
            if let Some(group) = &p.translation_group {
                if !translations.insert((group, &p.market, &p.locale)) {
                    report(Problem::DuplicateTranslation, i);
                }
            }
        }
        for (i, row) in inventory.iter().enumerate() {
            if let Some(page) = pages.get(&row.key) {
                if page.path != row.path
                    || page.topic_key != row.topic_key
                    || page.market != row.market
                    || page.locale != row.locale
                {
                    report(Problem::RouteChangeRequired, i);
                }
            } else if paths.contains(&row.path.trim_end_matches('/').to_lowercase()) {
                report(Problem::DuplicateUrl, i);
            }
        }
        let mut visited = BTreeSet::new();
        for (i, p) in plan.pages.iter().enumerate() {
            if p.links
                .iter()
                .any(|k| k == &p.key || !pages.contains_key(k))
            {
                report(Problem::InvalidLink, i);
            }
            if let Some(key) = &p.parent {
                if pages
                    .get(key)
                    .is_none_or(|parent| parent.locale != p.locale || parent.market != p.market)
                {
                    report(Problem::Orphan, i);
                }
            }
            let mut cursor = Some(p);
            let mut chain = BTreeSet::new();
            while let Some(node) = cursor {
                if visited.contains(&node.key) {
                    break;
                }
                if !chain.insert(&node.key) {
                    report(Problem::Cycle, i);
                    break;
                }
                cursor = node.parent.as_ref().and_then(|key| pages.get(key).copied());
            }
            visited.extend(chain);
        }
        let mut groups = BTreeSet::new();
        let mut queries = BTreeSet::new();
        let mut deferred_groups = Vec::new();
        for (i, a) in plan.assignments.iter().enumerate() {
            if !site_key(&a.group)
                || !groups.insert(&a.group)
                || !label(&a.visitor_task, 512)
                || !label(&a.reason, 2048)
                || !label(&a.market, 64)
                || !valid_locales(std::slice::from_ref(&a.locale))
                || !unique_labels(&a.observations, 128)
                || !unique_labels(&a.alternatives, 128)
                || a.queries.is_empty()
                || !unique_labels(&a.queries, 512)
                || a.queries
                    .iter()
                    .any(|q| !queries.insert((&a.market, &a.locale, q.to_lowercase())))
                || a.page.as_ref().is_some_and(|key| {
                    pages
                        .get(key)
                        .is_none_or(|p| p.market != a.market || p.locale != a.locale)
                })
            {
                report(Problem::ConflictingAssignment, i);
            }
            if a.page.is_none() {
                deferred_groups.push(a.group.clone());
            }
        }
        if let Some(e) = &plan.experiment {
            if !label(&e.hypothesis, 1024)
                || !label(&e.metric, 256)
                || chrono::NaiveDate::parse_from_str(&e.review_on, "%Y-%m-%d").is_err()
                || !unique_labels(&e.groups, 128)
                || e.groups.iter().any(|g| !groups.contains(g))
            {
                report(Problem::InvalidExperiment, 0);
            }
        }
        Ok(PlanAssessment {
            issues,
            page_count: pages.len(),
            deferred_groups,
        })
    }

    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        identity(tenant, &self.tenant_id, &self.site_key)?;
        if !self.assess(&[])?.issues.is_empty() {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }

    /// The scope and page identity use the same derivation as v1 authoring.
    pub fn projection(&self, tenant: &str) -> Result<Vec<PageIdentity>, Failure> {
        self.validate(tenant)?;
        self.plan
            .pages
            .iter()
            .map(|p| {
                let scope = p.scope(&self.site_key)?;
                Ok(PageIdentity {
                    page_node_key: seo_artifact_key("authored_page_v1", &[&scope, &p.key]),
                    scope,
                    slug: authored_url_slug(&p.path)
                        .ok_or(Failure::InvalidInput)?
                        .into(),
                    page_type: p.kind.page_type(),
                    intent: p.intent.key(),
                })
            })
            .collect()
    }
}

#[derive(Serialize)]
pub struct PageIdentity {
    pub page_node_key: String,
    pub scope: String,
    pub slug: String,
    pub page_type: &'static str,
    pub intent: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RouteAction {
    Move { path: String },
    Merge { target: String },
    Retire,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RouteChange {
    pub tenant_id: String,
    pub site_key: String,
    pub expected_revision: u64,
    pub page_key: String,
    pub expected_path: String,
    pub expected_content_revision: Option<String>,
    pub action: RouteAction,
    pub reason: String,
}

impl RouteChange {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        identity(tenant, &self.tenant_id, &self.site_key)?;
        let valid = match &self.action {
            RouteAction::Move { path } => {
                authored_url_slug(path).is_some()
                    && path.trim_end_matches('/').to_lowercase()
                        != self.expected_path.trim_end_matches('/').to_lowercase()
            }
            RouteAction::Merge { target } => site_key(target) && target != &self.page_key,
            RouteAction::Retire => true,
        };
        if !valid
            || !site_key(&self.page_key)
            || authored_url_slug(&self.expected_path).is_none()
            || !(1..i64::MAX as u64).contains(&self.expected_revision)
            || !label(&self.reason, 2048)
            || self
                .expected_content_revision
                .as_ref()
                .is_some_and(|v| !label(v, 256))
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RouteDecision {
    pub page_key: String,
    pub old_path: String,
    pub action: RouteAction,
    pub destination: Option<String>,
    pub response: u16,
    pub affected_links: Vec<String>,
    pub content_revision: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlanRevision {
    pub tenant_id: String,
    pub site_key: String,
    pub revision: u64,
    pub checksum: String,
    pub dispatch_key: String,
    pub route: Option<RouteDecision>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PlanView {
    Pages,
    Menu,
    Assignments,
    Deferred,
    Routes,
    History,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SnapshotRef {
    pub revision: u64,
    pub checksum: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlanViewQuery {
    pub tenant_id: String,
    pub site_key: String,
    pub view: PlanView,
    pub revision: Option<u64>,
    pub snapshot: Option<SnapshotRef>,
    pub offset: u32,
    pub limit: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InventoryQuery {
    pub tenant_id: String,
    pub site_key: String,
    pub topic_key: Option<String>,
    pub market: Option<String>,
    pub locale: Option<String>,
    pub snapshot: Option<SnapshotRef>,
    pub offset: u32,
    pub limit: u16,
}

fn validate_window(snapshot: Option<&SnapshotRef>, offset: u32, limit: u16) -> Result<(), Failure> {
    if !(1..=50).contains(&limit)
        || (offset > 0 && snapshot.is_none())
        || snapshot.is_some_and(|s| {
            s.revision > i64::MAX as u64
                || s.checksum.len() != 64
                || !s.checksum.bytes().all(|b| b.is_ascii_hexdigit())
        })
    {
        return Err(Failure::InvalidInput);
    }
    Ok(())
}

impl PlanViewQuery {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        identity(tenant, &self.tenant_id, &self.site_key)?;
        if self.revision.is_some_and(|r| {
            r > i64::MAX as u64 || self.snapshot.as_ref().is_some_and(|s| s.revision != r)
        }) {
            return Err(Failure::InvalidInput);
        }
        validate_window(self.snapshot.as_ref(), self.offset, self.limit)
    }
}

impl InventoryQuery {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        identity(tenant, &self.tenant_id, &self.site_key)?;
        if self.topic_key.as_deref().is_some_and(|v| !site_key(v))
            || self.market.as_ref().is_some_and(|v| !label(v, 64))
            || self
                .locale
                .as_ref()
                .is_some_and(|v| !valid_locales(std::slice::from_ref(v)))
        {
            return Err(Failure::InvalidInput);
        }
        validate_window(self.snapshot.as_ref(), self.offset, self.limit)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InventoryItem {
    pub key: String,
    pub page_node_key: String,
    pub topic_key: String,
    pub market: String,
    pub locale: String,
    pub path: String,
    pub parent: Option<String>,
    pub lifecycle: String,
    pub content_revision: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HistoryEntry {
    pub revision: u64,
    pub reason: String,
    pub checksum: String,
    pub route: Option<RouteDecision>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlanViewPage {
    pub tenant_id: String,
    pub site_key: String,
    pub snapshot: SnapshotRef,
    pub total: u64,
    pub next_offset: Option<u32>,
    pub reason: Option<String>,
    pub experiment: Option<Experiment>,
    pub exceptions: Vec<String>,
    pub pages: Vec<PlanPage>,
    pub assignments: Vec<Assignment>,
    pub routes: Vec<RouteDecision>,
    pub history: Vec<HistoryEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InventoryPage {
    pub tenant_id: String,
    pub site_key: String,
    pub snapshot: SnapshotRef,
    pub total: u64,
    pub next_offset: Option<u32>,
    pub items: Vec<InventoryItem>,
}

pub struct AuthorPlanV2;
impl OwnerPureOperation for AuthorPlanV2 {
    fn evaluate(input: &AuthorRequest) -> Result<PlanAssessment, Failure> {
        input.changes.assess(&input.inventory)
    }
}

impl Operation for AuthorPlanV2 {
    type Input = AuthorRequest;
    type Output = PlanAssessment;
    type Failure = Failure;

    fn contract() -> OperationContract {
        let mut op = contract(
            "planning.site_plan.author",
            "seo_steps",
            &[("input", "planning.author_request")],
            ("output", "planning.assessment"),
            None,
        );
        op.reference = OperationRef {
            id: "planning.site_plan.author".into(),
            revision: 2,
        };
        op
    }
}

pub struct CommitPlanV2;
impl Operation for CommitPlanV2 {
    type Input = PlanChange;
    type Output = PlanRevision;
    type Failure = Failure;

    fn contract() -> OperationContract {
        let mut op = contract(
            "planning.site_plan.commit",
            "postgres_store",
            &[("changes", "planning.plan_change")],
            ("output", "planning.plan_revision"),
            Some("postgres.site_plan.commit_v2"),
        );
        op.reference = OperationRef {
            id: "planning.site_plan.commit".into(),
            revision: 2,
        };
        op
    }
}

pub struct CommitRouteV2;
impl Operation for CommitRouteV2 {
    type Input = RouteChange;
    type Output = PlanRevision;
    type Failure = Failure;

    fn contract() -> OperationContract {
        let mut op = contract(
            "planning.page_route.commit",
            "postgres_store",
            &[("input", "planning.route_change")],
            ("output", "planning.plan_revision"),
            Some("postgres.page_route.commit_v2"),
        );
        op.reference = OperationRef {
            id: "planning.page_route.commit".into(),
            revision: 2,
        };
        op
    }
}

pub struct ReadPlanV2;
impl Operation for ReadPlanV2 {
    type Input = PlanViewQuery;
    type Output = PlanViewPage;
    type Failure = Failure;

    fn contract() -> OperationContract {
        let mut op = contract(
            "planning.site_plan.read",
            "postgres_store",
            &[("input", "planning.view_query")],
            ("output", "planning.view_page"),
            Some("postgres.site_plan.read_v2"),
        );
        op.reference = OperationRef {
            id: "planning.site_plan.read".into(),
            revision: 2,
        };
        op
    }
}

pub struct ReadInventoryV2;
impl Operation for ReadInventoryV2 {
    type Input = InventoryQuery;
    type Output = InventoryPage;
    type Failure = Failure;

    fn contract() -> OperationContract {
        let mut op = contract(
            "planning.site_inventory.read",
            "postgres_store",
            &[("input", "planning.inventory_query")],
            ("output", "planning.inventory_snapshot"),
            Some("postgres.site_inventory.read_v2"),
        );
        op.reference = OperationRef {
            id: "planning.site_inventory.read".into(),
            revision: 2,
        };
        op
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proposal() -> PlanChange {
        PlanChange {
            tenant_id: "editor".into(),
            site_key: "guides".into(),
            expected_revision: 0,
            reason: "New section".into(),
            plan: SitePlan {
                pages: vec![PlanPage {
                    key: "home".into(),
                    topic_key: "guides".into(),
                    market: "GB".into(),
                    locale: "en".into(),
                    path: "/guide/".into(),
                    parent: None,
                    translation_group: None,
                    kind: AuthoredPageKindV1::Home,
                    intent: AuthoredIntentV1::Informational,
                    seo_title: "Guide".into(),
                    h1: "Start".into(),
                    breadcrumb: "Home".into(),
                    menu: None,
                    links: vec![],
                }],
                assignments: vec![],
                exceptions: vec![],
                experiment: None,
            },
        }
    }

    #[test]
    fn stable_identity_is_scoped_and_independent_of_editorial_fields() {
        let mut change = proposal();
        let key = change.projection("editor").unwrap()[0]
            .page_node_key
            .clone();
        let page = &mut change.plan.pages[0];
        page.seo_title = "New title".into();
        page.path = "/updated/".into();
        assert_eq!(change.projection("editor").unwrap()[0].page_node_key, key);
        change.site_key = "other".into();
        assert_ne!(change.projection("editor").unwrap()[0].page_node_key, key);
        assert!(matches!(
            change.projection("foreign"),
            Err(Failure::AdmissionDenied)
        ));
    }

    #[test]
    fn preview_reports_conflicts_and_writer_rejects_the_whole_change() {
        let mut change = proposal();
        let mut child = change.plan.pages[0].clone();
        child.key = "child".into();
        child.path = "/GUIDE".into();
        child.parent = Some("home".into());
        child.links.push("missing".into());
        change.plan.pages[0].parent = Some(child.key.clone());
        change.plan.pages.push(child);
        let issues = change.assess(&[]).unwrap().issues;
        for problem in [Problem::Cycle, Problem::DuplicateUrl, Problem::InvalidLink] {
            assert!(issues.iter().any(|issue| issue.problem == problem));
        }
        assert_eq!(change.validate("editor"), Err(Failure::InvalidInput));
    }

    #[test]
    fn inventory_continuation_needs_a_pinned_selection() {
        let mut query = InventoryQuery {
            tenant_id: "t".into(),
            site_key: "s".into(),
            topic_key: None,
            market: None,
            locale: None,
            limit: 10,
            offset: 10,
            snapshot: None,
        };
        assert_eq!(query.validate("t"), Err(Failure::InvalidInput));
        query.snapshot = Some(SnapshotRef {
            revision: 1,
            checksum: "f".repeat(64),
        });
        query.validate("t").unwrap();
        query.limit = 51;
        assert_eq!(query.validate("t"), Err(Failure::InvalidInput));
    }
}
