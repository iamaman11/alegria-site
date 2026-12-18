//! Scoped template assignments on a pinned site plan. A preview compares
//! resolved design values, independent of CMS writes and browser rendering.
use crate::site_design::{
    design_reason_valid, design_revision_valid, ComponentStyleV2, ContentComponentV2,
    DesignFailureV1 as Failure, SiteDesignRevisionSummaryV1, SiteDesignScopeV1, SiteDesignV2,
    TypographyV2,
};
use planning_contracts::author::AuthoredPageKindV1;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const MAX_RULES: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "by", rename_all = "snake_case", deny_unknown_fields)]
pub enum Target {
    Page { key: String },
    Branch { root: String },
    Kind { kind: AuthoredPageKindV1 },
    Locale { locale: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Assignment {
    pub target: Target,
    pub template: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DesignAssignmentPatch {
    pub scope: SiteDesignScopeV1,
    pub expected_revision: u64,
    pub plan_revision: u64,
    pub reason: String,
    pub design: SiteDesignV2,
    /// Absent selectors survive a new shared design.
    pub set: Vec<Assignment>,
    pub remove: Vec<Target>,
}

impl DesignAssignmentPatch {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !self.scope.valid_for(tenant) {
            return Err(Failure::AdmissionDenied);
        }
        if self.expected_revision >= i64::MAX as u64
            || !design_revision_valid(self.plan_revision)
            || !design_reason_valid(&self.reason)
            || self.set.len() + self.remove.len() > MAX_RULES
        {
            return Err(Failure::InvalidInput);
        }
        self.design
            .validate()
            .map_err(|issue| Failure::Structure { issue })?;
        let mut seen = Vec::new();
        for target in self.set.iter().map(|r| &r.target).chain(&self.remove) {
            if seen.contains(&target) {
                return Err(Failure::InvalidInput);
            }
            seen.push(target);
        }
        for rule in &self.set {
            self.design
                .template(Some(&rule.template))
                .map_err(|issue| Failure::Structure { issue })?;
        }
        Ok(())
    }

    pub fn apply(
        &self,
        mut prior: Vec<Assignment>,
        pages: &[Page],
    ) -> Result<Vec<Assignment>, Failure> {
        for target in &self.remove {
            let index = prior
                .iter()
                .position(|a| a.target == *target)
                .ok_or(Failure::InvalidInput)?;
            prior.remove(index);
        }
        for rule in &self.set {
            match prior.iter_mut().find(|a| a.target == rule.target) {
                Some(previous) => *previous = rule.clone(),
                None => prior.push(rule.clone()),
            }
        }
        if prior.len() > MAX_RULES {
            return Err(Failure::InvalidInput);
        }
        for rule in &prior {
            self.design
                .template(Some(&rule.template))
                .map_err(|issue| Failure::Structure { issue })?;
            if !pages.iter().any(|page| match &rule.target {
                Target::Page { key } => page.key == *key,
                Target::Branch { root } => page.key == *root,
                Target::Kind { kind } => page.kind == *kind,
                Target::Locale { locale } => page.locale == *locale,
            }) {
                return Err(Failure::InvalidInput);
            }
        }
        Ok(prior)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DesignRevision {
    pub scope: SiteDesignScopeV1,
    pub summary: SiteDesignRevisionSummaryV1,
    pub plan_revision: u64,
    pub assignments: Vec<Assignment>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DesignQuery {
    pub scope: SiteDesignScopeV1,
    /// Zero addresses the empty design before the first commit.
    pub revision: u64,
    /// Omit for a stored assignment to recover its immutable plan.
    pub plan_revision: Option<u64>,
    pub page: Option<String>,
    pub preview: Option<DesignAssignmentPatch>,
    pub widths_px: Vec<u16>,
    pub offset: u32,
    pub limit: u16,
}

impl DesignQuery {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !self.scope.valid_for(tenant) {
            return Err(Failure::AdmissionDenied);
        }
        if self.revision > i64::MAX as u64
            || self
                .plan_revision
                .is_some_and(|p| !design_revision_valid(p))
            || !(1..=50).contains(&self.limit)
            || !(1..=4).contains(&self.widths_px.len())
            || self.widths_px.iter().any(|w| !(240..=7680).contains(w))
            || self.widths_px.windows(2).any(|p| p[0] >= p[1])
            || (self.revision == 0 && self.preview.is_none())
            || self
                .page
                .as_ref()
                .is_some_and(|p| p.is_empty() || self.offset != 0)
        {
            return Err(Failure::InvalidInput);
        }
        if let Some(patch) = &self.preview {
            patch.validate(tenant)?;
            if patch.scope != self.scope
                || patch.expected_revision != self.revision
                || Some(patch.plan_revision) != self.plan_revision
            {
                return Err(Failure::InvalidInput);
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Page {
    pub key: String,
    pub parent: Option<String>,
    pub locale: String,
    pub kind: AuthoredPageKindV1,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Screen {
    pub width_px: u16,
    pub grid: String,
    pub columns: u8,
    pub changed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PageDesign {
    pub page: String,
    pub template: String,
    pub source: Option<Target>,
    pub screens: Vec<Screen>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DesignView {
    pub scope: SiteDesignScopeV1,
    pub revision: u64,
    pub plan_revision: u64,
    pub preview: bool,
    pub assignments: Vec<Assignment>,
    pub pages: Vec<PageDesign>,
    pub total: usize,
    pub next_offset: Option<u32>,
}

fn typography_equal(
    a: &SiteDesignV2,
    x: &TypographyV2,
    b: &SiteDesignV2,
    y: &TypographyV2,
) -> bool {
    x == y
        && a.fonts[&x.font] == b.fonts[&y.font]
        && a.colors[&x.foreground] == b.colors[&y.foreground]
        && a.colors[&x.background] == b.colors[&y.background]
}

fn component_equal(
    a: &SiteDesignV2,
    x: &ComponentStyleV2,
    b: &SiteDesignV2,
    y: &ComponentStyleV2,
) -> bool {
    x == y
        && a.spacing_px[&x.padding] == b.spacing_px[&y.padding]
        && a.spacing_px[&x.gap] == b.spacing_px[&y.gap]
        && a.radius_px[&x.radius] == b.radius_px[&y.radius]
        && typography_equal(
            a,
            &a.typography[&x.typography],
            b,
            &b.typography[&y.typography],
        )
}

struct Selection<'a> {
    design: &'a SiteDesignV2,
    name: &'a str,
    source: Option<&'a Target>,
}

impl Selection<'_> {
    fn grid(&self, width: u16) -> &crate::site_design::ResponsiveGridV2 {
        let grid = &self.design.grid;
        &grid[grid.partition_point(|g| g.min_width_px <= width) - 1]
    }

    fn same_style(&self, prior: &Selection<'_>) -> bool {
        let (a, b) = (self.design, prior.design);
        let (x, y) = (&a.templates[self.name], &b.templates[prior.name]);
        self.name == prior.name
            && x.header == y.header
            && x.navigation == y.navigation
            && x.footer == y.footer
            && typography_equal(
                a,
                &a.typography[&x.body_typography],
                b,
                &b.typography[&y.body_typography],
            )
            && ContentComponentV2::ALL.iter().all(|k| {
                component_equal(
                    a,
                    x.components.get(k).unwrap_or(&a.components[k]),
                    b,
                    y.components.get(k).unwrap_or(&b.components[k]),
                )
            })
    }
}

fn select<'a>(
    page: &Page,
    pages: &BTreeMap<&str, &Page>,
    rules: &'a [Assignment],
    design: &'a SiteDesignV2,
) -> Result<Selection<'a>, Failure> {
    let mut rule = rules
        .iter()
        .find(|r| matches!(&r.target, Target::Page{key} if *key == page.key));
    let mut current = Some(page);
    let mut seen = BTreeSet::new();
    while rule.is_none() {
        let Some(node) = current else { break };
        if !seen.insert(&node.key) {
            return Err(Failure::ReceiptInvalid);
        }
        rule = rules
            .iter()
            .find(|r| matches!(&r.target, Target::Branch{root} if *root == node.key));
        current = node
            .parent
            .as_ref()
            .map(|k| {
                pages
                    .get(k.as_str())
                    .copied()
                    .ok_or(Failure::ReceiptInvalid)
            })
            .transpose()?;
    }
    let rule = rule
        .or_else(|| {
            rules
                .iter()
                .find(|r| matches!(&r.target, Target::Locale{locale} if *locale == page.locale))
        })
        .or_else(|| {
            rules
                .iter()
                .find(|r| matches!(&r.target, Target::Kind{kind} if *kind == page.kind))
        });
    let name = rule.map_or(&design.default_template, |r| &r.template);
    design
        .template(Some(name))
        .map_err(|_| Failure::ReceiptInvalid)?;
    Ok(Selection {
        design,
        name,
        source: rule.map(|r| &r.target),
    })
}

impl DesignQuery {
    pub fn resolve(
        &self,
        bound_plan: Option<u64>,
        prior: Option<&SiteDesignV2>,
        rules: Vec<Assignment>,
        pages: &[Page],
    ) -> Result<DesignView, Failure> {
        self.validate(&self.scope.tenant_id)?;
        let plan_revision = self
            .plan_revision
            .or(bound_plan)
            .ok_or(Failure::RevisionConflict)?;
        if self.preview.is_none() && bound_plan.is_some_and(|p| p != plan_revision) {
            return Err(Failure::RevisionConflict);
        }
        if let Some(spec) = prior {
            spec.validate().map_err(|_| Failure::ReceiptInvalid)?;
        }
        if prior.is_some() != (self.revision != 0) {
            return Err(Failure::RevisionConflict);
        }
        let (design, assignments) = if let Some(patch) = &self.preview {
            (&patch.design, patch.apply(rules.clone(), pages)?)
        } else {
            (prior.ok_or(Failure::RevisionConflict)?, rules.clone())
        };
        let index: BTreeMap<_, _> = pages.iter().map(|p| (p.key.as_str(), p)).collect();
        let candidates: Vec<_> = if let Some(key) = &self.page {
            vec![*index.get(key.as_str()).ok_or(Failure::InvalidInput)?]
        } else {
            pages.iter().collect()
        };
        let mut results = Vec::new();
        for page in candidates
            .iter()
            .skip(self.offset as usize)
            .take(self.limit.into())
        {
            let next = select(page, &index, &assignments, design)?;
            let previous = prior.map(|d| select(page, &index, &rules, d)).transpose()?;
            let changed =
                self.preview.is_some() && previous.as_ref().is_none_or(|old| !next.same_style(old));
            let screens = self
                .widths_px
                .iter()
                .map(|&width_px| {
                    let grid = next.grid(width_px);
                    let changed = changed
                        || self.preview.is_some()
                            && previous.as_ref().is_some_and(|old| {
                                let before = old.grid(width_px);
                                before != grid
                                    || old.design.spacing_px[&before.gutter]
                                        != design.spacing_px[&grid.gutter]
                                    || old.design.spacing_px[&before.gap]
                                        != design.spacing_px[&grid.gap]
                            });
                    Screen {
                        width_px,
                        grid: grid.key.clone(),
                        columns: grid.columns,
                        changed,
                    }
                })
                .collect();
            results.push(PageDesign {
                page: page.key.clone(),
                template: next.name.into(),
                source: next.source.cloned(),
                screens,
            });
        }
        let end = self.offset as usize + results.len();
        Ok(DesignView {
            scope: self.scope.clone(),
            revision: self.revision,
            plan_revision,
            preview: self.preview.is_some(),
            assignments,
            pages: results,
            total: candidates.len(),
            next_offset: (end < candidates.len()).then_some(end as u32),
        })
    }
}

#[cfg(test)]
mod tests;
