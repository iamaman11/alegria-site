//! #150 scale baseline for mandatory links, independent of semantic search,
//! providers, graph materialization and release limits.
use planning_domain::link_recommendation::{recommend_required_links, LinkPage};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

fn inventory(size: usize) -> Vec<LinkPage> {
    (0..size)
        .map(|n| {
            // Reuse identifiers deliberately. A join on the page key alone
            // would connect the two sites, even when both trees look valid.
            let (scope, locale, family, fanout) = if n % 2 == 0 {
                ("parts", "de", "ersatzteile", 8)
            } else {
                ("travel", "ru", "поездки", 3)
            };
            let index = n / 2;
            let slug = format!("{family}-{index}");
            LinkPage {
                key: format!("page-{index}"),
                scope: scope.into(),
                page_type: "detail_page".into(),
                lifecycle_state: "published".into(),
                url_path: format!("/{locale}/{slug}/"),
                canonical_slug: slug,
                url_family: family.into(),
                parent_key: if index == 0 {
                    String::new()
                } else {
                    format!("page-{}", (index - 1) / fanout)
                },
                cluster_key: family.into(),
            }
        })
        .collect()
}

#[test]
fn mandatory_links_match_full_inventory_across_sites() {
    for size in [65, 513, 10_000, 100_000] {
        let mut pages = inventory(size);
        pages.reverse();
        let mut expected = BTreeSet::new();
        for page in &pages {
            if !page.parent_key.is_empty() {
                let site = page.scope.as_str();
                let parent = page.parent_key.as_str();
                let child = page.key.as_str();
                expected.insert((site, parent, child));
                expected.insert((site, child, parent));
            }
        }
        let start = Instant::now();
        let links = recommend_required_links(&pages, &BTreeMap::new());
        eprintln!(
            "pages={size} links={} generation_ms={}",
            links.len(),
            start.elapsed().as_millis()
        );
        assert_eq!(links.len(), 2 * (size - 2));
        for link in &links {
            assert!(link.required);
            assert!(expected.remove(&(
                link.scope.as_str(),
                link.source_key.as_str(),
                link.target_key.as_str()
            )));
        }
        assert!(expected.is_empty());
    }
}
