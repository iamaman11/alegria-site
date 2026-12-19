//! Page evidence from a verified candidate. Route effects are projected
//! against its own files. No provider status or publication is inferred.
use super::*;
use crate::{
    cms_content::{ContentLinkV1, InlineContentV1},
    publishing_contracts::PublishingFailureV1 as F,
};
use planning_contracts::site_architecture::PlanPage;
use scraper::{ElementRef, Html, Selector};
use url::Url;
pub(crate) mod seo;
pub use seo::Metadata;

fn sel(s: &str) -> Selector {
    Selector::parse(s).expect("static Astro selector")
}
fn normal(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}
fn label(el: ElementRef<'_>) -> String {
    normal(&el.text().collect::<String>())
}
fn path(s: &str) -> &str {
    if s == "/" {
        s
    } else {
        s.trim_end_matches('/')
    }
}

/// The CDP interceptor and static extractor resolve relative links against
/// this exact, non-routable document address.
pub fn private_document_url(route: &str) -> Result<Url, F> {
    if !content_url_path_valid(route) {
        return Err(F::InvalidPath);
    }
    Url::parse("https://preview.invalid/")
        .and_then(|o| o.join(route))
        .map_err(|_| F::InvalidPath)
}

pub fn check_release_metadata(
    doc: &Html,
    page: &AstroPageSnapshotV1,
    origin: &str,
) -> Result<(), F> {
    if seo::inspect(doc, page, Some(origin)).issues.is_empty() {
        Ok(())
    } else {
        Err(F::ContentMismatch)
    }
}

