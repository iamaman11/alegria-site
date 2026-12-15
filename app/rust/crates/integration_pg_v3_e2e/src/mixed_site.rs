//! Same project, market and locale. No visa catalog or knowledge schema.
use planning_contracts::{
    author::SitePlanEditsV1,
    site_inventory::{SiteInventoryPageV1, SiteInventoryRequestV1},
    site_plan_read::SitePlanReadV1,
    site_project::{SiteProjectCommitV1, SiteProjectV1, SiteTopicCommitV1, SiteTopicV1},
    PlanningScopeV1, SitePlanReceiptV1, SiteSnapshotV1, TopicPlanningScopeV1,
};
use std::collections::BTreeMap;
use truth_domain::observation_contract::ObservationPageV1;

pub struct Edit {
    pub project: Option<SiteProjectCommitV1>,
    pub topic: Option<SiteTopicCommitV1>,
    pub read: SitePlanReadV1,
    pub edits: SitePlanEditsV1,
    pub inventory: SiteInventoryRequestV1,
}

pub async fn verify(
    tenant: &str,
    project: SiteProjectV1,
    [immigration, housing]: [SiteTopicV1; 2],
    [create, rent, revise]: [SitePlanEditsV1; 3],
    run: impl AsyncFn(
        Edit,
    ) -> (
        SiteSnapshotV1,
        SitePlanReceiptV1,
        SiteSnapshotV1,
        SiteInventoryPageV1,
    ),
) {
    let inventory = SiteInventoryRequestV1 {
        tenant_id: tenant.into(),
        site_key: project.site_key.clone(),
        topic_key: None,
        market: None,
        locale: None,
        page: ObservationPageV1 {
            after: None,
            limit: 20,
        },
    };
    let mut previous =
        BTreeMap::<String, planning_contracts::site_inventory::SiteInventoryRowV1>::new();
    for (topic, edits, initial, new_topic, expected_pages, expected_links, total) in [
        (&immigration, create, true, true, 5, 10, 5),
        (&housing, rent, false, true, 2, 2, 7),
        (&immigration, revise, false, false, 6, 13, 8),
    ] {
        assert_eq!(topic.site_key, project.site_key);
        let read = SitePlanReadV1 {
            tenant_id: tenant.into(),
            scope: PlanningScopeV1::Topic(TopicPlanningScopeV1 {
                site_key: project.site_key.clone(),
                topic_key: topic.topic_key.clone(),
                market: "us".into(),
                locale: project.locales[0].clone(),
                raw_scope_tuple: None,
                scope_signature: None,
            }),
        };
        let request = Edit {
            project: initial.then(|| SiteProjectCommitV1 {
                tenant_id: tenant.into(),
                expected_revision: 0,
                project: project.clone(),
            }),
            topic: new_topic.then(|| SiteTopicCommitV1 {
                tenant_id: tenant.into(),
                expected_revision: 0,
                topic: topic.clone(),
            }),
            read: read.clone(),
            edits,
            inventory: inventory.clone(),
        };
        let (before, saved, persisted, after) = run(request).await;
        read.validate_snapshot(&before).unwrap();
        read.validate_snapshot(&persisted).unwrap();
        assert!(matches!(persisted.scope, PlanningScopeV1::Topic(_)));
        assert_eq!(persisted.tree.page_nodes.len(), saved.page_count as usize);
        assert_eq!(persisted.links.links.len(), saved.link_count as usize);
        assert_eq!(before.tree.page_nodes.len(), if new_topic { 0 } else { 5 });
        assert_eq!(saved.scope_signature, read.scope.signature().unwrap());
        assert_eq!(
            (saved.page_count, saved.link_count),
            (expected_pages, expected_links)
        );
        after.validate_for(&inventory).unwrap();
        assert!(after.next_after.is_none());
        assert_eq!(after.pages.len(), total);
        let mut current = BTreeMap::new();
        for row in after.pages {
            assert_eq!(row.scope.locale, project.locales[0]);
            assert_eq!(row.scope.market, "us");
            let owner = if row.url_path.starts_with("/housing/") {
                &housing
            } else {
                &immigration
            };
            assert_eq!(row.scope.topic_key, owner.topic_key);
            assert!(current.insert(row.url_path.clone(), row).is_none());
        }
        for page in &persisted.tree.page_nodes {
            let row = &current[&page.canonical_url_path];
            assert_eq!(row.page_key, page.page_node_key);
            assert_eq!(row.scope.topic_key, topic.topic_key);
        }
        // Every existing row must survive a change in the other topic intact.
        for (path, old) in previous {
            if path == "/apply/" && !new_topic {
                assert!(!current.contains_key(&path));
                assert_eq!(current["/process/"].page_key, old.page_key);
            } else {
                assert_eq!(current[&path], old);
            }
        }
        previous = current;
    }
    for path in [
        "/",
        "/paths/",
        "/paths/family/",
        "/paths/work/",
        "/process/",
        "/renew/",
        "/housing/",
        "/housing/rent/",
    ] {
        assert!(previous.contains_key(path), "missing {path}");
    }
}
