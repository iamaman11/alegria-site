//! Read-only projection of an evaluated plan. Identity survives URL changes.
use crate::{IaBuildOutputV1, LinkPlanOutputV1, SiteChangesV1, TopicPlanningScopeV1};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Authoring accepts only a topic snapshot. The versioned operation still
/// understands historical snapshots for existing executions and replay.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TopicPlanPreviewInputV1 {
    pub current: TopicPlanSnapshotV1,
    pub edits: super::SitePlanEditsV1,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TopicPlanSnapshotV1 {
    pub scope: TopicPlanningScopeV1,
    pub tree: IaBuildOutputV1,
    pub links: LinkPlanOutputV1,
    pub published_page_keys: Vec<String>,
}

#[derive(Serialize, JsonSchema)]
pub struct SitePlanPreview<'a> {
    pub pages: Vec<Change<'a, Page<'a>>>,
    pub links: Vec<Change<'a, Link<'a>>>,
    pub retired_page_keys: &'a [String],
    pub orphan_page_keys: &'a [String],
    pub conflict_keys: &'a [String],
}

#[derive(Serialize, JsonSchema)]
pub struct Change<'a, T> {
    pub key: &'a str,
    pub before: Option<T>,
    pub after: Option<T>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Page<'a> {
    pub url_path: &'a str,
    pub parent_key: &'a str,
    pub menu_group: &'a str,
    pub depth: u32,
    pub lifecycle: &'a str,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Link<'a> {
    pub from: &'a str,
    pub to: &'a str,
    pub from_path: Option<&'a str>,
    pub to_path: Option<&'a str>,
    pub role: &'a str,
    pub status: &'a str,
    pub required: bool,
}

fn pages(tree: &IaBuildOutputV1) -> BTreeMap<&str, Page<'_>> {
    tree.page_nodes
        .iter()
        .map(|page| {
            (
                page.page_node_key.as_str(),
                Page {
                    url_path: &page.canonical_url_path,
                    parent_key: &page.parent_page_node_key,
                    menu_group: &page.menu_group,
                    depth: page.hierarchy_depth,
                    lifecycle: &page.lifecycle_state,
                },
            )
        })
        .collect()
}

fn links<'a>(
    plan: &'a LinkPlanOutputV1,
    pages: &BTreeMap<&str, Page<'a>>,
) -> BTreeMap<&'a str, Link<'a>> {
    plan.links
        .iter()
        .map(|link| {
            (
                link.key.as_str(),
                Link {
                    from: &link.source_key,
                    to: &link.target_key,
                    from_path: pages
                        .get(link.source_key.as_str())
                        .map(|page| page.url_path),
                    to_path: pages
                        .get(link.target_key.as_str())
                        .map(|page| page.url_path),
                    role: &link.role,
                    status: &link.status,
                    required: link.required,
                },
            )
        })
        .collect()
}

fn changed<'a, T: PartialEq + Copy>(
    old: BTreeMap<&'a str, T>,
    new: BTreeMap<&'a str, T>,
) -> Vec<Change<'a, T>> {
    let keys: BTreeSet<_> = old.keys().chain(new.keys()).copied().collect();
    keys.into_iter()
        .filter_map(|key| {
            let before = old.get(key).copied();
            let after = new.get(key).copied();
            (before != after).then_some(Change { key, before, after })
        })
        .collect()
}

pub fn preview(changes: &SiteChangesV1) -> SitePlanPreview<'_> {
    let current = &changes.source.current;
    let before = pages(&current.tree);
    let after = pages(&changes.tree);
    SitePlanPreview {
        links: changed(
            links(&current.links, &before),
            links(&changes.links, &after),
        ),
        pages: changed(before, after),
        retired_page_keys: &changes.retired_page_keys,
        orphan_page_keys: &changes.orphan_page_keys,
        conflict_keys: &changes.conflict_keys,
    }
}
