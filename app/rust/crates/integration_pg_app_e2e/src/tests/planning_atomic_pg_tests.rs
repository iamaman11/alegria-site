#[cfg(feature = "e2e")]
#[tokio::test]
#[serial]
async fn planning_atomic_link_recommend_outbox_failure_rolls_back_then_retries() {
    use contracts::generated::alegria::temporal::v1::{
        LinkRecommendInputPayload, LinkRecommendOutputPayload, LinkRecommendationState,
    };

    let pg = PostgresHarness::start().await.unwrap();
    let pool = &pg.pool;
    let marker = Uuid::new_v4().simple().to_string();
    let blueprint = format!("planning-atomic-blueprint-{marker}");
    let scope = format!("planning-atomic-scope-{marker}");
    let source = format!("planning-atomic-source-{marker}");
    let target = format!("planning-atomic-target-{marker}");
    let recommendation = format!("planning-atomic-link-{marker}");

    sqlx::query(
        "INSERT INTO site.page_blueprints (blueprint_key,page_type_key,dominant_intent) \
         VALUES ($1,'country_hub_page','informational')",
    )
    .bind(&blueprint)
    .execute(pool)
    .await
    .unwrap();
    for (page_key, slug) in [(&source, "source"), (&target, "target")] {
        sqlx::query(
            "INSERT INTO site.page_nodes \
             (page_node_key,scope_signature,blueprint_key,page_type_key,dominant_intent,canonical_slug,canonical_url_path,lifecycle_state) \
             VALUES ($1,$2,$3,'country_hub_page','informational',$4,$5,'planned')",
        )
        .bind(page_key)
        .bind(&scope)
        .bind(&blueprint)
        .bind(slug)
        .bind(format!("/test/{marker}/{slug}/"))
        .execute(pool)
        .await
        .unwrap();
    }

    let input = LinkRecommendInputPayload {
        run_id: Uuid::new_v4().to_string(),
        ..Default::default()
    };
    let output = LinkRecommendOutputPayload {
        link_recommendations: vec![LinkRecommendationState {
            link_recommendation_key: recommendation.clone(),
            scope_signature: scope,
            source_page_key: source.clone(),
            target_page_key: target.clone(),
            link_role: "contextual".to_string(),
            anchor_strategy: "descriptive".to_string(),
            required_flag: true,
            score: 0.9,
            status: "candidate".to_string(),
            ..Default::default()
        }],
    };

    // Inject failure at the final Outbox insert after the link row and its
    // required-link rebuild edge have been written inside the transaction.
    sqlx::query(
        "ALTER TABLE system.sync_outbox ADD CONSTRAINT planning_atomic_outbox_fault \
         CHECK (aggregate_type <> 'link_recommendation')",
    )
    .execute(pool)
    .await
    .unwrap();
    assert!(
        infrastructure::adapters::sqlx_seo_adapter::persist_link_recommend_output(
            pool, &input, &output,
        )
        .await
        .is_err()
    );
    let (links, dependencies, events): (i64, i64, i64) = sqlx::query_as(
        "SELECT \
         (SELECT count(*) FROM site.link_recommendations WHERE link_recommendation_key=$1), \
         (SELECT count(*) FROM monitoring.seo_rebuild_dependencies WHERE page_node_key=$2 AND dependency_type='required_link' AND dependency_ref=$3), \
         (SELECT count(*) FROM system.sync_outbox WHERE aggregate_type='link_recommendation' AND aggregate_key=$1)",
    )
    .bind(&recommendation)
    .bind(&source)
    .bind(&target)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!((links, dependencies, events), (0, 0, 0));
    sqlx::query("ALTER TABLE system.sync_outbox DROP CONSTRAINT planning_atomic_outbox_fault")
        .execute(pool)
        .await
        .unwrap();

    infrastructure::adapters::sqlx_seo_adapter::persist_link_recommend_output(
        pool, &input, &output,
    )
    .await
    .unwrap();
    // Retrying the same result must not duplicate its projection event.
    infrastructure::adapters::sqlx_seo_adapter::persist_link_recommend_output(
        pool, &input, &output,
    )
    .await
    .unwrap();
    let (links, dependencies, events): (i64, i64, i64) = sqlx::query_as(
        "SELECT \
         (SELECT count(*) FROM site.link_recommendations WHERE link_recommendation_key=$1), \
         (SELECT count(*) FROM monitoring.seo_rebuild_dependencies WHERE page_node_key=$2 AND dependency_type='required_link' AND dependency_ref=$3), \
         (SELECT count(*) FROM system.sync_outbox WHERE aggregate_type='link_recommendation' AND aggregate_key=$1)",
    )
    .bind(&recommendation)
    .bind(&source)
    .bind(&target)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!((links, dependencies, events), (1, 1, 1));
}