#[derive(Deserialize)]
pub struct PlanIdentity {
    pub page_node_key: String,
}
pub struct PreviewPlan {
    pub pages: Vec<PlanPage>,
    pub identities: BTreeMap<String, PlanIdentity>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Issue {
    Title,
    Heading,
    Description,
    Robots,
    Language,
    BaseUrl,
    Canonical,
    StructuredData,
    InvalidJsonLd,
    GraphMismatch,
    PlanTitle,
    PlanHeading,
    PlanRoute,
    PlanLocale,
    RouteConflict,
    Breadcrumbs,
    Menu,
    DuplicateAnchor,
    MissingAnchor,
    EmptyAnchorText,
    InvalidHref,
    MissingTarget,
    Gone,
    Redirect,
    MissingPlannedLink,
    UnplannedLink,
    MissingAuthoredLink,
    UnexpectedLink,
    AnchorText,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Destination {
    Page,
    Redirect,
    Gone,
    Missing,
    Asset,
    ExternalUnchecked,
    Invalid,
    NotRendered,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Zone {
    Header,
    Footer,
    Menu,
    Breadcrumb,
    Navigation,
    Body,
    Content,
    Route,
}
impl Zone {
    fn editorial(self) -> bool {
        matches!(self, Self::Content | Self::Body)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Transition {
    pub zone: Zone,
    pub block_key: Option<String>,
    pub text: String,
    pub href: Option<String>,
    pub fragment: Option<String>,
    pub destination: Destination,
    pub final_path: Option<String>,
    pub page_key: Option<String>,
    pub revision_id: Option<String>,
    pub planned: bool,
    pub plan_path: Option<String>,
    pub locale_mismatch: Option<[String; 2]>,
    pub authored_text: Option<String>,
    pub issues: Vec<Issue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PageAudit {
    pub plan_revision: u64,
    pub plan_key: String,
    pub plan_title: String,
    pub plan_h1: String,
    pub plan_path: String,
    pub plan_parent: Option<String>,
    pub routes_checked: u32,
    pub metadata: Metadata,
    pub anchors: Vec<String>,
    pub issues: Vec<Issue>,
    pub rendered: u32,
    pub planned: u32,
    pub reached: u32,
    pub total_rows: u32,
    pub next_offset: Option<u32>,
    pub transitions: Vec<Transition>,
    /// Absolute row numbers in this window. Q01 also receives page issues.
    pub g07_rows: Vec<u32>,
    pub q01_rows: Vec<u32>,
    pub total_findings: u32,
}

fn anchors(doc: &Html) -> BTreeMap<String, u32> {
    let mut ids = BTreeMap::new();
    for el in doc.select(&sel("[id],a[name]")) {
        let id = el.attr("id");
        for key in [
            id,
            el.attr("name")
                .filter(|n| Some(*n) != id && el.value().name() == "a"),
        ]
        .into_iter()
        .flatten()
        {
            *ids.entry(key.into()).or_default() += 1;
        }
    }
    ids
}

type Authored = BTreeMap<(String, String), Vec<String>>;
fn authored(page: &AstroPageSnapshotV1) -> Authored {
    let mut expected = Authored::new();
    for block in &page.revision.content.blocks {
        let mut add = |target: &ContentLinkV1, text: &str| {
            if let ContentLinkV1::Page { page_key } = target {
                expected
                    .entry((block.key.clone(), page_key.clone()))
                    .or_default()
                    .push(normal(text));
            }
        };
        let mut inline = |runs: &[InlineContentV1]| {
            for run in runs {
                if let InlineContentV1::Link { text, target } = run {
                    add(target, text);
                }
            }
        };
        match &block.body {
            ContentBlockBodyV1::Text { runs } => inline(runs),
            ContentBlockBodyV1::List { items, .. } => {
                for row in items {
                    inline(row);
                }
            }
            ContentBlockBodyV1::Faq { items } => {
                for row in items {
                    inline(&row.answer);
                }
            }
            ContentBlockBodyV1::Cards { cards } => {
                for card in cards {
                    add(&card.target, &card.title);
                }
            }
            ContentBlockBodyV1::CallToAction { target, label } => add(target, label),
            _ => {}
        }
    }
    expected
}

fn zone(el: ElementRef<'_>) -> (Zone, Option<String>) {
    for parent in el.ancestors().filter_map(ElementRef::wrap) {
        if let Some(key) = parent.attr("data-block") {
            return (Zone::Content, Some(key.into()));
        }
        match parent.value().name() {
            "header" => return (Zone::Header, None),
            "footer" => return (Zone::Footer, None),
            "nav" => {
                return (
                    match parent.attr("aria-label") {
                        Some("Breadcrumb") => Zone::Breadcrumb,
                        Some("Site") => Zone::Menu,
                        _ => Zone::Navigation,
                    },
                    None,
                )
            }
            _ => {}
        }
    }
    (Zone::Body, None)
}

fn decoded(raw: &str) -> Option<String> {
    percent_encoding::percent_decode_str(raw)
        .decode_utf8()
        .ok()
        .map(|s| s.into_owned())
}

struct Routes<'a> {
    pages: BTreeMap<&'a str, &'a AstroPageSnapshotV1>,
    effects: BTreeMap<String, Option<String>>,
    ids: BTreeMap<String, BTreeMap<String, u32>>,
    files: &'a BTreeMap<String, AstroFileObservationV1>,
}

impl Routes<'_> {
    fn collect_links(
        &mut self,
        doc: &Html,
        page: &AstroPageSnapshotV1,
        planned: &BTreeSet<&String>,
        expected: &mut Authored,
        reached: &mut BTreeSet<String>,
        read: &mut impl FnMut(&str) -> Result<String, F>,
    ) -> Result<Vec<Transition>, F> {
        let url = private_document_url(&page.url_path)?;
        let base = match doc.select(&sel("base[href]")).next() {
            Some(el) => el.attr("href").and_then(|h| url.join(h).ok()),
            None => Some(url),
        };
        let mut rows = vec![];
        for el in doc.select(&sel("body a[href],body area[href]")) {
            let (zone, block_key) = zone(el);
            let mut row = Transition {
                zone,
                block_key,
                text: label(el),
                href: el.attr("href").map(String::from),
                fragment: None,
                destination: Destination::Invalid,
                final_path: None,
                page_key: None,
                revision_id: None,
                planned: false,
                plan_path: None,
                locale_mismatch: None,
                authored_text: None,
                issues: vec![],
            };
            if row.text.is_empty() {
                row.text = normal(el.attr("aria-label").or(el.attr("alt")).unwrap_or(""));
            }
            if row.text.is_empty() {
                row.issues.push(Issue::EmptyAnchorText);
            }
            self.resolve(&mut row, base.as_ref(), read)?;
            if let Some(key) = &row.page_key {
                row.planned = planned.contains(key);
                if zone.editorial()
                    && !(key == &page.revision.page.page_key && row.fragment.is_some())
                {
                    if !row.issues.iter().any(|i| {
                        matches!(
                            i,
                            Issue::MissingAnchor | Issue::DuplicateAnchor | Issue::InvalidHref
                        )
                    }) {
                        reached.insert(key.clone());
                    }
                    if !row.planned {
                        row.issues.push(Issue::UnplannedLink);
                    }
                    let labels = row
                        .block_key
                        .as_ref()
                        .and_then(|block| expected.get_mut(&(block.clone(), key.clone())));
                    if let Some(labels) = labels.filter(|l| !l.is_empty()) {
                        let i = labels.iter().position(|v| v == &row.text).unwrap_or(0);
                        let text = labels.remove(i);
                        if text != row.text {
                            row.issues.push(Issue::AnchorText);
                        }
                        row.authored_text = Some(text);
                    } else {
                        row.issues.push(Issue::UnexpectedLink);
                    }
                }
            }
            rows.push(row);
        }

        Ok(rows)
    }

    fn resolve(
        &mut self,
        row: &mut Transition,
        base: Option<&Url>,
        read: &mut impl FnMut(&str) -> Result<String, F>,
    ) -> Result<(), F> {
        let target = row
            .href
            .as_deref()
            .filter(|h| !h.trim().is_empty())
            .and_then(|h| base?.join(h).ok())
            .filter(|url| {
                url.scheme() == "https" && url.username().is_empty() && url.password().is_none()
            });
        let Some(url) = target else {
            row.issues.push(Issue::InvalidHref);
            return Ok(());
        };
        if url.origin().ascii_serialization() != "https://preview.invalid" {
            row.destination = Destination::ExternalUnchecked;
            return Ok(());
        }
        let raw = url.path();
        let lower = raw.to_ascii_lowercase();
        let Some(address) = decoded(raw).filter(|s| {
            !lower.contains("%2f") && !lower.contains("%5c") && content_url_path_valid(s)
        }) else {
            row.issues.push(Issue::InvalidHref);
            return Ok(());
        };
        let mut route = path(&address);
        row.fragment = url.fragment().filter(|s| !s.is_empty()).and_then(decoded);
        if url.fragment().is_some_and(|s| !s.is_empty()) && row.fragment.is_none() {
            row.issues.push(Issue::InvalidHref);
        }
        if let Some(effect) = self.effects.get(route) {
            let Some(to) = effect else {
                row.destination = Destination::Gone;
                row.issues.push(Issue::Gone);
                return Ok(());
            };
            route = to;
            row.issues.push(Issue::Redirect);
        }
        let Some(page) = self.pages.get(route) else {
            if address.starts_with("/_alegria/") && self.files.contains_key(&address[1..]) {
                row.destination = Destination::Asset;
                row.final_path = Some(address);
            } else {
                row.destination = Destination::Missing;
                row.issues.push(Issue::MissingTarget);
            }
            return Ok(());
        };
        row.destination = if row.issues.contains(&Issue::Redirect) {
            Destination::Redirect
        } else {
            Destination::Page
        };
        row.final_path = Some(page.url_path.clone());
        row.page_key = Some(page.revision.page.page_key.clone());
        row.revision_id = Some(page.revision.revision_id.clone());
        if let Some(fragment) = &row.fragment {
            if !self.ids.contains_key(route) {
                let html = read(&page.url_path)?;
                self.ids
                    .insert(route.to_owned(), anchors(&Html::parse_document(&html)));
            }
            match self.ids[route].get(fragment) {
                Some(1) => {}
                None if fragment.eq_ignore_ascii_case("top") => {}
                None => row.issues.push(Issue::MissingAnchor),
                _ => row.issues.push(Issue::DuplicateAnchor),
            }
        }
        Ok(())
    }
}

fn absent(
    key: String,
    block_key: Option<String>,
    authored_text: Option<String>,
    planned: bool,
    issue: Issue,
) -> Transition {
    Transition {
        zone: Zone::Content,
        block_key,
        text: String::new(),
        href: None,
        fragment: None,
        destination: Destination::NotRendered,
        final_path: None,
        page_key: Some(key),
        revision_id: None,
        planned,
        plan_path: None,
        locale_mismatch: None,
        authored_text,
        issues: vec![issue],
    }
}

impl PreviewPlan {
    fn identity(&self, key: &str) -> Result<&String, F> {
        self.identities
            .get(key)
            .map(|id| &id.page_node_key)
            .ok_or(F::IdentityMismatch)
    }

    fn check_navigation(
        &self,
        plan: &PlanPage,
        bound: &BTreeMap<&String, &PlanPage>,
        rows: &[Transition],
        issues: &mut Vec<Issue>,
    ) -> Result<(), F> {
        let mut trail = vec![];
        let mut cursor = plan;
        while let Some(parent) = &cursor.parent {
            if trail.len() >= bound.len() {
                return Err(F::IdentityMismatch);
            }
            cursor = bound
                .get(self.identity(parent)?)
                .ok_or(F::IdentityMismatch)?;
            trail.push(cursor);
        }
        trail.reverse();
        if !trail.is_empty() {
            trail.push(plan);
        }
        let matches = |zone: Zone, list: Vec<&PlanPage>| -> Result<bool, F> {
            let mut links = rows.iter().filter(|row| row.zone == zone);
            for item in list {
                let text = if zone == Zone::Menu {
                    &item.menu.as_ref().ok_or(F::IdentityMismatch)?.label
                } else {
                    &item.breadcrumb
                };
                let key = self.identity(&item.key)?;
                if !links.next().is_some_and(|row| {
                    row.page_key.as_ref() == Some(key) && row.text == normal(text)
                }) {
                    return Ok(false);
                }
            }
            Ok(links.next().is_none())
        };
        if !matches(Zone::Breadcrumb, trail)? {
            issues.push(Issue::Breadcrumbs);
        }
        let mut menu: Vec<_> = self
            .pages
            .iter()
            .filter(|p| p.menu.is_some() && p.market == plan.market && p.locale == plan.locale)
            .collect();
        menu.sort_by_key(|p| p.menu.as_ref().map(|m| (&m.group, !m.pinned, m.position)));
        if !menu.is_empty() && !matches(Zone::Menu, menu)? {
            issues.push(Issue::Menu);
        }

        Ok(())
    }

    pub fn inspect(
        &self,
        snapshot: &AstroSiteSnapshotV1,
        files: &BTreeMap<String, AstroFileObservationV1>,
        preview: &pinned::PreviewReceipt,
        plan_revision: u64,
        html: &str,
        mut read: impl FnMut(&str) -> Result<String, F>,
    ) -> Result<PageAudit, F> {
        let tenant = &snapshot.design.scope.tenant_id;
        let mut issues = vec![];
        let pages: BTreeMap<_, _> = snapshot
            .pages
            .iter()
            .map(|p| (&p.revision.page.page_key, p))
            .collect();
        let page = *pages
            .get(&preview.request.page.page_key)
            .ok_or(F::IdentityMismatch)?;
        let mut routes = Routes {
            pages: pages.values().map(|p| (path(&p.url_path), *p)).collect(),
            files,
            effects: BTreeMap::new(),
            ids: BTreeMap::new(),
        };
        match snapshot.release_route_effects(tenant) {
            Ok(effects) => {
                for effect in effects {
                    match effect {
                        AstroRouteEffectV1::PermanentRedirect { from_path, to_path } => {
                            routes.effects.insert(from_path, Some(to_path))
                        }
                        AstroRouteEffectV1::Gone { path } => routes.effects.insert(path, None),
                    };
                }
            }
            Err(_) => issues.push(Issue::RouteConflict),
        }
        let mut bound = BTreeMap::new();
        let mut route_issues = Vec::new();
        let mut plan = None;
        for p in &self.pages {
            let key = self.identity(&p.key)?;
            let target = pages.get(key).ok_or(F::IdentityMismatch)?;
            if bound.insert(key, p).is_some() {
                return Err(F::IdentityMismatch);
            }
            if key == &page.revision.page.page_key {
                plan = Some(p);
            }
            let mut mismatches = Vec::new();
            if path(&p.path) != path(&target.url_path) {
                mismatches.push(Issue::PlanRoute);
            }
            if p.locale != target.locale {
                mismatches.push(Issue::PlanLocale);
            }
            if !mismatches.is_empty() {
                route_issues.push(Transition {
                    zone: Zone::Route,
                    block_key: None,
                    text: String::new(),
                    href: None,
                    fragment: None,
                    destination: Destination::Page,
                    final_path: Some(target.url_path.clone()),
                    page_key: Some(key.clone()),
                    revision_id: Some(target.revision.revision_id.clone()),
                    planned: false,
                    plan_path: Some(p.path.clone()),
                    locale_mismatch: (p.locale != target.locale)
                        .then(|| [p.locale.clone(), target.locale.clone()]),
                    authored_text: None,
                    issues: mismatches,
                });
            }
        }
        if bound.len() != pages.len() || bound.len() != self.identities.len() {
            return Err(F::IdentityMismatch);
        }
        let plan = plan.ok_or(F::IdentityMismatch)?;
        let planned = plan
            .links
            .iter()
            .map(|k| self.identity(k))
            .collect::<Result<BTreeSet<_>, _>>()?;
        let doc = Html::parse_document(html);
        let metadata = seo::inspect(&doc, page, None);
        if normal(&plan.seo_title) != normal(&preview.title) {
            issues.push(Issue::PlanTitle);
        }
        if normal(&plan.h1) != metadata.h1 {
            issues.push(Issue::PlanHeading);
        }
        let ids = anchors(&doc);
        if ids.values().any(|n| *n != 1) {
            issues.push(Issue::DuplicateAnchor);
        }
        let anchors = ids.keys().cloned().collect();
        routes.ids.insert(path(&page.url_path).into(), ids);
        let mut expected = authored(page);
        let mut reached = BTreeSet::new();
        let mut rows =
            routes.collect_links(&doc, page, &planned, &mut expected, &mut reached, &mut read)?;
        let rendered = rows.len() as u32;
        let design = &snapshot.design.design;
        if design
            .templates
            .get(page.template.as_ref().unwrap_or(&design.default_template))
            .ok_or(F::IdentityMismatch)?
            .navigation
        {
            self.check_navigation(plan, &bound, &rows, &mut issues)?;
        }
        for key in &planned {
            if !reached.contains(*key) {
                rows.push(absent(
                    (*key).clone(),
                    None,
                    None,
                    true,
                    Issue::MissingPlannedLink,
                ));
            }
        }
        for ((block, key), labels) in expected {
            for text in labels {
                rows.push(absent(
                    key.clone(),
                    Some(block.clone()),
                    Some(text),
                    planned.contains(&key),
                    Issue::MissingAuthoredLink,
                ));
            }
        }
        rows.extend(route_issues);
        let total_findings = (issues.len()
            + metadata.issues.len()
            + rows.iter().map(|r| r.issues.len()).sum::<usize>())
            as u32;
        let total_rows = rows.len() as u32;
        let start = preview.request.audit_offset.unwrap_or(0);
        if start > 0 && start >= total_rows {
            return Err(F::InvalidInput);
        }
        // Long, escaped inline runs must still fit through the owner ledger
        // alongside the HTML chunk and legacy link sample.
        let mut transitions = Vec::new();
        for mut row in rows.into_iter().skip(start as usize).take(16) {
            if let Some(key) = &row.page_key {
                row.plan_path = Some(bound.get(key).ok_or(F::IdentityMismatch)?.path.clone());
                row.revision_id = Some(
                    pages
                        .get(key)
                        .ok_or(F::IdentityMismatch)?
                        .revision
                        .revision_id
                        .clone(),
                );
            }
            transitions.push(row);
            if operation_protocol::enforce_json_budget(&transitions, 20 * 1024, "Astro transitions")
                .is_err()
            {
                transitions.pop();
                if transitions.is_empty() {
                    return Err(F::InputTooLarge);
                }
                break;
            }
        }
        let end = start + transitions.len() as u32;
        let mut g07_rows = vec![];
        let mut q01_rows = vec![];
        for (index, row) in transitions.iter().enumerate() {
            if !row.issues.is_empty() {
                q01_rows.push(start + index as u32);
                if row.zone.editorial() {
                    g07_rows.push(start + index as u32);
                }
            }
        }
        Ok(PageAudit {
            plan_revision,
            plan_key: plan.key.clone(),
            plan_title: plan.seo_title.clone(),
            plan_h1: plan.h1.clone(),
            plan_path: plan.path.clone(),
            plan_parent: plan.parent.clone(),
            routes_checked: pages.len() as u32,
            metadata,
            anchors,
            issues,
            rendered,
            planned: planned.len() as u32,
            reached: planned.iter().filter(|k| reached.contains(**k)).count() as u32,
            total_rows,
            next_offset: (end < total_rows).then_some(end),
            transitions,
            g07_rows,
            q01_rows,
            total_findings,
        })
    }
}

#[cfg(test)]
mod tests;
