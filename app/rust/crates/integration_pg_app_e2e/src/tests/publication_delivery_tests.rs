#[cfg(all(feature = "e2e", unix))]
mod publication_http_fixture {
    use axum::{
        extract::State,
        http::{StatusCode, Uri},
        response::IntoResponse,
        routing::get,
        Router,
    };
    use seo_ports::{
        PublicReleaseDelivery, PublicReleaseFile, ReleaseDeliveryError, ReleaseDeliveryStage,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::{
        collections::HashMap,
        path::Path,
        sync::{Arc, Mutex},
    };

    #[derive(Default)]
    struct PublicHttpState {
        files: Mutex<HashMap<String, Vec<u8>>>,
        fail_next_read: std::sync::atomic::AtomicBool,
    }

    async fn serve_file(State(state): State<Arc<PublicHttpState>>, uri: Uri) -> impl IntoResponse {
        if state
            .fail_next_read
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return (StatusCode::SERVICE_UNAVAILABLE, Vec::new());
        }
        match state.files.lock().unwrap().get(uri.path()) {
            Some(bytes) => (StatusCode::OK, bytes.clone()),
            None => (StatusCode::NOT_FOUND, Vec::new()),
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(super) enum Fault {
        Upload,
        Readback,
    }

    pub(super) struct ControlledDelivery {
        pub(super) base_url: String,
        http: Arc<PublicHttpState>,
        fault: Mutex<Option<Fault>>,
        pub(super) deployments: AtomicUsize,
    }

    impl ControlledDelivery {
        pub(super) fn set_fault(&self, next: Fault) {
            *self.fault.lock().unwrap() = Some(next);
        }

        pub(super) async fn read_page(&self, route: &str) -> String {
            reqwest::get(format!("{}{}", self.base_url, route))
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .text()
                .await
                .unwrap()
        }

        fn consume_fault(&self, expected: Fault) -> bool {
            let mut fault = self.fault.lock().unwrap();
            if *fault == Some(expected) {
                *fault = None;
                true
            } else {
                false
            }
        }

        fn error(stage: ReleaseDeliveryStage, detail: &str) -> ReleaseDeliveryError {
            ReleaseDeliveryError {
                stage,
                detail: detail.to_string(),
            }
        }
    }

    #[async_trait::async_trait]
    impl PublicReleaseDelivery for ControlledDelivery {
        fn preflight(&self) -> Result<(), ReleaseDeliveryError> {
            Ok(())
        }

        fn deploy(
            &self,
            release: &Path,
            _previous: Option<&Path>,
        ) -> Result<(), ReleaseDeliveryError> {
            self.deployments.fetch_add(1, Ordering::SeqCst);
            if self.consume_fault(Fault::Upload) {
                return Err(Self::error(
                    ReleaseDeliveryStage::Upload,
                    "injected upload failure",
                ));
            }
            let manifest: serde_json::Value = serde_json::from_slice(
                &std::fs::read(release.join("alegria-static-manifest.json"))
                    .map_err(|err| Self::error(ReleaseDeliveryStage::Upload, &err.to_string()))?,
            )
            .map_err(|err| Self::error(ReleaseDeliveryStage::Upload, &err.to_string()))?;
            let mut paths = vec![
                ("sitemap.xml".to_string(), "/sitemap.xml".to_string()),
                ("robots.txt".to_string(), "/robots.txt".to_string()),
            ];
            for page in manifest["pages"].as_array().ok_or_else(|| {
                Self::error(
                    ReleaseDeliveryStage::Upload,
                    "missing release manifest pages",
                )
            })? {
                let route = page["canonical_url_path"].as_str().ok_or_else(|| {
                    Self::error(ReleaseDeliveryStage::Upload, "missing canonical route")
                })?;
                let relative = if route == "/" {
                    "index.html".to_string()
                } else {
                    format!("{}/index.html", route.trim_matches('/'))
                };
                paths.push((relative, route.to_string()));
            }
            let mut files = HashMap::new();
            for (path, route) in paths {
                let bytes = std::fs::read(release.join(path))
                    .map_err(|err| Self::error(ReleaseDeliveryStage::Upload, &err.to_string()))?;
                files.insert(route, bytes);
            }
            *self.http.files.lock().unwrap() = files;
            Ok(())
        }

        async fn verify(
            &self,
            origin: &str,
            files: &[PublicReleaseFile],
        ) -> Result<(), ReleaseDeliveryError> {
            let parsed = reqwest::Url::parse(origin)
                .map_err(|err| Self::error(ReleaseDeliveryStage::Readback, &err.to_string()))?;
            if parsed.scheme() != "https" || parsed.host_str() != Some("staging.alegria.by") {
                return Err(Self::error(
                    ReleaseDeliveryStage::Readback,
                    "unexpected public origin",
                ));
            }
            if self.consume_fault(Fault::Readback) {
                self.http
                    .fail_next_read
                    .store(true, std::sync::atomic::Ordering::SeqCst);
            }
            let client = reqwest::Client::new();
            for file in files.iter().filter(|file| !file.public_route.is_empty()) {
                let response = client
                    .get(format!("{}{}", self.base_url, file.public_route))
                    .send()
                    .await
                    .map_err(|err| Self::error(ReleaseDeliveryStage::Readback, &err.to_string()))?;
                if response.status() != StatusCode::OK {
                    return Err(Self::error(
                        ReleaseDeliveryStage::Readback,
                        "HTTP readback failed",
                    ));
                }
                let bytes = response
                    .bytes()
                    .await
                    .map_err(|err| Self::error(ReleaseDeliveryStage::Readback, &err.to_string()))?;
                if bytes.as_ref() != file.bytes.as_slice() {
                    return Err(Self::error(
                        ReleaseDeliveryStage::Readback,
                        "public bytes differ",
                    ));
                }
            }
            Ok(())
        }
    }

    pub(super) async fn start() -> (ControlledDelivery, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let http = Arc::new(PublicHttpState::default());
        let server_http = http.clone();
        let server = tokio::spawn(async move {
            let _ = axum::serve(
                listener,
                Router::new()
                    .route("/{*path}", get(serve_file))
                    .route("/", get(serve_file))
                    .with_state(server_http),
            )
            .await;
        });
        let delivery = ControlledDelivery {
            base_url: base_url.clone(),
            http,
            fault: Mutex::new(None),
            deployments: AtomicUsize::new(0),
        };
        (delivery, server)
    }
}

#[cfg(all(feature = "e2e", unix))]
#[tokio::test]
#[serial]
async fn publishing_a17_postgres_outbox_http_faults_and_recovery() {
    use axum::{
        extract::State,
        http::{StatusCode, Uri},
        response::IntoResponse,
        routing::get,
        Router,
    };
    use contracts::generated::alegria::temporal::v1::{
        FinalizePublishInputPayload, PublishArtifact, RenderPreviewValidateOutputPayload,
    };
    use infrastructure::adapters::sqlx_seo_cms_adapter::{
        persist_finalize_publish_output_with_delivery, recover_pending_publication_with_delivery,
    };
    use seo_ports::{
        PublicReleaseDelivery, PublicReleaseFile, ReleaseDeliveryError, ReleaseDeliveryStage,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::{
        collections::HashMap,
        path::Path,
        sync::{Arc, Mutex},
    };

    use publication_http_fixture::Fault;

    async fn revision(
        pool: &sqlx::PgPool,
        root: &Path,
        page: &str,
        brief: &str,
        blueprint: &str,
        ordinal: i32,
    ) -> FinalizePublishInputPayload {
        let draft = format!("{page}-draft-{ordinal}");
        let rev = format!("{page}-revision-{ordinal}");
        let artifact_key = format!("{page}-artifact-{ordinal}");
        let run_id = Uuid::new_v4().to_string();
        let candidate = root.join(format!("candidate-{ordinal}"));
        std::fs::create_dir(&candidate).unwrap();
        std::fs::write(candidate.join("index.html"), format!("release-{ordinal}")).unwrap();
        std::fs::write(candidate.join("sitemap.xml"), b"<sitemap/>").unwrap();
        std::fs::write(candidate.join("robots.txt"), b"User-agent: *\n").unwrap();
        let manifest = serde_json::json!({
            "base_url": "https://staging.alegria.by",
            "navigation_fingerprint": infrastructure::adapters::sqlx_static_site_adapter::navigation_fingerprint(&[]),
            "page_count": 1,
            "pages": [{
                "page_node_key": page,
                "revision_id": rev,
                "status": "approved",
                "canonical_url_path": "/",
            }],
        });
        std::fs::write(
            candidate.join("alegria-static-manifest.json"),
            manifest.to_string(),
        )
        .unwrap();
        let meta = serde_json::json!({
            "candidate_output_dir": candidate.to_str().unwrap(),
            "public_output_dir": root.join("public").to_str().unwrap(),
            "base_url": "https://staging.alegria.by",
            "run_id": run_id,
            "page_node_key": page,
            "revision_id": rev,
        });
        sqlx::query("INSERT INTO site.page_drafts (page_draft_key,page_node_key,page_brief_key,draft_revision,body_markdown,truth_snapshot_ref) VALUES ($1,$2,$3,$4,'approved content',$5)")
            .bind(&draft).bind(page).bind(brief).bind(ordinal)
            .bind(format!("truth-{ordinal}"))
            .execute(pool).await.unwrap();
        sqlx::query("INSERT INTO site.cms_page_revisions (revision_id,page_node_key,page_draft_key,page_brief_key,title,h1,blueprint_key,revision_status) VALUES ($1,$2,$3,$4,'Published page','Published page',$5,'approved')")
            .bind(&rev).bind(page).bind(&draft).bind(brief).bind(blueprint)
            .execute(pool).await.unwrap();
        sqlx::query("INSERT INTO site.publish_artifacts (artifact_key,page_node_key,revision_id,artifact_uri,manifest_json,status) VALUES ($1,$2,$3,$4,$5,'built_pending_validation')")
            .bind(&artifact_key).bind(page).bind(&rev)
            .bind(candidate.to_str().unwrap()).bind(sqlx::types::Json(meta.clone()))
            .execute(pool).await.unwrap();
        FinalizePublishInputPayload {
            run_id,
            page_node_key: page.to_string(),
            revision_id: rev.clone(),
            render_validation: Some(RenderPreviewValidateOutputPayload {
                verdict: "render_ready".to_string(),
                ..Default::default()
            }),
            publish_artifact: Some(PublishArtifact {
                artifact_key,
                page_node_key: page.to_string(),
                revision_id: rev,
                artifact_type: "static_manifest".to_string(),
                artifact_uri: candidate.to_str().unwrap().to_string(),
                manifest_json: meta.to_string(),
                status: "built_pending_validation".to_string(),
            }),
        }
    }

    // Produce a genuine full-site candidate: the approved target and all
    // currently published dependencies are represented by their exact HTML.
    fn site_candidate(
        input: &FinalizePublishInputPayload,
        pages: &[(&str, &str, &str, &str, &str)],
    ) {
        let root = Path::new(&input.publish_artifact.as_ref().unwrap().artifact_uri);
        let mut manifest_pages = Vec::new();
        for &(page, revision, status, route, html) in pages {
            let relative = if route == "/" {
                "index.html".to_string()
            } else {
                format!("{}/index.html", route.trim_matches('/'))
            };
            let path = root.join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, html).unwrap();
            manifest_pages.push(serde_json::json!({
                "page_node_key": page,
                "revision_id": revision,
                "status": status,
                "canonical_url_path": route,
            }));
        }
        let manifest = serde_json::json!({
            "base_url": "https://staging.alegria.by",
            "navigation_fingerprint": infrastructure::adapters::sqlx_static_site_adapter::navigation_fingerprint(&[]),
            "page_count": manifest_pages.len(),
            "pages": manifest_pages,
        });
        std::fs::write(
            root.join("alegria-static-manifest.json"),
            manifest.to_string(),
        )
        .unwrap();
    }

    let pg = PostgresHarness::start().await.unwrap();
    let pool = &pg.pool;
    let root = std::env::temp_dir().join(format!("alegria-a17-{}", Uuid::new_v4()));
    std::fs::create_dir(&root).unwrap();
    let _env = integration_harness::env_overrides::EnvOverrideGuard::apply([
        (
            "SEO_STATIC_OUTPUT_DIR".to_string(),
            root.join("public").to_str().unwrap().into(),
        ),
        (
            "SEO_STATIC_RELEASE_ROOT".to_string(),
            root.to_str().unwrap().into(),
        ),
        (
            "SEO_STATIC_BASE_URL".to_string(),
            "https://staging.alegria.by".to_string(),
        ),
    ]);
    let (delivery, server) = publication_http_fixture::start().await;
    let base_url = delivery.base_url.clone();

    let marker = Uuid::new_v4().simple().to_string();
    let page = format!("publish-a17-page-{marker}");
    let scope = format!("publish-a17-scope-{marker}");
    let blueprint = format!("publish-a17-blueprint-{marker}");
    let brief = format!("publish-a17-brief-{marker}");
    sqlx::query("INSERT INTO site.site_scopes (scope_signature,locale) VALUES ($1,'ru')")
        .bind(&scope)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO site.page_blueprints (blueprint_key,page_type_key,dominant_intent) VALUES ($1,'country_hub_page','informational')")
        .bind(&blueprint).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO site.page_nodes (page_node_key,scope_signature,blueprint_key,page_type_key,dominant_intent,canonical_slug,canonical_url_path,lifecycle_state) VALUES ($1,$2,$3,'country_hub_page','informational','root','/','approved')")
        .bind(&page).bind(&scope).bind(&blueprint).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO site.page_briefs (page_brief_key,page_node_key,blueprint_key,title) VALUES ($1,$2,$3,'First page')")
        .bind(&brief).bind(&page).bind(&blueprint).execute(pool).await.unwrap();
    let first = revision(pool, &root, &page, &brief, &blueprint, 1).await;
    sqlx::query("INSERT INTO site.cms_pages (page_node_key,scope_signature,canonical_url_path,locale_code,page_type_key,dominant_intent_key,cms_document_id,current_revision_id,current_status) VALUES ($1,$2,'/','ru','country_hub_page','informational',$3,$4,'approved')")
        .bind(&page).bind(&scope).bind(format!("doc-{marker}")).bind(&first.revision_id)
        .execute(pool).await.unwrap();

    let planned = seo_application::review_publish::plan_finalize_publish(&first);
    assert_eq!(planned.verdict, "ready_for_release");
    let published =
        persist_finalize_publish_output_with_delivery(pool, &first, &planned, &delivery)
            .await
            .unwrap();
    assert_eq!(published.verdict, "published");
    assert_eq!(
        reqwest::get(&base_url).await.unwrap().text().await.unwrap(),
        "release-1"
    );
    let first_outbox: i64 = sqlx::query_scalar(
        "SELECT count(*)::bigint FROM system.sync_outbox WHERE aggregate_key=$1 AND event_type='seo_page_published'"
    ).bind(&page).fetch_one(pool).await.unwrap();
    assert_eq!(first_outbox, 1);

    let second = revision(pool, &root, &page, &brief, &blueprint, 2).await;
    let planned = seo_application::review_publish::plan_finalize_publish(&second);
    for fault in [Fault::Upload, Fault::Readback] {
        delivery.set_fault(fault);
        let blocked =
            persist_finalize_publish_output_with_delivery(pool, &second, &planned, &delivery)
                .await
                .unwrap();
        assert_eq!(blocked.verdict, "blocked");
        assert!(blocked
            .blocking_reasons
            .contains(&"public_deployment_unverified".to_string()));
        assert_eq!(
            reqwest::get(&base_url).await.unwrap().text().await.unwrap(),
            "release-1"
        );
        let live: (String, String) = sqlx::query_as(
            "SELECT current_revision_id,current_status FROM site.cms_pages WHERE page_node_key=$1",
        )
        .bind(&page)
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!(live, (first.revision_id.clone(), "published".to_string()));
        // A fresh validation of the same immutable candidate makes a retry possible.
        sqlx::query("UPDATE site.publish_artifacts SET status='built_pending_validation' WHERE artifact_key=$1")
            .bind(second.publish_artifact.as_ref().unwrap().artifact_key.as_str())
            .execute(pool).await.unwrap();
        sqlx::query(
            "UPDATE site.cms_page_revisions SET revision_status='approved' WHERE revision_id=$1",
        )
        .bind(&second.revision_id)
        .execute(pool)
        .await
        .unwrap();
    }
    let published =
        persist_finalize_publish_output_with_delivery(pool, &second, &planned, &delivery)
            .await
            .unwrap();
    assert_eq!(published.verdict, "published");
    assert_eq!(
        reqwest::get(&base_url).await.unwrap().text().await.unwrap(),
        "release-2"
    );
    let pointers: (String, String) = sqlx::query_as(
        "SELECT current_revision_id,rollback_revision_id FROM site.cms_pages WHERE page_node_key=$1"
    ).bind(&page).fetch_one(pool).await.unwrap();
    assert_eq!(
        pointers,
        (second.revision_id.clone(), first.revision_id.clone())
    );
    let outbox_before: i64 = sqlx::query_scalar(
        "SELECT count(*)::bigint FROM system.sync_outbox WHERE aggregate_key=$1 AND event_type='seo_page_published'"
    ).bind(&page).fetch_one(pool).await.unwrap();
    assert_eq!(outbox_before, 2);
    // A lost acknowledgement must not produce a blocked event or duplicate effect.
    let replay = persist_finalize_publish_output_with_delivery(pool, &second, &planned, &delivery)
        .await
        .unwrap();
    assert_eq!(replay.verdict, "published");
    let outbox_after: i64 = sqlx::query_scalar(
        "SELECT count(*)::bigint FROM system.sync_outbox WHERE aggregate_key=$1 AND event_type='seo_page_published'"
    ).bind(&page).fetch_one(pool).await.unwrap();
    assert_eq!(outbox_after, outbox_before);

    // A completed A may be resumed after B committed. It must not rewind the
    // public symlink, Cloudflare upload, CMS pointer, or logical Outbox.
    let deployed_before = delivery.deployments.load(Ordering::SeqCst);
    let live_before = std::fs::read_link(root.join("public")).unwrap();
    let stale = persist_finalize_publish_output_with_delivery(
        pool,
        &first,
        &seo_application::review_publish::plan_finalize_publish(&first),
        &delivery,
    )
    .await
    .expect_err("late completed A must not republish after B");
    assert!(format!("{stale:?}").contains("stale_publish_candidate"));
    assert_eq!(delivery.deployments.load(Ordering::SeqCst), deployed_before);
    assert_eq!(
        std::fs::read_link(root.join("public")).unwrap(),
        live_before
    );
    assert_eq!(
        reqwest::get(&base_url).await.unwrap().text().await.unwrap(),
        "release-2"
    );
    let current_after_late_a: String =
        sqlx::query_scalar("SELECT current_revision_id FROM site.cms_pages WHERE page_node_key=$1")
            .bind(&page)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(current_after_late_a, second.revision_id);
    let events_after_late_a: i64 = sqlx::query_scalar(
        "SELECT count(*)::bigint FROM system.sync_outbox WHERE aggregate_key=$1 AND event_type='seo_page_published'",
    )
    .bind(&page)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(events_after_late_a, outbox_before);

    // Simulate process death after external switch, before committing the
    // third release in PostgreSQL. Startup must restore the second release.
    let committed_release = std::fs::read_link(root.join("public")).unwrap();
    let uncommitted_release = root.join("crash-published");
    std::fs::create_dir(&uncommitted_release).unwrap();
    for (name, bytes) in [
        ("index.html", b"uncommitted".as_slice()),
        ("sitemap.xml", b"<sitemap/>".as_slice()),
        ("robots.txt", b"User-agent: *\n".as_slice()),
    ] {
        std::fs::write(uncommitted_release.join(name), bytes).unwrap();
    }
    // The test delivery reads the release's complete page manifest, just as
    // it does for actual multi-page publications. Preserve the committed page
    // map while simulating a crash after switching to different HTML bytes.
    std::fs::copy(
        committed_release.join("alegria-static-manifest.json"),
        uncommitted_release.join("alegria-static-manifest.json"),
    )
    .unwrap();
    delivery.deploy(&uncommitted_release, None).unwrap();
    let next_pointer = root.join(".a17-switch");
    std::os::unix::fs::symlink(&uncommitted_release, &next_pointer).unwrap();
    std::fs::rename(&next_pointer, root.join("public")).unwrap();
    std::fs::write(
        root.join(".alegria-pending-publication.json"),
        serde_json::json!({
            "new_release": uncommitted_release,
            "previous": committed_release.clone(),
            "page_node_key": page,
            "revision_id": "uncommitted-third-revision",
            "artifact_key": "uncommitted-third-artifact",
        })
        .to_string(),
    )
    .unwrap();
    recover_pending_publication_with_delivery(pool, &delivery)
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_link(root.join("public")).unwrap(),
        committed_release
    );
    assert_eq!(
        reqwest::get(&base_url).await.unwrap().text().await.unwrap(),
        "release-2"
    );
    assert!(!root.join(".alegria-pending-publication.json").exists());

    // Publish a real two-page release, then advance only its dependency.
    // A complete candidate with an older dependency revision must not pass
    // merely because its own approved target revision still exists.
    let extra_page = format!("publish-a17-extra-{marker}");
    let extra_brief = format!("publish-a17-extra-brief-{marker}");
    sqlx::query("INSERT INTO site.page_nodes (page_node_key,scope_signature,blueprint_key,page_type_key,dominant_intent,canonical_slug,canonical_url_path,lifecycle_state) VALUES ($1,$2,$3,'country_hub_page','informational','extra','/extra','approved')")
        .bind(&extra_page).bind(&scope).bind(&blueprint)
        .execute(pool).await.unwrap();
    sqlx::query("INSERT INTO site.page_briefs (page_brief_key,page_node_key,blueprint_key,title) VALUES ($1,$2,$3,'Extra page')")
        .bind(&extra_brief).bind(&extra_page).bind(&blueprint)
        .execute(pool).await.unwrap();
    let extra_v1 = revision(pool, &root, &extra_page, &extra_brief, &blueprint, 3).await;
    sqlx::query("INSERT INTO site.cms_pages (page_node_key,scope_signature,canonical_url_path,locale_code,page_type_key,dominant_intent_key,cms_document_id,current_revision_id,current_status) VALUES ($1,$2,'/extra','ru','country_hub_page','informational',$3,$4,'approved')")
        .bind(&extra_page).bind(&scope).bind(format!("doc-extra-{marker}"))
        .bind(&extra_v1.revision_id).execute(pool).await.unwrap();
    site_candidate(
        &extra_v1,
        &[
            (&page, &second.revision_id, "published", "/", "release-2"),
            (
                &extra_page,
                &extra_v1.revision_id,
                "approved",
                "/extra",
                "extra-v1",
            ),
        ],
    );
    let first_extra = persist_finalize_publish_output_with_delivery(
        pool,
        &extra_v1,
        &seo_application::review_publish::plan_finalize_publish(&extra_v1),
        &delivery,
    )
    .await
    .unwrap();
    assert_eq!(first_extra.verdict, "published");
    assert_eq!(
        reqwest::get(&base_url).await.unwrap().text().await.unwrap(),
        "release-2"
    );
    assert_eq!(
        reqwest::get(format!("{base_url}/extra"))
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
        "extra-v1"
    );

    let old_manifest = revision(pool, &root, &page, &brief, &blueprint, 4).await;
    site_candidate(
        &old_manifest,
        &[
            (
                &page,
                &old_manifest.revision_id,
                "approved",
                "/",
                "late-root",
            ),
            (
                &extra_page,
                &extra_v1.revision_id,
                "published",
                "/extra",
                "extra-v1",
            ),
        ],
    );
    let extra_v2 = revision(pool, &root, &extra_page, &extra_brief, &blueprint, 5).await;
    site_candidate(
        &extra_v2,
        &[
            (&page, &second.revision_id, "published", "/", "release-2"),
            (
                &extra_page,
                &extra_v2.revision_id,
                "approved",
                "/extra",
                "extra-v2",
            ),
        ],
    );
    let second_extra = persist_finalize_publish_output_with_delivery(
        pool,
        &extra_v2,
        &seo_application::review_publish::plan_finalize_publish(&extra_v2),
        &delivery,
    )
    .await
    .unwrap();
    assert_eq!(second_extra.verdict, "published");
    assert_eq!(
        reqwest::get(format!("{base_url}/extra"))
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
        "extra-v2"
    );
    let deployed_before = delivery.deployments.load(Ordering::SeqCst);
    let live_before = std::fs::read_link(root.join("public")).unwrap();
    let root_events_before: i64 = sqlx::query_scalar(
        "SELECT count(*)::bigint FROM system.sync_outbox WHERE aggregate_key=$1 AND event_type='seo_page_published'",
    )
    .bind(&page)
    .fetch_one(pool)
    .await
    .unwrap();
    let stale_dependency = persist_finalize_publish_output_with_delivery(
        pool,
        &old_manifest,
        &seo_application::review_publish::plan_finalize_publish(&old_manifest),
        &delivery,
    )
    .await
    .expect_err("old full-site dependency revision must not replace newer HTML");
    assert!(format!("{stale_dependency:?}").contains("stale_publish_candidate"));
    assert_eq!(delivery.deployments.load(Ordering::SeqCst), deployed_before);
    assert_eq!(
        std::fs::read_link(root.join("public")).unwrap(),
        live_before
    );
    assert_eq!(
        reqwest::get(&base_url).await.unwrap().text().await.unwrap(),
        "release-2"
    );
    assert_eq!(
        reqwest::get(format!("{base_url}/extra"))
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
        "extra-v2"
    );
    let final_revisions: Vec<(String, String)> = sqlx::query_as(
        "SELECT page_node_key, current_revision_id FROM site.cms_pages WHERE page_node_key=$1 OR page_node_key=$2 ORDER BY page_node_key",
    )
    .bind(&page)
    .bind(&extra_page)
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(final_revisions.len(), 2);
    assert_eq!(
        final_revisions
            .iter()
            .find(|(key, _)| key == &page)
            .unwrap()
            .1,
        second.revision_id
    );
    assert_eq!(
        final_revisions
            .iter()
            .find(|(key, _)| key == &extra_page)
            .unwrap()
            .1,
        extra_v2.revision_id
    );
    let old_candidate_status: (String, String) = sqlx::query_as(
        "SELECT r.revision_status,a.status FROM site.cms_page_revisions r JOIN site.publish_artifacts a ON a.revision_id=r.revision_id WHERE r.revision_id=$1",
    )
    .bind(&old_manifest.revision_id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(
        old_candidate_status,
        (
            "approved".to_string(),
            "built_pending_validation".to_string()
        )
    );
    let root_events_after: i64 = sqlx::query_scalar(
        "SELECT count(*)::bigint FROM system.sync_outbox WHERE aggregate_key=$1 AND event_type='seo_page_published'",
    )
    .bind(&page)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(root_events_after, root_events_before);
    assert!(!root.join(".alegria-pending-publication.json").exists());
    server.abort();
    std::fs::remove_dir_all(&root).unwrap();
}