#[cfg(feature = "e2e")]
#[tokio::test]
#[serial]
async fn planning_atomic_navigation_late_item_failure_preserves_previous_tree() {
    use infrastructure::adapters::sqlx_seo_adapter::persist_scope_navigation_from_active_pages;

    let pg = PostgresHarness::start().await.unwrap();
    let pool = &pg.pool;
    let marker = Uuid::new_v4().simple().to_string();
    let blueprint = format!("navigation-atomic-blueprint-{marker}");
    let scope = format!("navigation-atomic-scope-{marker}");
    let market = format!("navigation-atomic-market-{marker}");
    let locale = "ru-RU";
    let first = format!("navigation-atomic-first-{marker}");
    let second = format!("navigation-atomic-second-{marker}");
    sqlx::query(
        "INSERT INTO site.page_blueprints (blueprint_key,page_type_key,dominant_intent) \
         VALUES ($1,'country_hub_page','informational')",
    )
    .bind(&blueprint)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO site.site_scopes (scope_signature,market,locale) VALUES ($1,$2,$3)",
    )
    .bind(&scope)
    .bind(&market)
    .bind(locale)
    .execute(pool)
    .await
    .unwrap();
    let insert_page =
        "INSERT INTO site.page_nodes \
         (page_node_key,scope_signature,blueprint_key,page_type_key,dominant_intent,canonical_slug,canonical_url_path,lifecycle_state) \
         VALUES ($1,$2,$3,'country_hub_page','informational',$4,$5,'planned')";
    sqlx::query(insert_page)
        .bind(&first)
        .bind(&scope)
        .bind(&blueprint)
        .bind("first")
        .bind(format!("/test/{marker}/first/"))
        .execute(pool)
        .await
        .unwrap();

    let baseline = persist_scope_navigation_from_active_pages(pool, &scope)
        .await
        .unwrap();
    assert!(!baseline.navigation_tree_key.is_empty());
    let old_item_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM site.navigation_items WHERE navigation_tree_key=$1 AND page_node_key=$2",
    )
    .bind(&baseline.navigation_tree_key)
    .bind(&first)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(old_item_count, 1);

    // A second page makes the next attempt replace the previous tree items
    // and update scope page_count before inserting the second menu row.
    sqlx::query(insert_page)
        .bind(&second)
        .bind(&scope)
        .bind(&blueprint)
        .bind("second")
        .bind(format!("/test/{marker}/second/"))
        .execute(pool)
        .await
        .unwrap();
    // NOT VALID permits the existing first menu row, but rejects the new
    // second item after the DELETE + first INSERT. The transaction must undo
    // the partial menu replacement and scope-count mutation.
    sqlx::query(
        "ALTER TABLE site.navigation_items ADD CONSTRAINT navigation_atomic_late_fault \
         CHECK (page_node_key NOT LIKE 'navigation-atomic-second-%') NOT VALID",
    )
    .execute(pool)
    .await
    .unwrap();
    assert!(persist_scope_navigation_from_active_pages(pool, &scope)
        .await
        .is_err());
    let old_scope_count: i32 = sqlx::query_scalar(
        "SELECT page_count FROM site.site_scopes WHERE scope_signature=$1",
    )
    .bind(&scope)
    .fetch_one(pool)
    .await
    .unwrap();
    let tree_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM site.navigation_items WHERE navigation_tree_key=$1",
    )
    .bind(&baseline.navigation_tree_key)
    .fetch_one(pool)
    .await
    .unwrap();
    let second_item_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM site.navigation_items WHERE navigation_tree_key=$1 AND page_node_key=$2",
    )
    .bind(&baseline.navigation_tree_key)
    .bind(&second)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!((old_scope_count, tree_count, second_item_count), (1, 1, 0));

    sqlx::query(
        "ALTER TABLE site.navigation_items DROP CONSTRAINT navigation_atomic_late_fault",
    )
    .execute(pool)
    .await
    .unwrap();
    let updated = persist_scope_navigation_from_active_pages(pool, &scope)
        .await
        .unwrap();
    assert_eq!(updated.navigation_tree_key, baseline.navigation_tree_key);
    let scope_count: i32 = sqlx::query_scalar(
        "SELECT page_count FROM site.site_scopes WHERE scope_signature=$1",
    )
    .bind(&scope)
    .fetch_one(pool)
    .await
    .unwrap();
    let item_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM site.navigation_items WHERE navigation_tree_key=$1",
    )
    .bind(&updated.navigation_tree_key)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!((scope_count, item_count), (2, 2));

    // Replaying the same snapshot is stable; no phantom rebuild plan is
    // queued because actual dispatch uses monitoring.seo_rebuild_backlog.
    persist_scope_navigation_from_active_pages(pool, &scope)
        .await
        .unwrap();
    let (stable_items, phantom_plans): (i64, i64) = sqlx::query_as(
        "SELECT
            (SELECT count(*) FROM site.navigation_items WHERE navigation_tree_key=$1),
            (SELECT count(*) FROM site.global_rebuild_plan
             WHERE trigger_type='navigation_reconciled')",
    )
    .bind(&updated.navigation_tree_key)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!((stable_items, phantom_plans), (2, 0));

    // Removing the last active page clears the menu, scopes and groups; it
    // must not enqueue an unconsumed navigation-only rebuild ceremony.
    sqlx::query(
        "UPDATE site.page_nodes SET lifecycle_state='deprecated' WHERE page_node_key=ANY($1)",
    )
    .bind(&vec![first, second])
    .execute(pool)
    .await
    .unwrap();
    let emptied = persist_scope_navigation_from_active_pages(pool, &scope)
        .await
        .unwrap();
    assert_eq!(emptied.page_item_count, 0);
    let items_after_retirement: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM site.navigation_items WHERE navigation_tree_key=$1",
    )
    .bind(&updated.navigation_tree_key)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(items_after_retirement, 0);
    let (empty_scope_pages, empty_scope_status): (i32, String) = sqlx::query_as(
        "SELECT page_count,status FROM site.site_scopes WHERE scope_signature=$1",
    )
    .bind(&scope)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!((empty_scope_pages, empty_scope_status.as_str()), (0, "deprecated"));
    persist_scope_navigation_from_active_pages(pool, &scope)
        .await
        .unwrap();
    let phantom_empty: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM site.global_rebuild_plan
         WHERE trigger_type='navigation_reconciled'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(phantom_empty, 0);
}

/// Two real site markets cannot write each other's planned pages into their
/// persisted navigation snapshots, nor retire the other market's scope.
#[cfg(feature = "e2e")]
#[tokio::test]
#[serial]
async fn planning_atomic_navigation_two_markets_are_isolated_and_retire_independently() {
    use infrastructure::adapters::sqlx_seo_adapter::persist_scope_navigation_from_active_pages;

    let pg = PostgresHarness::start().await.unwrap();
    let pool = &pg.pool;
    let marker = Uuid::new_v4().simple().to_string();
    let blueprint = format!("nav-markets-blueprint-{marker}");
    sqlx::query(
        "INSERT INTO site.page_blueprints (blueprint_key,page_type_key,dominant_intent) \
         VALUES ($1,'country_hub_page','informational')",
    )
    .bind(&blueprint)
    .execute(pool)
    .await
    .unwrap();
    let scopes = [
        (
            format!("nav-market-a-scope-{marker}"),
            format!("nav-market-a-{marker}"),
            "ru-RU",
            format!("nav-market-a-page-{marker}"),
        ),
        (
            format!("nav-market-b-scope-{marker}"),
            format!("nav-market-a-{marker}"),
            "ru-RU",
            format!("nav-market-b-page-{marker}"),
        ),
    ];
    for (index, (scope, market, locale, page)) in scopes.iter().enumerate() {
        sqlx::query(
            "INSERT INTO site.site_scopes (scope_signature,market,locale) VALUES ($1,$2,$3)",
        )
        .bind(scope)
        .bind(market)
        .bind(*locale)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO site.page_nodes \
             (page_node_key,scope_signature,blueprint_key,page_type_key,dominant_intent,canonical_slug,canonical_url_path,lifecycle_state,menu_group) \
             VALUES ($1,$2,$3,'country_hub_page','informational',$4,$5,'planned',$6)",
        )
        .bind(page)
        .bind(scope)
        .bind(&blueprint)
        .bind(format!("country-{}", index + 1))
        .bind(format!("/{locale}/{marker}/{}", index + 1))
        .bind("visa:shared-name")
        .execute(pool)
        .await
        .unwrap();
    }
    let a = persist_scope_navigation_from_active_pages(
        pool,
        &scopes[0].0,
    )
    .await
    .unwrap();
    let b = persist_scope_navigation_from_active_pages(
        pool,
        &scopes[1].0,
    )
    .await
    .unwrap();
    assert_ne!(a.navigation_tree_key, b.navigation_tree_key);
    assert_eq!((a.page_item_count, b.page_item_count), (1, 1));
    for (tree, expected, forbidden) in [
        (&a.navigation_tree_key, &scopes[0].3, &scopes[1].3),
        (&b.navigation_tree_key, &scopes[1].3, &scopes[0].3),
    ] {
        let (correct, bleed): (i64, i64) = sqlx::query_as(
            "SELECT count(*) FILTER (WHERE page_node_key=$2), \
                    count(*) FILTER (WHERE page_node_key=$3) \
             FROM site.navigation_items WHERE navigation_tree_key=$1 AND status='active'",
        )
        .bind(tree.as_str())
        .bind(expected.as_str())
        .bind(forbidden.as_str())
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!((correct, bleed), (1, 0));
    }
    // A scope-B-only retirement in the SAME market/locale cannot change scope A's menu, scope
    // status or rebuild revision.
    sqlx::query("UPDATE site.page_nodes SET lifecycle_state='deprecated' WHERE page_node_key=$1")
        .bind(&scopes[1].3)
        .execute(pool)
        .await
        .unwrap();
    let b_empty = persist_scope_navigation_from_active_pages(
        pool,
        &scopes[1].0,
    )
    .await
    .unwrap();
    assert_eq!(b_empty.page_item_count, 0);
    let unchanged_a: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM site.navigation_items \
         WHERE navigation_tree_key=$1 AND page_node_key=$2",
    )
    .bind(&a.navigation_tree_key)
    .bind(&scopes[0].3)
    .fetch_one(pool)
    .await
    .unwrap();
    let statuses: Vec<(String, i32, String)> = sqlx::query_as(
        "SELECT scope_signature,page_count,status FROM site.site_scopes \
         WHERE scope_signature = ANY($1) ORDER BY scope_signature",
    )
    .bind(&vec![scopes[0].0.clone(), scopes[1].0.clone()])
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(unchanged_a, 1);
    assert!(statuses.iter().any(|row| row.0 == scopes[0].0 && row.1 == 1 && row.2 == "active"));
    assert!(statuses.iter().any(|row| row.0 == scopes[1].0 && row.1 == 0 && row.2 == "deprecated"));
}

