/// Navigation changes are durable planning state, not publication authority.
/// Keep the existing public release and CMS revisions immutable until a new
/// explicitly admitted Astro release is built and independently verified.
#[cfg(all(feature = "e2e", unix))]
#[tokio::test]
#[serial]
async fn cms_revision_navigation_change_preserves_existing_public_release() {
    use infrastructure::adapters::{
        sqlx_seo_adapter, sqlx_seo_cms_adapter, static_site_builder_adapter,
    };

    let pg = PostgresHarness::start().await.unwrap();
    let pool = &pg.pool;
    let marker = Uuid::new_v4().simple().to_string();
    let market = format!("navigation-release-market-{marker}");
    let scope = format!("navigation-release-scope-{marker}");
    let blueprint = format!("navigation-release-blueprint-{marker}");
    let parent = format!("navigation-release-parent-{marker}");
    let child = format!("navigation-release-child-{marker}");
    let parent_path = format!("/ru/visa/{marker}/");
    let child_path = format!("{parent_path}tourist/");
    sqlx::query("INSERT INTO site.site_scopes (scope_signature,market,locale) VALUES ($1,$2,'ru')")
        .bind(&scope)
        .bind(&market)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO site.page_blueprints (blueprint_key,page_type_key,dominant_intent) VALUES ($1,'country_hub_page','informational')")
        .bind(&blueprint).execute(pool).await.unwrap();

    let mut original_revisions = Vec::new();
    for (ordinal, page, path, slug) in [
        (1, &parent, &parent_path, "hub"),
        (2, &child, &child_path, "tourist"),
    ] {
        let brief = format!("nav-brief-{marker}-{ordinal}");
        let draft = format!("nav-draft-{marker}-{ordinal}");
        let revision = format!("nav-revision-{marker}-{ordinal}");
        sqlx::query("INSERT INTO site.page_nodes (page_node_key,scope_signature,blueprint_key,page_type_key,dominant_intent,canonical_slug,canonical_url_path,lifecycle_state) VALUES ($1,$2,$3,'country_hub_page','informational',$4,$5,'published')")
            .bind(page).bind(&scope).bind(&blueprint).bind(slug).bind(path)
            .execute(pool).await.unwrap();
        sqlx::query("INSERT INTO site.page_briefs (page_brief_key,page_node_key,blueprint_key,title) VALUES ($1,$2,$3,$4)")
            .bind(&brief).bind(page).bind(&blueprint).bind(format!("Nav page {ordinal}"))
            .execute(pool).await.unwrap();
        sqlx::query("INSERT INTO site.page_drafts (page_draft_key,page_node_key,page_brief_key,body_markdown) VALUES ($1,$2,$3,'Stable published body')")
            .bind(&draft).bind(page).bind(&brief).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO site.cms_page_revisions (revision_id,page_node_key,page_draft_key,page_brief_key,title,h1,blueprint_key,revision_status) VALUES ($1,$2,$3,$4,$5,$5,$6,'published')")
            .bind(&revision).bind(page).bind(&draft).bind(&brief)
            .bind(format!("Nav page {ordinal}")).bind(&blueprint)
            .execute(pool).await.unwrap();
        sqlx::query("INSERT INTO site.cms_pages (page_node_key,scope_signature,canonical_url_path,locale_code,page_type_key,dominant_intent_key,cms_document_id,current_revision_id,current_status,published_at) VALUES ($1,$2,$3,'ru','country_hub_page','informational',$4,$5,'published',now())")
            .bind(page).bind(&scope).bind(path).bind(format!("nav-cms-{ordinal}-{marker}"))
            .bind(&revision).execute(pool).await.unwrap();
        original_revisions.push(revision);
    }
    sqlx_seo_adapter::persist_scope_navigation_from_active_pages(pool, &scope)
        .await
        .unwrap();

    let root = std::env::temp_dir().join(format!("alegria-navigation-release-{marker}"));
    std::fs::create_dir(&root).unwrap();
    let baseline = root.join("initial-published");
    static_site_builder_adapter::build_static_site(pool, &baseline, "https://staging.alegria.by")
        .await
        .unwrap();
    let manifest_path = baseline.join("alegria-static-manifest.json");
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    manifest["publication_run_id"] = serde_json::json!(Uuid::new_v4().to_string());
    manifest["publication_page_node_key"] = serde_json::json!(parent);
    manifest["publication_revision_id"] = serde_json::json!(original_revisions[0]);
    std::fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
    std::fs::write(
        baseline.join(".alegria_static_site"),
        b"alegria_immutable_release@1\n",
    )
    .unwrap();
    let live = root.join("public");
    std::os::unix::fs::symlink(&baseline, &live).unwrap();
    let _env = env_overrides::EnvOverrideGuard::apply([
        (
            "SEO_STATIC_OUTPUT_DIR".to_owned(),
            live.to_str().unwrap().to_owned(),
        ),
        (
            "SEO_STATIC_RELEASE_ROOT".to_owned(),
            root.to_str().unwrap().to_owned(),
        ),
        (
            "SEO_STATIC_BASE_URL".to_owned(),
            "https://staging.alegria.by".to_owned(),
        ),
    ]);
    let original_manifest = std::fs::read(&manifest_path).unwrap();
    let original_pointer = std::fs::read_link(&live).unwrap();

    // A separately published market is in the same PostgreSQL instance, but
    // not in this site's release. A navigation change must never turn the
    // cross-scope CMS catalog into a global filesystem deployment.
    let foreign_scope = format!("navigation-foreign-scope-{marker}");
    let foreign_page = format!("navigation-foreign-page-{marker}");
    let foreign_path = format!("/en/visas/{marker}/");
    let foreign_brief = format!("navigation-foreign-brief-{marker}");
    let foreign_draft = format!("navigation-foreign-draft-{marker}");
    let foreign_revision = format!("navigation-foreign-revision-{marker}");
    sqlx::query("INSERT INTO site.site_scopes (scope_signature,market,locale) VALUES ($1,'foreign-market','en')")
        .bind(&foreign_scope).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO site.page_nodes (page_node_key,scope_signature,blueprint_key,page_type_key,dominant_intent,canonical_slug,canonical_url_path,lifecycle_state) VALUES ($1,$2,$3,'country_hub_page','informational','foreign',$4,'published')")
        .bind(&foreign_page).bind(&foreign_scope).bind(&blueprint).bind(&foreign_path)
        .execute(pool).await.unwrap();
    sqlx::query("INSERT INTO site.page_briefs (page_brief_key,page_node_key,blueprint_key,title) VALUES ($1,$2,$3,'Foreign page')")
        .bind(&foreign_brief).bind(&foreign_page).bind(&blueprint)
        .execute(pool).await.unwrap();
    sqlx::query("INSERT INTO site.page_drafts (page_draft_key,page_node_key,page_brief_key,body_markdown) VALUES ($1,$2,$3,'Foreign body')")
        .bind(&foreign_draft).bind(&foreign_page).bind(&foreign_brief)
        .execute(pool).await.unwrap();
    sqlx::query("INSERT INTO site.cms_page_revisions (revision_id,page_node_key,page_draft_key,page_brief_key,title,h1,blueprint_key,revision_status) VALUES ($1,$2,$3,$4,'Foreign page','Foreign page',$5,'published')")
        .bind(&foreign_revision).bind(&foreign_page).bind(&foreign_draft)
        .bind(&foreign_brief).bind(&blueprint).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO site.cms_pages (page_node_key,scope_signature,canonical_url_path,locale_code,page_type_key,dominant_intent_key,cms_document_id,current_revision_id,current_status,published_at) VALUES ($1,$2,$3,'en','country_hub_page','informational',$4,$5,'published',now())")
        .bind(&foreign_page).bind(&foreign_scope).bind(&foreign_path)
        .bind(format!("foreign-cms-{marker}")).bind(&foreign_revision)
        .execute(pool).await.unwrap();
    let foreign_html = live.join(foreign_path.trim_matches('/')).join("index.html");
    assert!(!foreign_html.exists());

    // PostgreSQL NOTIFY remains a planning change signal, not release authority.
    // Identical reconciliation should be silent.
    let mut listener = sqlx::postgres::PgListener::connect(&pg.database_url)
        .await
        .unwrap();
    listener
        .listen(sqlx_seo_adapter::NAVIGATION_NOTIFY_CHANNEL)
        .await
        .unwrap();
    sqlx_seo_adapter::persist_scope_navigation_from_active_pages(pool, &scope)
        .await
        .unwrap();
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), listener.recv())
            .await
            .is_err(),
        "identical navigation triggered a redundant rebuild"
    );


    let child_html_path = live.join(child_path.trim_matches('/')).join("index.html");
    let original_html = std::fs::read_to_string(&child_html_path).unwrap();
    assert!(original_html.contains("Tourist Visa"));

    // Change navigation metadata alone; approved CMS content and revision
    // pointers remain immutable.
    sqlx::query("UPDATE site.page_nodes SET canonical_slug='visitor' WHERE page_node_key=$1")
        .bind(&child)
        .execute(pool)
        .await
        .unwrap();
    let changed =
        sqlx_seo_adapter::persist_scope_navigation_from_active_pages(pool, &scope)
            .await
            .unwrap();
    let event = tokio::time::timeout(std::time::Duration::from_secs(2), listener.recv())
        .await
        .expect("navigation change must be observable")
        .unwrap();
    assert_eq!(event.payload(), changed.navigation_tree_key);
    assert!(sqlx_seo_cms_adapter::require_no_pending_legacy_publication().is_ok());
    assert_eq!(std::fs::read_link(&live).unwrap(), original_pointer);
    assert_eq!(
        std::fs::read_to_string(&child_html_path).unwrap(),
        original_html
    );
    assert_eq!(std::fs::read(&manifest_path).unwrap(), original_manifest);
    assert!(!foreign_html.exists());
    for (page, revision) in [
        (&parent, &original_revisions[0]),
        (&child, &original_revisions[1]),
    ] {
        let current: String = sqlx::query_scalar(
            "SELECT current_revision_id FROM site.cms_pages WHERE page_node_key=$1",
        )
        .bind(page)
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!(
            &current, revision,
            "navigation change modified published CMS revision"
        );
    }
    assert!(!root.join(".alegria-pending-render-refresh.json").exists());
    assert!(!root.join(".alegria-pending-publication.json").exists());
    drop(_env);
    std::fs::remove_dir_all(&root).unwrap();
}
