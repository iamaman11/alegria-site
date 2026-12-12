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
        expected_origin: reqwest::Url,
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
            // URL parsing canonicalizes a bare HTTPS origin with a root slash.
            // Compare the entire normalized URL, not a raw string or only the host.
            if parsed.scheme() != "https" || parsed != self.expected_origin {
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

    pub(super) async fn start(expected_origin: &str) -> (ControlledDelivery, tokio::task::JoinHandle<()>) {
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
            expected_origin: reqwest::Url::parse(expected_origin).expect("valid fixture origin"),
            http,
            fault: Mutex::new(None),
            deployments: AtomicUsize::new(0),
        };
        (delivery, server)
    }
}

// Positive checks of the very same native transaction core invoked by the
// Temporal Publishing owner. Only the existing narrow delivery port is
// controlled: real PG, canonical CMS receipts, immutable files and actual
// loopback HTTP reads. No production transport override or live acceptance.
#[cfg(all(feature = "e2e", unix))]
#[tokio::test]
#[serial]
async fn publishing_a17_native_core_delivery_verification_and_history() {
    use editorial_core::cms_review_contracts::{
        cms_document_id, CheckCmsReviewDecision, CmsApprovedRevisionV1,
        CmsDecisionCheckInputV1, CmsDecisionReceiptV1, CmsReviewRequestV1,
        CmsRevisionIdentityV1,
    };
    use editorial_core::operation_owner_schema_json::cms_revision_hash;
    use editorial_core::owner_pure_operations::{
        EditorialContractEvidenceV1, EditorialDraftInputV1, NormalizeEditorialDraft,
    };
    use editorial_core::publishing_contracts::{
        PreviewAssessmentV1, PreviewStatusV1, PublishingFailureV1,
        ReleaseCheckInputV1, ReleaseDeliverInputV1, ReleaseVerifyInputV1,
        ReleaseVerificationV1,
    };
    use infrastructure::adapters::sqlx_seo_cms_adapter::{
        deliver_native_publishing_release, materialize_publishing_candidate,
        record_native_publishing_admission_in_tx,
        verify_and_finalize_native_publishing_release,
    };
    use infrastructure::adapters::static_site_builder_adapter::render_native_publishing_candidate_in_tx;
    use operation_protocol::{owner_content_hash, OwnerPureOperation};
    use serde_json::{json, Value};
    use std::sync::atomic::Ordering;
    const TENANT: &str = "native-publishing-tenant";
    const CONTEXT: &str = "native-publishing-context";
    const PAGE: &str = "native-publishing-page";
    // Same exact origin as the canonical Cloudflare adapter. HTTP readback
    // is still provided by the isolated loopback fixture; no upload occurs.
    const ORIGIN: &str = "https://alegria-seo-staging.alegria-site.workers.dev";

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
        include_str!("../../../../../db/migrations/20261204_0008_native_site_plan_commit.sql"),
        include_str!("../../../../../db/migrations/20261204_0010_knowledge_vector_at_most_once.sql"),
        include_str!("../../../../../db/migrations/20261204_0012_dataforseo_exact_query_start.sql"),
        include_str!("../../../../../db/migrations/20261204_0013_native_cms_review_transactions.sql"),
        include_str!("../../../../../db/migrations/20261204_0014_native_cms_exact_admission.sql"),
        include_str!("../../../../../db/migrations/20261204_0015_native_publishing_admission.sql"),
        include_str!("../../../../../db/migrations/20261207_0004_subject_context_ownership.sql"),
        include_str!("../../../../../db/migrations/20261207_0005_site_scope_subject_identity.sql"),
        include_str!("../../../../../db/migrations/20261209_0003_published_graph_evidence.sql"),
    ] {
        sqlx::raw_sql(migration).execute(&pg.pool).await.unwrap();
    }
    let pool = &pg.pool;
    sqlx::raw_sql(r#"
        INSERT INTO kb.visa_contexts(context_key,country_code,visa_family,citizenship_code)
            VALUES ('native-publishing-context','ZZ','tourist','BY');
        INSERT INTO pipeline.tenant_context_ownership(context_key,tenant_id)
            VALUES ('native-publishing-context','native-publishing-tenant');
        INSERT INTO site.site_scopes(scope_signature,locale,context_key)
            VALUES ('native-publishing-scope','en','native-publishing-context');
        INSERT INTO site.page_blueprints(blueprint_key,page_type_key,dominant_intent)
            VALUES ('native-publishing-blueprint','country_hub_page','informational');
        INSERT INTO site.page_nodes(page_node_key,scope_signature,blueprint_key,page_type_key,
            dominant_intent,canonical_slug,canonical_url_path,lifecycle_state)
            VALUES ('native-publishing-page','native-publishing-scope','native-publishing-blueprint',
                'country_hub_page','informational','review','/review/','draft_ready');
        INSERT INTO site.page_briefs(page_brief_key,page_node_key,blueprint_key,title,meta_description,status,required_sections)
            VALUES ('native-publishing-brief','native-publishing-page','native-publishing-blueprint',
                'Review','Terms','ready','["overview"]');
    "#).execute(pool).await.unwrap();

    let root = std::env::temp_dir().join(format!("alegria-native-publishing-{}", Uuid::new_v4()));
    std::fs::create_dir(&root).unwrap();
    struct ReleaseRoot(std::path::PathBuf);
    impl Drop for ReleaseRoot {
        fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
    }
    let root_guard = ReleaseRoot(root);
    let root = &root_guard.0;
    let _env = env_overrides::EnvOverrideGuard::apply([
        ("SEO_STATIC_OUTPUT_DIR".into(), root.join("public").to_str().unwrap().into()),
        ("SEO_STATIC_RELEASE_ROOT".into(), root.to_str().unwrap().into()),
        ("SEO_STATIC_BASE_URL".into(), ORIGIN.into()),
    ]);
    let (delivery, server) = publication_http_fixture::start(ORIGIN).await;
    let deployment_script=std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../automation/deploy_seo_static_cloudflare.py").canonicalize().unwrap();
    let cloudflare_preflight=|release:&std::path::Path|{
        let output=std::process::Command::new("python3").arg(&deployment_script)
            .arg(release).arg("--release-root").arg(root)
            .env_remove("CLOUDFLARE_API_TOKEN").env_remove("CLOUDFLARE_ACCOUNT_ID")
            .output().expect("native Cloudflare preflight process");
        assert!(output.status.success(),"native release failed actual Cloudflare preflight: {}\n{}",
            String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
        assert!(String::from_utf8_lossy(&output.stdout).contains("SEO_CLOUDFLARE_DEPLOY: PREFLIGHT_ONLY; no public change made"));
        assert!(!String::from_utf8_lossy(&output.stdout).contains("SEO_CLOUDFLARE_STAGE=upload"));
    };
    let mut previous: Option<ReleaseVerificationV1> = None;
    let mut latest: Option<ReleaseVerificationV1> = None;
    for ordinal in 1..=2 {
        let draft_key = format!("native-publishing-draft-{ordinal}");
        let revision_id = format!("native-publishing-revision-{ordinal}");
        let body = format!("Native release number {ordinal}");
        let markdown = format!("# Review\n\n## Coverage\n\n{body}\n");
        let truth_ref = format!("truth-{ordinal}");
        let draft: EditorialDraftInputV1 = serde_json::from_value(json!({
            "page_node_key":PAGE,"draft_key":draft_key,"title":"Review","meta_description":"Terms",
            "draft":{"body_markdown":markdown,"locale":"en","truth_snapshot_ref":truth_ref,
                "schema_markup_json":"{\"@type\":\"Article\"}",
                "sections":[{"role":"overview","heading":"Coverage","body_markdown":body,
                    "support_refs":[],"required":true}],
                "expected_required_sections":["overview"],
                "blocks":[{"role":"overview","block_type":"prose","heading":"Coverage",
                    "markdown":body,"support_refs":[],"required":true}],
                "claims":[],"traceability":[],"verified_support":[],"supported_fragments":[]}
        })).unwrap();
        let normalized = NormalizeEditorialDraft::evaluate(&draft).unwrap();
        let normalized_json = serde_json::to_value(&normalized).unwrap();
        sqlx::query("INSERT INTO site.page_drafts(page_draft_key,page_node_key,page_brief_key,
            draft_revision,body_markdown,truth_snapshot_ref,qa_verdict,traceability_manifest,
            normalized_editorial_revision,qa_blockers)
            VALUES($1,$2,'native-publishing-brief',$3,$4,$5,'publish_ready',$6,$7,$8)")
            .bind(&draft_key).bind(PAGE).bind(ordinal).bind(&markdown).bind(&truth_ref)
            .bind(json!({"content_blocks":[{"section_role":"overview","block_type":"prose",
                "heading":"Coverage","markdown":body,"support_refs":[],"required":true}],
                "claim_ledger":[],"traceability_entries":[],
                "schema_markup_json":"{\"@type\":\"Article\"}","faq_json":"[]","llm_provider_key":"manual"}))
            .bind(&normalized_json)
            .bind(json!({"blocking_reasons":[],"blockers":[],"required_next_action":"request_human_review"}))
            .execute(pool).await.unwrap();
        // Exercise the existing private CMS transaction functions to obtain
        // real immutable prerequisites. They are not user or Temporal Starts.
        let candidate = CmsRevisionIdentityV1 {
            page_node_key: PAGE.into(), revision_id: revision_id.clone(),
            draft_key: draft_key.clone(), revision_hash: cms_revision_hash(&normalized).unwrap(),
        };
        let request_key = owner_content_hash(format!("native-request-{ordinal}").as_bytes());
        let request: CmsReviewRequestV1 = serde_json::from_value(sqlx::query_scalar::<_,Value>(
            "SELECT pipeline.record_cms_review_request_v1($1,$2,$3,$4,$5,$6,$7)")
            .bind(TENANT).bind(CONTEXT).bind(&request_key)
            .bind(serde_json::to_value(&candidate).unwrap()).bind(&normalized_json)
            .bind(json!({"page_node_key":PAGE,"revision_id":revision_id,
                "status":"conditionally_eligible","evidence_basis":"caller_supplied","issues":[]}))
            .bind(cms_document_id(PAGE)).fetch_one(pool).await.unwrap()).unwrap();
        let decision_input: CmsDecisionCheckInputV1 = serde_json::from_value(json!({
            "request":request,"decision":{"request_key":request.request_key,"candidate":request.candidate,
                "actor_role":"seo_editor","decision":"approved","reason":"checked","source":"cms"}
        })).unwrap();
        let checked = CheckCmsReviewDecision::evaluate(&decision_input).unwrap();
        let decision: CmsDecisionReceiptV1 = serde_json::from_value(sqlx::query_scalar::<_,Value>(
            "SELECT pipeline.record_cms_review_decision_v1($1,$2,$3,$4,$5,$6)")
            .bind(TENANT).bind(CONTEXT)
            .bind(owner_content_hash(format!("native-decision-{ordinal}").as_bytes()))
            .bind("isolated-editor").bind(serde_json::to_value(&checked).unwrap())
            .bind("resolved").fetch_one(pool).await.unwrap()).unwrap();
        let approved = CmsApprovedRevisionV1 { revision: normalized, decision };
        let mut tx = pool.begin().await.unwrap();
        let rendered = render_native_publishing_candidate_in_tx(
            &mut tx, TENANT, CONTEXT, ORIGIN, &approved).await.unwrap();
        tx.commit().await.unwrap();
        // The native renderer canonicalizes non-root routes without a trailing slash.
        assert_eq!(rendered.pages.len(), 1);
        assert_eq!(rendered.pages[0].canonical_url_path, "/review");
        let artifact = materialize_publishing_candidate(root, &rendered).unwrap();
        let preview = PreviewAssessmentV1 {
            candidate_hash: artifact.candidate_hash.clone(),
            materialization_key: artifact.materialization_key.clone(),
            status: PreviewStatusV1::ConditionallyReady,
            evidence_basis: EditorialContractEvidenceV1::CallerSupplied,
            diagnostics: Vec::new(),
        };
        let mut tx = pool.begin().await.unwrap();
        let admission = record_native_publishing_admission_in_tx(
            &mut tx, TENANT, CONTEXT, ORIGIN, root,
            &ReleaseCheckInputV1 { approved, artifact: artifact.clone(), preview }).await.unwrap();
        tx.commit().await.unwrap();
        let input = ReleaseDeliverInputV1 { admission, artifact: artifact.clone() };

        // Delivery acknowledges a deployed release, not verified or
        // finalized CMS state. Repetition must not upload another time.
        let deliver_run = Uuid::new_v4();
        let receipt = deliver_native_publishing_release(
            pool, TENANT, CONTEXT, ORIGIN, root, deliver_run, &input, &delivery).await.unwrap();
        assert_eq!(receipt.admission, input.admission);
        assert_eq!(delivery.deployments.load(Ordering::SeqCst), ordinal as usize);
        assert_eq!(std::fs::read_link(root.join("public")).unwrap(), root.join(&receipt.release_key));
        // Check the actual immutable release, not a separately synthesized
        // deployment fixture. The real adapter must accept its manifest,
        // marker, origin and exact public-only assets without credentials.
        cloudflare_preflight(&root.join(&receipt.release_key));
        let stored: Value = sqlx::query_scalar(
            "SELECT result_payload FROM pipeline.publishing_delivery_receipts_v1 WHERE delivery_key=$1")
            .bind(&receipt.delivery_key).fetch_one(pool).await.unwrap();
        assert_eq!(stored, serde_json::to_value(&receipt).unwrap());
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pipeline.publishing_finalizations_v1 WHERE delivery_key=$1")
            .bind(&receipt.delivery_key).fetch_one(pool).await.unwrap();
        assert_eq!(count,0);
        let repeated = deliver_native_publishing_release(
            pool, TENANT, CONTEXT, ORIGIN, root, Uuid::new_v4(), &input, &delivery).await.unwrap();
        assert_eq!(receipt,repeated);
        assert_eq!(delivery.deployments.load(Ordering::SeqCst), ordinal as usize);
        assert!(delivery.read_page("/review").await.contains(&body));

        // New independent verification input and run. Failed public HTTP
        // readback must not commit verification or canonical publication.
        let verify = ReleaseVerifyInputV1 { delivery: receipt.clone(), artifact };
        delivery.set_fault(publication_http_fixture::Fault::Readback);
        let rejected = verify_and_finalize_native_publishing_release(
            pool,TENANT,CONTEXT,ORIGIN,root,&Uuid::new_v4().to_string(),&verify,&delivery).await;
        assert_eq!(rejected.unwrap_err(), PublishingFailureV1::ReadbackMismatch);
        let missing: (i64,i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM pipeline.publishing_verification_receipts_v1 WHERE delivery_key=$1),
                    (SELECT count(*) FROM pipeline.publishing_finalizations_v1 WHERE delivery_key=$1)")
            .bind(&receipt.delivery_key).fetch_one(pool).await.unwrap();
        assert_eq!(missing,(0,0));
        let proof = verify_and_finalize_native_publishing_release(
            pool,TENANT,CONTEXT,ORIGIN,root,&Uuid::new_v4().to_string(),&verify,&delivery).await.unwrap();
        let stored: Value = sqlx::query_scalar(
            "SELECT result_payload FROM pipeline.publishing_verification_receipts_v1 WHERE delivery_key=$1")
            .bind(&receipt.delivery_key).fetch_one(pool).await.unwrap();
        assert_eq!(stored,serde_json::to_value(&proof).unwrap());
        let pinned: Value = sqlx::query_scalar(
            "SELECT published_links_v1 FROM pipeline.publishing_finalizations_v1 WHERE delivery_key=$1")
            .bind(&receipt.delivery_key).fetch_one(pool).await.unwrap();
        assert_eq!(pinned["delivery_key"],receipt.delivery_key);
        assert_eq!(pinned["verification_key"],proof.release.verification_key);
        assert_eq!(pinned["candidate_hash"],proof.release.candidate_hash);
        assert_eq!(pinned["pages"].as_array().unwrap().len(),1);
        assert_eq!(pinned["pages"][0]["revision_id"],revision_id);
        assert_eq!(pinned["pages"][0]["inline_style_hashes"].as_array().unwrap().len(),1);
        assert_eq!(pinned["pages"][0]["media_files"],json!([]));
        let graph_revision: Value = sqlx::query_scalar(
            "SELECT pipeline.cms_graph_revision_v1(r) FROM site.cms_page_revisions r WHERE r.revision_id=$1")
            .bind(&revision_id).fetch_one(pool).await.unwrap();
        assert_eq!(graph_revision["truth_snapshot_ref"],truth_ref);
        assert_eq!(graph_revision["support_refs"],json!([]));
        assert_eq!(graph_revision["confirmed_knowledge"],json!([]));
        assert_eq!(graph_revision["section_template_bindings"],json!([]));
        let same: Value = sqlx::query_scalar(
            "SELECT manifest_json->'published_release_links_v1' FROM site.publish_artifacts WHERE artifact_key=$1")
            .bind(format!("publishing-{}",receipt.delivery_key)).fetch_one(pool).await.unwrap();
        assert_eq!(pinned,same);
        assert!(sqlx::query("UPDATE pipeline.publishing_finalizations_v1 SET published_links_v1=NULL WHERE delivery_key=$1")
            .bind(&receipt.delivery_key).execute(pool).await.is_err());
        let current: (String,String) = sqlx::query_as(
            "SELECT current_revision_id,current_status FROM site.cms_pages WHERE page_node_key=$1")
            .bind(PAGE).fetch_one(pool).await.unwrap();
        assert_eq!(current,(revision_id,"published".into()));
        assert!(!root.join(".alegria-pending-publication.json").exists());
        assert_eq!(delivery.deployments.load(Ordering::SeqCst), ordinal as usize);
        if ordinal==1 { previous=Some(proof); } else { latest=Some(proof); }
    }
    let previous = previous.unwrap();
    let latest = latest.unwrap();
    // Keeping immutable history does not authorize another deployment.
    assert_ne!(previous.delivery_key, latest.delivery_key);
    assert_eq!(std::fs::read_link(root.join("public")).unwrap(),root.join(&latest.release.release_key));
    let earlier_html = std::fs::read_to_string(
        root.join(&previous.release.release_key).join("review/index.html"),
    ).unwrap();
    assert!(earlier_html.contains("Native release number 1"));
    assert!(delivery.read_page("/review").await.contains("Native release number 2"));
    let stored: Value = sqlx::query_scalar(
        "SELECT result_payload FROM pipeline.publishing_verification_receipts_v1 WHERE delivery_key=$1")
        .bind(&previous.delivery_key).fetch_one(pool).await.unwrap();
    assert_eq!(stored,serde_json::to_value(&previous).unwrap());
    let state: (String,String) = sqlx::query_as(
        "SELECT current_revision_id,current_status FROM site.cms_pages WHERE page_node_key=$1")
        .bind(PAGE).fetch_one(pool).await.unwrap();
    assert_eq!(state,("native-publishing-revision-2".into(),"published".into()));
    assert_eq!(delivery.deployments.load(Ordering::SeqCst),2);
    let counts: (i64,i64,i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM pipeline.publishing_delivery_receipts_v1),
                (SELECT count(*) FROM pipeline.publishing_finalizations_v1),
                (SELECT count(*) FROM pipeline.publishing_rollback_receipts_v1)")
        .fetch_one(pool).await.unwrap();
    assert_eq!(counts,(2,2,0));
    let outbox: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM system.sync_outbox WHERE aggregate_key=$1
            AND event_type IN ('seo_page_published','seo_page_rolled_back')")
        .bind(PAGE).fetch_one(pool).await.unwrap();
    assert_eq!(outbox,2);
    assert!(!root.join(".alegria-pending-publication.json").exists());
    server.abort();
    // These are retained low-level regression fixtures, not installed Astro
    // operation evidence. Never credit the retired operation IDs to Gate A.
    eprintln!("CI_LEGACY_PUBLICATION_CORE_REGRESSION=PASS");
}