#[cfg(feature = "e2e")]
#[tokio::test]
#[serial]
async fn planning_atomic_registered_input_late_blob_failure_rolls_back_run() {
    use infrastructure::adapters::sqlx_seo_adapter;
    use pg_runtime_ports::SqlxSeoPgRepository;
    use seo_ports::{SeoBuildRegistrationRepository, SeoSiteBuildRegistrationRequest};

    let pg = PostgresHarness::start().await.unwrap();
    let pool = &pg.pool;
    let repo = SqlxSeoPgRepository::new(pool);
    let registered = repo
        .register_site_build_input(&SeoSiteBuildRegistrationRequest {
            run_id: Uuid::new_v4().to_string(),
            context_key: None,
            market: "alegria-site".into(),
            locale: "ru-RU".into(),
            country_code: "ES".into(),
            visa_type: "tourist".into(),
            visa_subtype: None,
            applicant_profile: "standard".into(),
            citizenship_code: "BY".into(),
            bootstrap_context: true,
            queries: vec!["spain visa".into()],
            query_batch_key: None,
            run_mode: Some("publish_with_hitl".into()),
            retained_source_run_id: None,
        })
        .await
        .unwrap();
    let mut input = registered.clone();
    input.run_id = Uuid::new_v4().to_string();

    // The existing registration has already populated another run. Reject
    // only subsequent input blob writes, after execution_runs INSERT, without
    // requiring deletion or mutation of that valid fixture.
    sqlx::query(
        "ALTER TABLE pipeline.execution_run_blobs ADD CONSTRAINT planning_atomic_blob_fault \
         CHECK (field_name <> 'input_payload') NOT VALID",
    )
    .execute(pool)
    .await
    .unwrap();
    assert!(sqlx_seo_adapter::upsert_seo_site_build_input(pool, &input)
        .await
        .is_err());
    let absent_run: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pipeline.execution_runs WHERE run_id=$1::uuid",
    )
    .bind(&input.run_id)
    .fetch_one(pool)
    .await
    .unwrap();
    let absent_blob: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pipeline.execution_run_blobs WHERE run_id=$1::uuid AND field_name='input_payload'",
    )
    .bind(&input.run_id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!((absent_run, absent_blob), (0, 0));

    sqlx::query(
        "ALTER TABLE pipeline.execution_run_blobs DROP CONSTRAINT planning_atomic_blob_fault",
    )
    .execute(pool)
    .await
    .unwrap();
    for _ in 0..2 {
        sqlx_seo_adapter::upsert_seo_site_build_input(pool, &input)
            .await
            .unwrap();
    }
    let (runs, blobs): (i64, i64) = sqlx::query_as(
        "SELECT \
         (SELECT count(*) FROM pipeline.execution_runs WHERE run_id=$1::uuid), \
         (SELECT count(*) FROM pipeline.execution_run_blobs WHERE run_id=$1::uuid AND field_name='input_payload')",
    )
    .bind(&input.run_id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!((runs, blobs), (1, 1));
}

/// The first canonical planning run may omit the precomputed scope signature.
/// SQL must register the SAME derived scope identity before navigation reads
/// its pages, including a fresh database with no prior site_scopes row.
#[cfg(feature = "e2e")]
#[tokio::test]
#[serial]
async fn planning_atomic_first_reconcile_registers_derived_scope_for_navigation() {
    use contracts::generated::alegria::temporal::v1::{
        GlobalSiteReconcileInputPayload, GlobalSiteReconcileOutputPayload, PageNodeState,
        SeoScopePayload,
    };
    use pg_runtime_ports::SqlxSeoPgRepository;
    use seo_ports::PlanningRepository;

    let pg = PostgresHarness::start().await.unwrap();
    let marker = Uuid::new_v4().simple().to_string();
    let page_key = format!("first-derived-scope-page-{marker}");
    let scope = SeoScopePayload {
        market: format!("derived-market-{marker}"),
        locale: "ru-RU".into(),
        country_code: "ES".into(),
        visa_type: "tourist".into(),
        applicant_profile: "standard".into(),
        scope_signature: String::new(),
        ..Default::default()
    };
    let identity = seo_steps::seo_step_support::scope_signature(Some(&scope)).unwrap();
    let before: i64 =
        sqlx::query_scalar("SELECT count(*) FROM site.site_scopes WHERE scope_signature=$1")
            .bind(&identity)
            .fetch_one(&pg.pool)
            .await
            .unwrap();
    assert_eq!(before, 0);
    let input = GlobalSiteReconcileInputPayload {
        run_id: Uuid::new_v4().to_string(),
        scope: Some(scope.clone()),
        reconcile_reason: format!("first-derived-scope-{marker}"),
        ..Default::default()
    };
    let output = GlobalSiteReconcileOutputPayload {
        page_nodes: vec![PageNodeState {
            page_node_key: page_key.clone(),
            scope_signature: identity.clone(),
            page_type_key: "country_hub_page".into(),
            dominant_intent: "informational".into(),
            canonical_slug: "spain".into(),
            canonical_url_path: format!("/ru/{marker}/spain/"),
            lifecycle_state: "planned".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let repo = SqlxSeoPgRepository::new(&pg.pool);
    repo.persist_global_site_reconcile_output(&input, &output)
        .await
        .unwrap();
    let (market, locale, page_count): (String, String, i32) = sqlx::query_as(
        "SELECT market,locale,page_count FROM site.site_scopes WHERE scope_signature=$1",
    )
    .bind(&identity)
    .fetch_one(&pg.pool)
    .await
    .unwrap();
    assert_eq!(
        (&market, &locale, page_count),
        (&scope.market, &scope.locale, 1)
    );
    let nav_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM site.navigation_items i \
         JOIN site.navigation_trees t ON t.navigation_tree_key=i.navigation_tree_key \
         WHERE t.market=$1 AND t.locale=$2 AND i.page_node_key=$3",
    )
    .bind(market)
    .bind(locale)
    .bind(page_key)
    .fetch_one(&pg.pool)
    .await
    .unwrap();
    assert_eq!(nav_count, 1, "fresh derived scope was not included in navigation");
}

#[cfg(feature = "e2e")]
#[tokio::test]
#[serial]
async fn planning_atomic_global_reconcile_late_navigation_failure_rolls_back_every_owner() {
    use contracts::generated::alegria::temporal::v1::{
        ContentGapState, GlobalSiteReconcileInputPayload, GlobalSiteReconcileOutputPayload,
        PageNodeState, SeoScopePayload,
    };
    use pg_runtime_ports::SqlxSeoPgRepository;
    use seo_domain::artifact_identity::ContentGapDetector;
    use seo_ports::PlanningRepository;

    let pg = PostgresHarness::start().await.unwrap();
    let pool = &pg.pool;
    let marker = Uuid::new_v4().simple().to_string();
    let run_id = Uuid::new_v4().to_string();
    let market = format!("global-atomic-market-{marker}");
    let scope = SeoScopePayload {
        market,
        locale: "ru-RU".into(),
        country_code: "ES".into(),
        visa_type: "tourist".into(),
        applicant_profile: "standard".into(),
        scope_signature: String::new(),
        ..Default::default()
    };
    let scope_signature = seo_steps::seo_step_support::scope_signature(Some(&scope)).unwrap();
    let first = format!("global-atomic-first-{marker}");
    let second = format!("global-atomic-second-{marker}");
    let link = format!("global-atomic-link-{marker}");
    let obsolete = format!("global-atomic-obsolete-{marker}");
    let obsolete_target = format!("global-atomic-obsolete-target-{marker}");
    let expired_link = format!("global-atomic-expired-link-{marker}");
    let expired_overlap = format!("global-atomic-overlapping-expired-{marker}");
    let optional_link = format!("global-atomic-optional-link-{marker}");
    // A pre-existing opaque, unpublished plan is retired only after the new
    // IA/link/opportunity writes. Its original state must survive a late fault.
    for (key, path) in [
        (&obsolete, format!("/legacy/{marker}/")),
        (&obsolete_target, format!("/legacy/{marker}/target/")),
    ] {
        sqlx::query(
            "INSERT INTO site.page_nodes \
             (page_node_key,scope_signature,page_type_key,dominant_intent,canonical_slug,canonical_url_path,lifecycle_state) \
             VALUES ($1,$2,'country_hub_page','informational',$3,$4,'planned')",
        )
        .bind(key)
        .bind(&scope_signature)
        .bind(&marker)
        .bind(path)
        .execute(pool)
        .await
        .unwrap();
    }
    for (recommendation, source, target, role) in [
        (&expired_link, &obsolete, &obsolete_target, "hub_to_child"),
        (&optional_link, &obsolete_target, &obsolete, "child_to_hub"),
    ] {
        sqlx::query(
            "INSERT INTO site.link_recommendations \
             (link_recommendation_key,scope_signature,source_page_key,target_page_key, \
              link_role,anchor_strategy,required_flag,score,status) \
             VALUES ($1,$2,$3,$4,$5,'navigation_contextual',true,0.95,'accepted')",
        )
        .bind(recommendation)
        .bind(&scope_signature)
        .bind(source)
        .bind(target)
        .bind(role)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO monitoring.seo_rebuild_dependencies \
             (rebuild_dependency_key,page_node_key,dependency_type,dependency_ref,status) \
             VALUES ($1,$2,'required_link',$3,'active')",
        )
        .bind(seo_domain::artifact_identity::seo_artifact_key(
            "rebuild_dependency",
            &[source, "required_link", target],
        ))
        .bind(source)
        .bind(target)
        .execute(pool)
        .await
        .unwrap();
    }
    let gap_detector = ContentGapDetector::SerpReliability;
    let gap = gap_detector.key(&scope_signature, "", "who_fits");
    let pages = [(&first, "first"), (&second, "second")]
        .into_iter()
        .map(|(key, slug)| PageNodeState {
            page_node_key: (*key).clone(),
            scope_signature: scope_signature.clone(),
            page_type_key: "country_hub_page".into(),
            dominant_intent: "informational".into(),
            canonical_slug: slug.into(),
            canonical_url_path: format!("/test/{marker}/{slug}/"),
            lifecycle_state: "planned".into(),
            menu_group: "main".into(),
            breadcrumb_policy: "standard".into(),
            canonical_url_family: "country_hub".into(),
            ..Default::default()
        })
        .collect::<Vec<_>>();
    let input = GlobalSiteReconcileInputPayload {
        run_id: run_id.clone(),
        scope: Some(scope),
        reconcile_reason: format!("atomic-reconcile-{marker}"),
        ..Default::default()
    };
    let output = GlobalSiteReconcileOutputPayload {
        page_nodes: pages,
        link_recommendations: vec![
            LinkRecommendationState {
                link_recommendation_key: link.clone(),
                scope_signature: scope_signature.clone(),
                source_page_key: first.clone(),
                target_page_key: second.clone(),
                link_role: "contextual".into(),
                anchor_strategy: "descriptive".into(),
                required_flag: true,
                score: 0.9,
                status: "candidate".into(),
                ..Default::default()
            },
            LinkRecommendationState {
                link_recommendation_key: expired_overlap.clone(),
                scope_signature: scope_signature.clone(),
                source_page_key: first.clone(),
                target_page_key: second.clone(),
                link_role: "legacy_contextual".into(),
                anchor_strategy: "legacy_descriptive".into(),
                required_flag: true,
                score: 0.7,
                status: "expired".into(),
                ..Default::default()
            },
            LinkRecommendationState {
                link_recommendation_key: expired_link.clone(),
                scope_signature: scope_signature.clone(),
                source_page_key: obsolete.clone(),
                target_page_key: obsolete_target.clone(),
                link_role: "hub_to_child".into(),
                anchor_strategy: "navigation_contextual".into(),
                required_flag: true,
                score: 0.95,
                status: "expired".into(),
                ..Default::default()
            },
            LinkRecommendationState {
                link_recommendation_key: optional_link.clone(),
                scope_signature: scope_signature.clone(),
                source_page_key: obsolete_target.clone(),
                target_page_key: obsolete.clone(),
                link_role: "child_to_hub".into(),
                anchor_strategy: "navigation_contextual".into(),
                required_flag: false,
                score: 0.95,
                status: "accepted".into(),
                ..Default::default()
            },
        ],
        content_gaps: vec![ContentGapState {
            content_gap_key: gap.clone(),
            scope_signature: scope_signature.clone(),
            missing_topic: "who_fits".into(),
            severity: "medium".into(),
            status: "open".into(),
            reason_code: gap_detector.reason().into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let repo = SqlxSeoPgRepository::new(pool);

    // Navigation's persisted menu item is written after the IA pages,
    // required links, gaps and their Outbox events. Rejecting a real menu
    // write must roll back every owner in the global reconcile transaction.
    sqlx::query(
        "ALTER TABLE site.navigation_items ADD CONSTRAINT global_atomic_navigation_fault \
         CHECK (page_node_key NOT LIKE 'global-atomic-first-%') NOT VALID",
    )
    .execute(pool)
    .await
    .unwrap();
    assert!(repo
        .persist_global_site_reconcile_output(&input, &output)
        .await
        .is_err());
    let (pages, links, gaps, dependencies, events, plans, trees): (
        i64,
        i64,
        i64,
        i64,
        i64,
        i64,
        i64,
    ) = sqlx::query_as(
            "SELECT \
             (SELECT count(*) FROM site.page_nodes WHERE page_node_key=ANY($1)), \
             (SELECT count(*) FROM site.link_recommendations WHERE link_recommendation_key=$2), \
             (SELECT count(*) FROM site.content_gaps WHERE content_gap_key=$3), \
             (SELECT count(*) FROM monitoring.seo_rebuild_dependencies WHERE page_node_key=$4), \
             (SELECT count(*) FROM system.sync_outbox WHERE run_id=$5), \
             (SELECT count(*) FROM site.global_rebuild_plan WHERE trigger_type='navigation_reconciled'), \
             (SELECT count(*) FROM site.navigation_trees WHERE market=$6)",
    )
    .bind(vec![first.clone(), second.clone()])
    .bind(&link)
    .bind(&gap)
    .bind(&first)
    .bind(&run_id)
    .bind(input.scope.as_ref().unwrap().market.as_str())
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(
        (pages, links, gaps, dependencies, events, plans, trees),
        (0, 0, 0, 0, 0, 0, 0)
    );
    let obsolete_after_failure: String = sqlx::query_scalar(
        "SELECT lifecycle_state FROM site.page_nodes WHERE page_node_key=$1",
    )
    .bind(&obsolete)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(obsolete_after_failure, "planned");
    let (prior_link_after_failure, prior_edge_after_failure): (String, String) =
        sqlx::query_as(
            "SELECT \
             (SELECT status FROM site.link_recommendations WHERE link_recommendation_key=$1), \
             (SELECT status FROM monitoring.seo_rebuild_dependencies \
              WHERE page_node_key=$2 AND dependency_type='required_link' AND dependency_ref=$3)",
        )
        .bind(&expired_link)
        .bind(&obsolete)
        .bind(&obsolete_target)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(
        (prior_link_after_failure.as_str(), prior_edge_after_failure.as_str()),
        ("accepted", "active")
    );
    let optional_still_required: bool = sqlx::query_scalar(
        "SELECT required_flag FROM site.link_recommendations WHERE link_recommendation_key=$1",
    )
    .bind(&optional_link)
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(optional_still_required);
    sqlx::query(
        "ALTER TABLE site.navigation_items DROP CONSTRAINT global_atomic_navigation_fault",
    )
    .execute(pool)
    .await
    .unwrap();

    repo.persist_global_site_reconcile_output(&input, &output)
        .await
        .unwrap();
    let reconciled_menu_items: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM site.navigation_items i \
         JOIN site.navigation_trees t ON t.navigation_tree_key=i.navigation_tree_key \
         WHERE t.market=$1 AND i.page_node_key=ANY($2)",
    )
    .bind(input.scope.as_ref().unwrap().market.as_str())
    .bind(vec![first.clone(), second.clone()])
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(reconciled_menu_items, 2);
    let obsolete_after_success: String = sqlx::query_scalar(
        "SELECT lifecycle_state FROM site.page_nodes WHERE page_node_key=$1",
    )
    .bind(&obsolete)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(obsolete_after_success, "deprecated");
    let (expired_status, deprecated_edge): (String, String) = sqlx::query_as(
        "SELECT \
         (SELECT status FROM site.link_recommendations WHERE link_recommendation_key=$1), \
         (SELECT status FROM monitoring.seo_rebuild_dependencies \
          WHERE page_node_key=$2 AND dependency_type='required_link' AND dependency_ref=$3)",
    )
    .bind(&expired_link)
    .bind(&obsolete)
    .bind(&obsolete_target)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!((expired_status.as_str(), deprecated_edge.as_str()), ("expired", "deprecated"));
    let (optional_is_required, optional_edge): (bool, String) = sqlx::query_as(
        "SELECT \
         (SELECT required_flag FROM site.link_recommendations WHERE link_recommendation_key=$1), \
         (SELECT status FROM monitoring.seo_rebuild_dependencies \
          WHERE page_node_key=$2 AND dependency_type='required_link' AND dependency_ref=$3)",
    )
    .bind(&optional_link)
    .bind(&obsolete_target)
    .bind(&obsolete)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!((optional_is_required, optional_edge.as_str()), (false, "deprecated"));
    let (expired_overlap_status, live_edge_status): (String, String) = sqlx::query_as(
        "SELECT \
         (SELECT status FROM site.link_recommendations WHERE link_recommendation_key=$1), \
         (SELECT status FROM monitoring.seo_rebuild_dependencies \
          WHERE page_node_key=$2 AND dependency_type='required_link' AND dependency_ref=$3)",
    )
    .bind(&expired_overlap)
    .bind(&first)
    .bind(&second)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!((expired_overlap_status.as_str(), live_edge_status.as_str()), ("expired", "active"));
    let projections_before: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM system.sync_outbox WHERE run_id=$1",
    )
    .bind(&run_id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(projections_before >= 7);
    repo.persist_global_site_reconcile_output(&input, &output)
        .await
        .unwrap();
    let projections_after: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM system.sync_outbox WHERE run_id=$1",
    )
    .bind(&run_id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(projections_after, projections_before);
    let gap_qdrant: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM system.sync_outbox \
         WHERE aggregate_key=$1 AND event_type='QdrantUpsertCommand'",
    )
    .bind(&gap)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(gap_qdrant, 1, "the same Qdrant content must not multiply on replay");
}

#[cfg(feature = "e2e")]
#[tokio::test]
#[serial]
async fn planning_atomic_native_commit_rechecks_snapshot_and_receipt() {
    verify_native_plan_commit(None).await;
    eprintln!("CI_PG_SITE_PLAN_ATOMIC_RECEIPT=PASS");
}

#[cfg(feature = "e2e")]
#[tokio::test]
#[serial]
async fn planning_atomic_native_authored_site_round_trip() {
    let changes = seo_steps::operation_owner_schema_json::preview_site_plan_changes(
        include_bytes!("../../../../../../examples/green-card-ru/empty.json").to_vec(),
        include_bytes!("../../../../../../examples/green-card-ru/create.json").to_vec(),
    ).unwrap();
    verify_native_plan_commit(Some(changes)).await;
}

#[cfg(feature = "e2e")]
async fn verify_native_plan_commit(
    authored: Option<seo_steps::site_reconcile_operation::SiteChangesV1>,
) {
    use infrastructure::adapters::sqlx_seo_adapter::commit_site_plan;
    use operation_protocol::{
        AdmittedArtifactV1, ArtifactBinding, ContractCatalog, ExecutionPlan, ExternalArtifact,
        Operation, OperationDagRunV6, OperationNode, OwnerCommandWireV1, PinnedOwnerRouteV1,
        PlanHash, RunScope, TrustedRouteCatalog, OPERATION_DAG_RUN_SCHEMA_REVISION_V6,
        OWNER_OPERATION_CHILD_TYPE_V1, PLAN_SCHEMA_REVISION,
    };
    use seo_steps::owner_pure_operations::{
        BuildInformationArchitecture, IaBuildInputV1, IaBuildOutputV1, LinkPlanOutputV1,
        OwnerPureOperation, PlanningScopeV1,
    };
    use seo_steps::site_reconcile_operation::{
        CommitSitePlan, ReconcileSite, SiteReconcileInputV1, SiteSnapshotV1,
    };
    use std::collections::{BTreeMap, BTreeSet};

    let pg = PostgresHarness::start().await.unwrap();
    for migration in [
        include_str!("../../../../../db/migrations/20261125_0017_qdrant_mixed_owner_v2.sql"),
        include_str!("../../../../../db/migrations/20261125_0018_pg_generic_owner_v1.sql"),
        include_str!("../../../../../db/migrations/20261125_0019_qdrant_generic_owner_v3.sql"),
        include_str!("../../../../../db/migrations/20261125_0020_operation_dag_run_governance_v1.sql"),
        include_str!("../../../../../db/migrations/20261125_0021_pg_vector_projection_v1.sql"),
        include_str!("../../../../../db/migrations/20261125_0022_pg_owner_v2_admission.sql"),
        include_str!("../../../../../db/migrations/20261125_0023_qdrant_owner_v2_admission.sql"),
        include_str!("../../../../../db/migrations/20261127_0001_dataforseo_owner_v1_admission.sql"),
        include_str!("../../../../../db/migrations/20261127_0002_operation_dag_external_source_attestation_v1.sql"),
        include_str!("../../../../../db/migrations/20261127_0003_operation_dag_one_step_request_grants_v1.sql"),
        include_str!("../../../../../db/migrations/20261130_0004_ex02_pure_one_step_grant_v1.sql"),
        include_str!("../../../../../db/migrations/20261203_0001_truth_source_policy_confirmation.sql"),
        include_str!("../../../../../db/migrations/20261203_0002_truth_run_context_observation.sql"),
        include_str!("../../../../../db/migrations/20261203_0003_manual_editorial_native_task_ownership.sql"),
        include_str!("../../../../../db/migrations/20261203_0004_manual_editorial_native_completion.sql"),
        include_str!("../../../../../db/migrations/20261203_0005_manual_editorial_native_read.sql"),
        include_str!("../../../../../db/migrations/20261203_0006_editorial_generation_at_most_once.sql"),
        include_str!("../../../../../db/migrations/20261203_0007_editorial_generation_native_read.sql"),
        include_str!("../../../../../db/migrations/20261203_0008_editorial_evidence_observation.sql"),
        include_str!("../../../../../db/migrations/20261203_0009_editorial_generation_evidence_issuance.sql"),
        include_str!("../../../../../db/migrations/20261203_0011_web_owner_effect_fence.sql"),
        include_str!("../../../../../db/migrations/20261204_0003_raw_source_capture_read.sql"),
        include_str!("../../../../../db/migrations/20261204_0008_native_site_plan_commit.sql"),
        include_str!("../../../../../db/migrations/20261204_0010_knowledge_vector_at_most_once.sql"),
        include_str!("../../../../../db/migrations/20261204_0013_native_cms_review_transactions.sql"),
        include_str!("../../../../../db/migrations/20261204_0014_native_cms_exact_admission.sql"),
        include_str!("../../../../../db/migrations/20261204_0015_native_publishing_admission.sql"),
        include_str!("../../../../../db/migrations/20261206_0003_native_site_knowledge_observations.sql"),
        include_str!("../../../../../db/migrations/20261206_0004_site_knowledge_exact_start.sql"),
        include_str!("../../../../../db/migrations/20261207_0004_subject_context_ownership.sql"),
        include_str!("../../../../../db/migrations/20261207_0005_site_scope_subject_identity.sql"),
        include_str!("../../../../../db/migrations/20261207_0006_keyword_cluster_identity.sql"),
        include_str!("../../../../../db/migrations/20261207_0008_navigation_scope_admission.sql"),
        include_str!("../../../../../db/migrations/20261207_0009_authored_knowledge_schema.sql"),
        include_str!("../../../../../db/migrations/20261207_0010_knowledge_schema_start_admission.sql"),
        include_str!("../../../../../db/migrations/20261208_0001_installed_execution_policy.sql"),
        include_str!("../../../../../db/migrations/20261208_0003_authored_entity_dictionary.sql"),
        include_str!("../../../../../db/migrations/20261208_0004_authored_source_snapshots.sql"),
        include_str!("../../../../../db/migrations/20261208_0005_source_policy_revisions.sql"),
        include_str!("../../../../../db/migrations/20261208_0006_knowledge_candidate_revisions.sql"),
        include_str!("../../../../../db/migrations/20261208_0007_candidate_expert_decisions.sql"),
        include_str!("../../../../../db/migrations/20261208_0008_knowledge_admissibility.sql"),
        include_str!("../../../../../db/migrations/20261208_0009_verified_knowledge.sql"),
        include_str!("../../../../../db/migrations/20261208_0010_verified_knowledge_read.sql"),
        include_str!("../../../../../db/migrations/20261208_0011_research_questions.sql"),
        include_str!("../../../../../db/migrations/20261208_0012_source_fragment_decisions.sql"),
        include_str!("../../../../../db/migrations/20261208_0013_produced_input_history.sql"),
        include_str!("../../../../../db/migrations/20261208_0014_native_voyage_paid_dispatch.sql"),
        include_str!("../../../../../db/migrations/20261208_0015_native_source_vector_search.sql"),
        include_str!("../../../../../db/migrations/20261208_0016_prepare_source_embeddings.sql"),
        include_str!("../../../../../db/migrations/20261208_0017_native_source_vector_index.sql"),
        include_str!("../../../../../db/migrations/20261209_0001_source_matrix_receipts.sql"),
        include_str!("../../../../../db/migrations/20261209_0002_knowledge_graph_history.sql"),
        include_str!("../../../../../db/migrations/20261209_0003_published_graph_evidence.sql"),
        include_str!("../../../../../db/migrations/20261210_0001_site_state_business_identity.sql"),
        include_str!("../../../../../db/migrations/20261210_0002_site_projects.sql"),
        include_str!("../../../../../db/migrations/20261210_0003_site_topics_workspace_policy.sql"),
        include_str!("../../../../../db/migrations/20261210_0004_workspace_knowledge_lineage.sql"),
        include_str!("../../../../../db/migrations/20261210_0005_workspace_vector_dispatch.sql"),
        include_str!("../../../../../db/migrations/20261210_0006_workspace_raw_source_lineage.sql"),
        include_str!("../../../../../db/migrations/20261210_0007_site_plan_snapshot_projection.sql"),
        include_str!("../../../../../db/migrations/20261210_0008_site_plan_read.sql"),
        include_str!("../../../../../db/migrations/20261210_0009_site_plan_installed_policy.sql"),
        include_str!("../../../../../db/migrations/20261210_0011_site_url_namespace.sql"),
        include_str!("../../../../../db/migrations/20261210_0012_page_route_plan.sql"),
    ] {
        sqlx::raw_sql(migration).execute(&pg.pool).await.unwrap();
    }

    let tenant = "planning-tenant";
    let context = "planning-context";
    let policy_start = "plan_policy_start";
    let writer = "plan_writer";
    let foreign = "plan_foreign";
    let password = "disposable_planning_test_password";
    for role in [policy_start, writer, foreign] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "CREATE ROLE {role} LOGIN NOINHERIT PASSWORD '{password}';
             GRANT CONNECT ON DATABASE alegria TO {role};
             GRANT USAGE ON SCHEMA pipeline TO {role};"
        )))
        .execute(&pg.pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO pipeline.tenant_role_ownership(role_name,tenant_id) VALUES ($1::name,$2)")
            .bind(role)
            .bind(if role == foreign { "foreign-tenant" } else { tenant })
            .execute(&pg.pool).await.unwrap();
    }
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "GRANT EXECUTE ON FUNCTION pipeline.authorize_site_architect_local_run_v1(uuid,text,text,bytea) TO {policy_start};
         GRANT EXECUTE ON FUNCTION pipeline.prepare_site_plan_commit_v1(uuid,text,text,text,bytea,bytea,text),
             pipeline.finish_site_plan_commit_v1(uuid,bytea,integer,integer,integer,text[]) TO {writer},{foreign};
         GRANT EXECUTE ON FUNCTION pipeline.site_plan_snapshot_rows_v1(text) TO {writer};
         GRANT USAGE ON SCHEMA site,monitoring,system TO {writer};
         GRANT SELECT ON site.site_scopes,site.keyword_clusters,site.cms_pages TO {writer};
         GRANT INSERT ON site.keyword_clusters TO {writer};
         GRANT UPDATE(dominant_intent,reason_payload,reason_version,status,updated_at)
             ON site.keyword_clusters TO {writer};
         GRANT INSERT(scope_signature,market,locale,country_code,visa_type,applicant_profile,page_count,status,last_reconciled_at)
             ON site.site_scopes TO {writer};
         GRANT UPDATE(market,locale,country_code,visa_type,applicant_profile,page_count,status,last_reconciled_at,updated_at)
             ON site.site_scopes TO {writer};
         GRANT SELECT,INSERT,UPDATE ON site.page_blueprints,site.page_nodes,
             site.link_recommendations,site.cannibalization_conflicts,site.navigation_trees,
             site.silo_groups,monitoring.seo_rebuild_dependencies,system.sync_outbox TO {writer};
         GRANT SELECT,INSERT,UPDATE,DELETE ON site.navigation_items TO {writer};"
    ))).execute(&pg.pool).await.unwrap();
    let pool_for = |role: &str| {
        sqlx::PgPool::connect_lazy(&pg.database_url.replacen(
            "postgres://postgres:postgres_password@",
            &format!("postgres://{role}:{password}@"),
            1,
        )).unwrap()
    };
    let policy_start_pg = pool_for(policy_start);
    let writer_pg = pool_for(writer);
    let foreign_pg = pool_for(foreign);

    let scope = match &authored {
        Some(plan) => plan.source.current.scope.clone(),
        None => PlanningScopeV1::Visa(seo_steps::owner_pure_operations::VisaPlanningScopeV1 {
            market: "planning-site".into(),
            locale: "ru-RU".into(),
            country_code: "ES".into(),
            visa_type: "tourist".into(),
            applicant_profile: "standard".into(),
            raw_scope_tuple: None,
            scope_signature: None,
        }),
    };
    let signature = scope.signature().unwrap();
    let PlanningScopeV1::Visa(visa) = &scope else { unreachable!() };
    if authored.is_some() {
        // The default family catalog has no US immigrant category. Seed only
        // this disposable database, independently from user-provided edits.
        sqlx::query("INSERT INTO kb.visa_families(key,label_ru) VALUES ('immigrant','Иммиграционная') ON CONFLICT DO NOTHING")
            .execute(&pg.pool).await.unwrap();
    }
    sqlx::query("INSERT INTO kb.visa_contexts(context_key,country_code,visa_family,citizenship_code) VALUES ($1,$2,$3,'BY')")
        .bind(context).bind(&visa.country_code).bind(&visa.visa_type).execute(&pg.pool).await.unwrap();
    sqlx::query("INSERT INTO pipeline.tenant_context_ownership(context_key,tenant_id) VALUES ($1,$2)")
        .bind(context).bind(tenant).execute(&pg.pool).await.unwrap();
    sqlx::query(
        "INSERT INTO site.site_scopes(scope_signature,market,locale,country_code,visa_type,applicant_profile,context_key)
         VALUES($1,$2,$3,$4,$5,$6,$7)"
    ).bind(&signature).bind(&visa.market).bind(&visa.locale)
        .bind(&visa.country_code).bind(&visa.visa_type).bind(&visa.applicant_profile)
        .bind(context).execute(&pg.pool).await.unwrap();
    sqlx::query("INSERT INTO pipeline.site_architect_execution_policies_v1
        (start_role,context_key,tenant_id,principal_id,revision,allowed_effects,max_source_bytes,max_effect_dispatches,max_run_seconds)
        VALUES($1::name,$2,$3,'ci-native-principal',1,ARRAY['postgres.site_plan.commit'],524288,1,600)")
        .bind(policy_start).bind(context).bind(tenant).execute(&pg.pool).await.unwrap();
    let is_authored = authored.is_some();
    let changes = if let Some(plan) = authored {
        plan
    } else {
        let tree = BuildInformationArchitecture::evaluate(&IaBuildInputV1 {
            scope: scope.clone(),
            keyword_clusters: Vec::new(),
        }).unwrap();
        ReconcileSite::evaluate(&SiteReconcileInputV1 {
            tree,
            links: LinkPlanOutputV1 { links: Vec::new() },
            current: SiteSnapshotV1 {
                scope,
                tree: IaBuildOutputV1 {
                    keyword_clusters: Vec::new(),
                    page_nodes: Vec::new(),
                    page_blueprints: Vec::new(),
                    cannibalization_conflicts: Vec::new(),
                },
                links: LinkPlanOutputV1 { links: Vec::new() },
                published_page_keys: Vec::new(),
            },
        }).unwrap()
    };
    let changes_bytes = serde_json::to_vec(&changes).unwrap();
    let contract = CommitSitePlan::contract();
    let mut catalog = ContractCatalog::default();
    catalog.register_contract(contract.clone()).unwrap();
    let mut routes = TrustedRouteCatalog::default();
    routes.register(contract.clone(), PinnedOwnerRouteV1 {
        operation: contract.reference.clone(),
        owner: contract.owner.clone(),
        contract_hash: contract.fingerprint().unwrap(),
        workflow_type: OWNER_OPERATION_CHILD_TYPE_V1.into(),
        task_queue: "alegria-pg-effects-owner-v1".into(),
        build_id: "a".repeat(40),
    }).unwrap();
    let input_schema = contract.inputs[&"changes".into()].clone();
    let make_run = |changes_bytes: &[u8]| {
        let run_id = Uuid::new_v4();
        let run_scope = RunScope { tenant_id: tenant.into(), run_id: run_id.to_string() };
        let plan = ExecutionPlan {
            schema_revision: PLAN_SCHEMA_REVISION,
            scope: run_scope.clone(),
            allowed_effects: contract.effects.clone(),
            external_artifacts: BTreeMap::from([("source".into(), ExternalArtifact {
                schema: input_schema.clone(), scope: run_scope.clone(), provenance: "ci-planning-fixture".into(),
            })]),
            pinned_contracts: Vec::new(),
            nodes: vec![OperationNode {
                instance: "commit".into(),
                operation: contract.reference.clone(),
                inputs: BTreeMap::from([("changes".into(), ArtifactBinding::External { artifact: "source".into() })]),
                outputs: BTreeMap::from([("receipt".into(), "result".into())]),
                after: BTreeSet::new(),
                permitted_effects: contract.effects.clone(),
            }],
            hash: PlanHash(String::new()),
        }.seal(&catalog).unwrap();
        let run = OperationDagRunV6 {
            schema_revision: OPERATION_DAG_RUN_SCHEMA_REVISION_V6,
            admitted: BTreeMap::from([("source".into(), AdmittedArtifactV1 {
                schema: input_schema.clone(), scope: run_scope, provenance: "ci-planning-fixture".into(),
                payload: changes_bytes.to_vec(),
            })]),
            owner_commands: BTreeMap::from([("commit".into(), OwnerCommandWireV1 {
                operation: contract.reference.clone(), owner: contract.owner.clone(),
                contract_hash: contract.fingerprint().unwrap(), command_bytes: b"{}".to_vec(),
            })]),
            pinned_routes: routes.trusted_snapshot_for([&contract.reference]).unwrap(),
            plan,
        };
        let bytes = serde_json::to_vec(&run).unwrap();
        let parent_run = format!("ci-plan-parent-{run_id}");
        // This fixture proves the SQL transaction with exact Start bytes;
        // reciprocal server History is covered by the native Temporal suite.
        (run_id, parent_run, bytes)
    };
    let mut runs = Vec::new();
    for case in 0..3 {
        let (run_id, parent_run, bytes) = make_run(&changes_bytes);
        if case<2 {
            assert!(sqlx::query_scalar::<_,bool>(
                "SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,'ci-native-principal',$3)")
                .bind(run_id).bind(context).bind(&bytes)
                .fetch_one(&policy_start_pg).await.unwrap());
        }
        runs.push((run_id, parent_run, bytes));
    }
    let (missing_run, missing_parent, missing_bytes) = &runs[2];
    assert!(commit_site_plan(&writer_pg,*missing_run,"commit",tenant,missing_parent,missing_bytes,&changes_bytes).await.is_err());
    let (run_id, parent_run, parent_bytes) = &runs[0];
    assert!(commit_site_plan(&foreign_pg,*run_id,"commit",tenant,parent_run,parent_bytes,&changes_bytes).await.is_err());
    let mut forged = changes.clone();
    forged.tree.page_nodes[0].canonical_slug = "forged".into();
    assert!(commit_site_plan(&writer_pg,*run_id,"commit",tenant,parent_run,parent_bytes,
        &serde_json::to_vec(&forged).unwrap()).await.is_err());

    sqlx::query("ALTER TABLE system.sync_outbox ADD CONSTRAINT native_site_plan_fault CHECK(aggregate_type<>'link_recommendation')")
        .execute(&pg.pool).await.unwrap();
    assert!(commit_site_plan(&writer_pg,*run_id,"commit",tenant,parent_run,parent_bytes,&changes_bytes).await.is_err());
    let empty: (i64,i64,i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM site.page_nodes WHERE scope_signature=$1),
                (SELECT count(*) FROM pipeline.site_plan_commit_receipts_v1 WHERE run_id=$2),
                (SELECT count(*) FROM system.sync_outbox WHERE run_id=$3)"
    ).bind(&signature).bind(run_id).bind(run_id.to_string()).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(empty,(0,0,0));
    sqlx::query("ALTER TABLE system.sync_outbox DROP CONSTRAINT native_site_plan_fault")
        .execute(&pg.pool).await.unwrap();
    let receipt=commit_site_plan(&writer_pg,*run_id,"commit",tenant,parent_run,parent_bytes,&changes_bytes).await.unwrap();
    let (page_count, link_count) = if is_authored { (5, 10) } else { (2, 2) };
    assert_eq!(receipt.page_count,page_count);
    assert_eq!(receipt.link_count,link_count);
    let saved=commit_site_plan(&writer_pg,*run_id,"commit",tenant,parent_run,parent_bytes,&changes_bytes).await.unwrap();
    assert_eq!(receipt,saved);
    let (stale_run, stale_parent, stale_bytes)=&runs[1];
    let stale=commit_site_plan(&writer_pg,*stale_run,"commit",tenant,stale_parent,stale_bytes,&changes_bytes).await;
    assert!(stale.unwrap_err().to_string().contains("StaleSnapshot"));
    let counts:(i64,i64,i64,i64)=sqlx::query_as(
        "SELECT (SELECT count(*) FROM site.page_nodes WHERE scope_signature=$1),
                (SELECT count(*) FROM site.link_recommendations WHERE scope_signature=$1),
                (SELECT count(*) FROM site.navigation_items WHERE scope_signature=$1),
                (SELECT count(*) FROM pipeline.site_plan_commit_receipts_v1 WHERE scope_signature=$1)"
    ).bind(&signature).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(counts,(page_count.into(),link_count.into(),page_count.into(),1));
    if !is_authored {
        return;
    }
    let read = || async {
        let sqlx::types::Json(snapshot): sqlx::types::Json<SiteSnapshotV1> =
            sqlx::query_scalar("SELECT pipeline.site_plan_snapshot_rows_v1($1)")
                .bind(&signature).fetch_one(&writer_pg).await.unwrap();
        snapshot
    };
    let current = read().await;
    let moved_key = current.tree.page_nodes.iter()
        .find(|p| p.canonical_url_path == "/apply/").unwrap().page_node_key.clone();
    let revision = seo_steps::operation_owner_schema_json::preview_site_plan_changes(
        serde_json::to_vec(&current).unwrap(),
        include_bytes!("../../../../../../examples/green-card-ru/revise.json").to_vec(),
    ).unwrap();
    // The standalone MCP exercise must start from the same stored snapshot.
    let replay = seo_steps::operation_owner_schema_json::preview_site_plan_changes(
        include_bytes!("../../../../../../examples/green-card-ru/readback.json").to_vec(),
        include_bytes!("../../../../../../examples/green-card-ru/revise.json").to_vec(),
    ).unwrap();
    assert_eq!(revision, replay);
    let update = serde_json::to_vec(&revision).unwrap();
    let (id, parent, bytes) = make_run(&update);
    assert!(sqlx::query_scalar::<_,bool>(
        "SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,'ci-native-principal',$3)")
        .bind(id).bind(context).bind(&bytes).fetch_one(&policy_start_pg).await.unwrap());
    let committed = commit_site_plan(&writer_pg,id,"commit",tenant,&parent,&bytes,&update).await.unwrap();
    let after = read().await;
    assert!(after.tree.page_nodes.iter().any(|page| page.canonical_url_path == "/renew/"));
    assert_eq!((committed.page_count,committed.link_count),(6,13));
    assert_eq!((after.tree.page_nodes.len(),after.links.links.len()),(6,13));
    assert!(after.tree.page_nodes.iter().any(|page|
        page.canonical_url_path=="/process/" && page.page_node_key==moved_key));
    assert!(!after.tree.page_nodes.iter().any(|page|page.canonical_url_path=="/apply/"));
}
