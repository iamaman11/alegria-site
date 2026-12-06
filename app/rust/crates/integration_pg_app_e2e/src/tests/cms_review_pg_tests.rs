#[cfg(feature = "e2e")]
#[tokio::test]
#[serial]
async fn cms_revision_review_requires_exact_pending_revision_and_active_workflow() {
    use infrastructure::adapters::{
        sqlx_seo_adapter, sqlx_seo_cms_adapter, static_site_builder_adapter,
    };
    use seo_ports::{CmsReviewDecisionRequest, HumanReviewDecision};

    let pg = PostgresHarness::start().await.unwrap();
    let pool = &pg.pool;
    let marker = Uuid::new_v4().simple().to_string();
    let page = format!("cms-hitl-page-{marker}");
    let blueprint = format!("cms-hitl-blueprint-{marker}");
    let brief = format!("cms-hitl-brief-{marker}");
    let original_draft = format!("cms-hitl-draft-old-{marker}");
    let replacement_draft = format!("cms-hitl-draft-new-{marker}");
    let original = format!("cms-hitl-revision-old-{marker}");
    let replacement = format!("cms-hitl-revision-new-{marker}");
    let scope = format!("cms-hitl-scope-{marker}");
    let run_id = Uuid::new_v4().to_string();

    sqlx::query("INSERT INTO site.page_blueprints (blueprint_key,page_type_key,dominant_intent) VALUES ($1,'country_hub_page','informational')")
        .bind(&blueprint).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO site.page_nodes (page_node_key,scope_signature,blueprint_key,page_type_key,dominant_intent,canonical_slug,canonical_url_path,lifecycle_state) VALUES ($1,$2,$3,'country_hub_page','informational','spain','/ru/visa/spain/','published')")
        .bind(&page).bind(&scope).bind(&blueprint).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO site.page_briefs (page_brief_key,page_node_key,blueprint_key,title) VALUES ($1,$2,$3,'Test brief')")
        .bind(&brief).bind(&page).bind(&blueprint).execute(pool).await.unwrap();
    for (draft, revision, number, status) in [
        (&original_draft, &original, 1, "published"),
        (&replacement_draft, &replacement, 2, "review_required"),
    ] {
        sqlx::query("INSERT INTO site.page_drafts (page_draft_key,page_node_key,page_brief_key,draft_revision,body_markdown) VALUES ($1,$2,$3,$4,'Source-backed test')")
            .bind(draft).bind(&page).bind(&brief).bind(number).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO site.cms_page_revisions (revision_id,page_node_key,page_draft_key,page_brief_key,title,h1,blueprint_key,revision_status) VALUES ($1,$2,$3,$4,'Spain visa','Spain visa',$5,$6)")
            .bind(revision).bind(&page).bind(draft).bind(&brief).bind(&blueprint).bind(status)
            .execute(pool).await.unwrap();
    }
    sqlx::query("INSERT INTO site.cms_pages (page_node_key,scope_signature,canonical_url_path,locale_code,page_type_key,dominant_intent_key,cms_document_id,current_revision_id,current_status,published_at) VALUES ($1,$2,'/ru/visa/spain/','ru','country_hub_page','informational',$3,$4,'published',now())")
        .bind(&page).bind(&scope).bind(format!("cms-doc-{marker}")).bind(&original)
        .execute(pool).await.unwrap();
    sqlx::query("INSERT INTO pipeline.execution_runs (run_id,workflow_run_id,workflow_type,context_key) VALUES ($1,'temporal-test-run','seo_site_build','ES|tourist||BY')")
        .bind(Uuid::parse_str(&run_id).unwrap()).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO site.cms_publish_events (event_key,event_type,page_node_key,scope_signature,revision_id,event_payload) VALUES ($1,'seo_page_review_requested',$2,$3,$4,$5)")
        .bind(format!("cms-event-{marker}")).bind(&page).bind(&scope).bind(&replacement)
        .bind(serde_json::json!({"run_id": run_id})).execute(pool).await.unwrap();

    let request = |revision_id: &str| CmsReviewDecisionRequest {
        page_node_key: page.clone(),
        revision_id: revision_id.to_string(),
        actor_role: "real_editor_fixture".to_string(),
        decision: HumanReviewDecision::Approved,
        reason: "Review of exact pending revision".to_string(),
        source: "e2e_revision_bound_human_gate".to_string(),
    };
    assert!(sqlx_seo_cms_adapter::apply_human_review_decision(pool, &request("")).await.is_err());
    assert!(sqlx_seo_cms_adapter::apply_human_review_decision(pool, &request(&original)).await.is_err());
    assert!(sqlx_seo_cms_adapter::apply_human_review_decision(pool, &request("wrong-revision")).await.is_err());

    // A reused immutable candidate may never signal an arbitrarily chosen
    // workflow when two still-active runs claim the same review event.
    let second_run = Uuid::new_v4();
    sqlx::query("INSERT INTO pipeline.execution_runs (run_id,workflow_run_id,workflow_type,context_key) VALUES ($1,'second-temporal-run','seo_site_build','ES|tourist||BY')")
        .bind(second_run).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO site.cms_publish_events (event_key,event_type,page_node_key,scope_signature,revision_id,event_payload) VALUES ($1,'seo_page_review_requested',$2,$3,$4,$5)")
        .bind(format!("cms-second-event-{marker}")).bind(&page).bind(&scope).bind(&replacement)
        .bind(serde_json::json!({"run_id": second_run.to_string()}))
        .execute(pool).await.unwrap();
    assert!(sqlx_seo_cms_adapter::apply_human_review_decision(pool, &request(&replacement)).await.is_err());
    sqlx::query("UPDATE pipeline.execution_runs SET status='done' WHERE run_id=$1")
        .bind(second_run).execute(pool).await.unwrap();

    let result = sqlx_seo_cms_adapter::apply_human_review_decision(pool, &request(&replacement))
        .await.unwrap();
    assert_eq!(result.revision_id, replacement);
    assert_eq!(result.workflow_id, run_id);
    let repository =
        pg_runtime_ports::SqlxSeoPgRepository::new(pool);
    let readback = seo_application::review_publish::load_cms_approval_decision(
        &repository,
        &page,
        &replacement,
    )
    .await
    .unwrap();
    assert_eq!(readback.decision_key, result.decision_key);
    assert!(readback.approves_revision(&page, &replacement));
    assert!(!readback.approves_revision(&page, &original));
    assert_eq!(
        seo_steps::cms_review_wire::workflow_disposition(
            &seo_steps::cms_review_wire::to_wire(readback.clone()),
            true,
        ),
        seo_domain::review_decision::EditorialReviewDisposition::Approved,
    );
    let (live_revision, live_status): (String, String) = sqlx::query_as(
        "SELECT current_revision_id,current_status FROM site.cms_pages WHERE page_node_key=$1",
    ).bind(&page).fetch_one(pool).await.unwrap();
    assert_eq!((live_revision, live_status), (original.clone(), "published".to_string()));
    let decided: Vec<String> = sqlx::query_scalar(
        "SELECT revision_id FROM site.cms_approval_decisions WHERE page_node_key=$1",
    ).bind(&page).fetch_all(pool).await.unwrap();
    assert_eq!(decided, vec![replacement.clone()]);

    // A second immutable candidate proves that persisted human blocking is
    // terminal only for newly patched workflow histories. It never replaces
    // the published live pointer or approves either review candidate.
    let blocked_draft = format!("cms-hitl-draft-blocked-{marker}");
    let blocked_revision = format!("cms-hitl-revision-blocked-{marker}");
    sqlx::query("INSERT INTO site.page_drafts (page_draft_key,page_node_key,page_brief_key,draft_revision,body_markdown) VALUES ($1,$2,$3,3,'Rejected content')")
        .bind(&blocked_draft).bind(&page).bind(&brief).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO site.cms_page_revisions (revision_id,page_node_key,page_draft_key,page_brief_key,title,h1,blueprint_key,revision_status) VALUES ($1,$2,$3,$4,'Rejected page','Rejected page',$5,'review_required')")
        .bind(&blocked_revision).bind(&page).bind(&blocked_draft).bind(&brief).bind(&blueprint)
        .execute(pool).await.unwrap();
    sqlx::query("INSERT INTO site.cms_publish_events (event_key,event_type,page_node_key,scope_signature,revision_id,event_payload) VALUES ($1,'seo_page_review_requested',$2,$3,$4,$5)")
        .bind(format!("cms-blocked-event-{marker}")).bind(&page).bind(&scope).bind(&blocked_revision)
        .bind(serde_json::json!({"run_id": run_id})).execute(pool).await.unwrap();
    let mut rejected = request(&blocked_revision);
    rejected.decision = HumanReviewDecision::Blocked;
    sqlx_seo_cms_adapter::apply_human_review_decision(pool, &rejected)
        .await.unwrap();
    let blocked = seo_application::review_publish::load_cms_approval_decision(
        &repository, &page, &blocked_revision,
    ).await.unwrap();
    assert!(!blocked.approves_revision(&page, &blocked_revision));
    let blocked_wire = seo_steps::cms_review_wire::to_wire(blocked);
    assert_eq!(
        seo_steps::cms_review_wire::workflow_disposition(&blocked_wire, true),
        seo_domain::review_decision::EditorialReviewDisposition::ReworkRequired,
    );
    assert_eq!(
        seo_steps::cms_review_wire::workflow_disposition(&blocked_wire, false),
        seo_domain::review_decision::EditorialReviewDisposition::Wait,
    );
    let live_after_block: String = sqlx::query_scalar(
        "SELECT current_revision_id FROM site.cms_pages WHERE page_node_key=$1",
    ).bind(&page).fetch_one(pool).await.unwrap();
    assert_eq!(live_after_block, original);

    sqlx::query("UPDATE pipeline.execution_runs SET status='done' WHERE run_id=$1")
        .bind(Uuid::parse_str(&run_id).unwrap()).execute(pool).await.unwrap();
    let mut after_terminal = request(&replacement);
    after_terminal.actor_role = "other_editor_fixture".to_string();
    assert!(sqlx_seo_cms_adapter::apply_human_review_decision(pool, &after_terminal).await.is_err());
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM site.cms_approval_decisions WHERE page_node_key=$1",
    ).bind(&page).fetch_one(pool).await.unwrap();
    assert_eq!(count, 2);
}

#[cfg(feature = "e2e")]
#[tokio::test]
#[serial]
async fn cms_revision_native_private_transactions_pin_exact_revision_and_latest_decision() {
    use editorial_core::cms_review_contracts::CmsApprovedRevisionV1;
    use editorial_core::operation_owner_schema_json::cms_revision_hash;
    use editorial_core::owner_pure_operations::{EditorialDraftInputV1, NormalizeEditorialDraft};
    use infrastructure::adapters::{sqlx_seo_cms_adapter, static_site_builder_adapter};
    use operation_protocol::OwnerPureOperation;
    use seo_steps::publishing_operations::{ReleaseCheckInputV1, ValidatePublishingPreview};
    let pg = PostgresHarness::start().await.unwrap();
    let pool = &pg.pool;
    sqlx::raw_sql(include_str!("../../../../../db/migrations/20261204_0013_native_cms_review_transactions.sql"))
        .execute(pool).await.unwrap();
    sqlx::raw_sql(include_str!("../../../../../db/migrations/20261204_0015_native_publishing_admission.sql"))
        .execute(pool).await.unwrap();
    sqlx::raw_sql(r###"
        INSERT INTO kb.visa_contexts(context_key,country_code,visa_family,citizenship_code)
            VALUES ('native-cms-context','ZZ','tourist','BY');
        INSERT INTO pipeline.tenant_context_ownership(context_key,tenant_id)
            VALUES ('native-cms-context','native-cms-tenant');
        INSERT INTO site.site_scopes(scope_signature,locale,context_key)
            VALUES ('native-cms-scope','en','native-cms-context');
        INSERT INTO site.page_blueprints(blueprint_key,page_type_key,dominant_intent)
            VALUES ('native-cms-blueprint','country_hub_page','informational');
        INSERT INTO site.page_nodes(page_node_key,scope_signature,blueprint_key,page_type_key,
            dominant_intent,canonical_slug,canonical_url_path,lifecycle_state)
            VALUES ('native-cms-page','native-cms-scope','native-cms-blueprint',
                'country_hub_page','informational','review','/review/','draft_ready');
        INSERT INTO site.page_briefs(page_brief_key,page_node_key,blueprint_key,title,meta_description,status,required_sections)
            VALUES ('native-cms-brief','native-cms-page','native-cms-blueprint','Review','Terms','ready','["overview"]');
        INSERT INTO site.page_drafts(page_draft_key,page_node_key,page_brief_key,draft_revision,
            body_markdown,truth_snapshot_ref,qa_verdict,traceability_manifest)
            VALUES ('native-cms-old','native-cms-page','native-cms-brief',1,'Old','truth-old','publish_ready','{}'),
                   ('native-cms-draft','native-cms-page','native-cms-brief',2,E'# Review\n\n## Coverage\n\nCurrent\n','truth-2','publish_ready','{}');
    "###).execute(pool).await.unwrap();
    // Real normalized wire DTO; still a private SQL transaction test.
    let draft: EditorialDraftInputV1 = serde_json::from_slice(
        br###"{"page_node_key":"native-cms-page","draft_key":"native-cms-draft","title":"Review","meta_description":"Terms","draft":{"body_markdown":"# Review\n\n## Coverage\n\nCurrent\n","locale":"en","truth_snapshot_ref":"truth-2","schema_markup_json":"{\"@type\":\"Article\"}","sections":[{"role":"overview","heading":"Coverage","body_markdown":"Current","support_refs":[],"required":true}],"expected_required_sections":["overview"],"blocks":[{"role":"overview","block_type":"prose","heading":"Coverage","markdown":"Current","support_refs":[],"required":true}],"claims":[],"traceability":[],"verified_support":[],"supported_fragments":[]}}"###,
    ).unwrap();
    let normalized = NormalizeEditorialDraft::evaluate(&draft).unwrap();
    let candidate = serde_json::json!({
        "page_node_key":"native-cms-page","revision_id":"native-cms-revision",
        "draft_key":"native-cms-draft","revision_hash":cms_revision_hash(&normalized).unwrap()
    });
    let revision = serde_json::to_value(&normalized).unwrap();
    // Independently persisted canonical fixture, not a CMS-caller write.
    sqlx::query("UPDATE site.page_drafts SET normalized_editorial_revision=$1,qa_blockers=$2,
        traceability_manifest=$3 WHERE page_draft_key='native-cms-draft'")
        .bind(&revision)
        .bind(serde_json::json!({"blocking_reasons":[],"blockers":[],"required_next_action":"request_human_review"}))
        .bind(serde_json::json!({"content_blocks":[{"section_role":"overview","block_type":"prose","heading":"Coverage","markdown":"Current","support_refs":[],"required":true}],"claim_ledger":[],"traceability_entries":[],"schema_markup_json":"{\"@type\":\"Article\"}","faq_json":"[]","llm_provider_key":"manual"}))
        .execute(pool).await.unwrap();
    let assessment = serde_json::json!({
        "page_node_key":"native-cms-page","revision_id":"native-cms-revision",
        "status":"conditionally_eligible","issues":[]
    });
    let key = "b".repeat(64);
    let document_id = editorial_core::cms_review_contracts::cms_document_id("native-cms-page");
    let request_sql = "SELECT pipeline.record_cms_review_request_v1($1,$2,$3,$4,$5,$6,$7)";
    // Same visible body, different evidence and metadata must be denied
    // before recording even the first request.
    let mut substituted = revision.clone();
    substituted["normalized"]["draft"]["supported_fragments"] =
        serde_json::json!(["invented evidence"]);
    let substituted_typed: editorial_core::owner_pure_operations::EditorialNormalizedRevisionV1 =
        serde_json::from_value(substituted.clone()).unwrap();
    let mut other_candidate = candidate.clone();
    other_candidate["revision_hash"] = serde_json::json!(cms_revision_hash(&substituted_typed).unwrap());
    assert!(sqlx::query_scalar::<_,serde_json::Value>(request_sql)
        .bind("native-cms-tenant").bind("native-cms-context").bind("9".repeat(64))
        .bind(&other_candidate).bind(&substituted).bind(&assessment).bind(&document_id).fetch_one(pool).await.is_err());
    // A late HITL insertion failure must also remove the newly created
    // CMS page and revision. No separate partial materialization commit.
    sqlx::query("CREATE FUNCTION public.ci_fail_cms_request() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'injected late CMS request failure'; END $$")
        .execute(pool).await.unwrap();
    sqlx::query("CREATE TRIGGER ci_fail_cms_request BEFORE INSERT ON site.seo_hitl_tasks FOR EACH ROW EXECUTE FUNCTION public.ci_fail_cms_request()")
        .execute(pool).await.unwrap();
    assert!(sqlx::query_scalar::<_,serde_json::Value>(request_sql)
        .bind("native-cms-tenant").bind("native-cms-context").bind(&key)
        .bind(&candidate).bind(&revision).bind(&assessment).bind(&document_id)
        .fetch_one(pool).await.is_err());
    let rolled_back: (i64,i64,i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM site.cms_pages WHERE page_node_key='native-cms-page'),
                (SELECT count(*) FROM site.cms_page_revisions WHERE revision_id='native-cms-revision'),
                (SELECT count(*) FROM pipeline.cms_review_receipts_v1)")
        .fetch_one(pool).await.unwrap();
    assert_eq!(rolled_back,(0,0,0));
    sqlx::query("DROP TRIGGER ci_fail_cms_request ON site.seo_hitl_tasks")
        .execute(pool).await.unwrap();
    sqlx::query("DROP FUNCTION public.ci_fail_cms_request()")
        .execute(pool).await.unwrap();
    let request: serde_json::Value = sqlx::query_scalar(request_sql)
        .bind("native-cms-tenant").bind("native-cms-context").bind(&key)
        .bind(&candidate).bind(&revision).bind(&assessment).bind(&document_id).fetch_one(pool).await.unwrap();
    let repeated: serde_json::Value = sqlx::query_scalar(request_sql)
        .bind("native-cms-tenant").bind("native-cms-context").bind(&key)
        .bind(&candidate).bind(&revision).bind(&assessment).bind(&document_id).fetch_one(pool).await.unwrap();
    assert_eq!(request,repeated);
    let materialized: (String, String, serde_json::Value) = sqlx::query_as(
        "SELECT page_draft_key,revision_status,schema_markup_payload FROM site.cms_page_revisions WHERE revision_id='native-cms-revision'")
        .fetch_one(pool).await.unwrap();
    assert_eq!(materialized,("native-cms-draft".into(),"review_required".into(),serde_json::json!({"@type":"Article"})));
    let task_tenant: String = sqlx::query_scalar("SELECT tenant_id FROM site.seo_hitl_tasks WHERE task_key=$1")
        .bind(&key).fetch_one(pool).await.unwrap();
    assert_eq!(task_tenant,"native-cms-tenant");
    assert!(sqlx::query_scalar::<_,serde_json::Value>(request_sql)
        .bind("other-tenant").bind("native-cms-context").bind("c".repeat(64))
        .bind(&candidate).bind(&revision).bind(&assessment).bind(&document_id).fetch_one(pool).await.is_err());
    let checked = serde_json::json!({
        "request":request,"decision":{"request_key":key,"candidate":candidate,
            "actor_role":"seo_editor","decision":"approved","reason":"checked","source":"cms"}
    });
    let commit_sql = "SELECT pipeline.record_cms_review_decision_v1($1,$2,$3,$4,$5,$6)";
    let decision_key = "d".repeat(64);
    let receipt: serde_json::Value = sqlx::query_scalar(commit_sql)
        .bind("native-cms-tenant").bind("native-cms-context").bind(&decision_key)
        .bind("editor-principal").bind(&checked).bind("resolved").fetch_one(pool).await.unwrap();
    let replay: serde_json::Value = sqlx::query_scalar(commit_sql)
        .bind("native-cms-tenant").bind("native-cms-context").bind(&decision_key)
        .bind("editor-principal").bind(&checked).bind("resolved").fetch_one(pool).await.unwrap();
    assert_eq!(receipt,replay);
    let select_sql = "SELECT pipeline.select_cms_approved_revision_v1($1,$2,$3,$4)";
    let selected: serde_json::Value = sqlx::query_scalar(select_sql)
        .bind("native-cms-tenant").bind("native-cms-context")
        .bind(&revision).bind(&receipt).fetch_one(pool).await.unwrap();
    assert_eq!(selected["revision"],revision);
    assert_eq!(selected["decision"],receipt);
    let approved: CmsApprovedRevisionV1 = serde_json::from_value(selected).unwrap();
    let mut tx = pool.begin().await.unwrap();
    let rendered = static_site_builder_adapter::render_native_publishing_candidate_in_tx(
        &mut tx, "native-cms-tenant", "native-cms-context",
        "https://staging.alegria.by", &approved,
    ).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(rendered.scope_signature, "native-cms-scope");
    assert_eq!(rendered.revision.revision_id, "native-cms-revision");
    assert!(rendered.files.iter().any(|file| {
        file.relative_path == "review/index.html" && file.content.contains("Current")
    }));
    let root = std::env::temp_dir().join(format!(
        "native-cms-publishing-{}", Uuid::new_v4()
    ));
    std::fs::create_dir(&root).unwrap();
    #[cfg(unix)]
    let artifact = {
        use seo_steps::publishing_operations::{PreparedPublishingEffectV1 as P, PublishingEffectOutputV1 as O};
        let transport = sqlx_seo_cms_adapter::CloudflareStaticDelivery;
        let run = Uuid::new_v4();
        let rendered_result = sqlx_seo_cms_adapter::execute_native_publication_runtime(
            pool, "native-cms-tenant", "native-cms-context", "https://staging.alegria.by",
            &root, run, P::Render(Box::new(approved.clone())), None, &transport,
        ).await.unwrap();
        let O::Candidate(candidate) = rendered_result else { panic!("wrong render output"); };
        assert_eq!(*candidate,rendered);
        let mut forged = rendered.clone();
        forged.files[0].content.push('!');
        forged.files[0].content_hash = operation_protocol::owner_content_hash(forged.files[0].content.as_bytes());
        assert!(sqlx_seo_cms_adapter::execute_native_publication_runtime(
            pool, "native-cms-tenant", "native-cms-context", "https://staging.alegria.by",
            &root, run, P::Materialize(Box::new(forged)), None, &transport,
        ).await.is_err());
        assert!(sqlx_seo_cms_adapter::execute_native_publication_runtime(
            pool, "other-tenant", "native-cms-context", "https://staging.alegria.by",
            &root, run, P::Materialize(Box::new(rendered.clone())), None, &transport,
        ).await.is_err());
        let result = sqlx_seo_cms_adapter::execute_native_publication_runtime(
            pool, "native-cms-tenant", "native-cms-context", "https://staging.alegria.by",
            &root, run, P::Materialize(candidate), None, &transport,
        ).await.unwrap();
        let O::Artifact(artifact) = result else { panic!("wrong materialization output"); };
        eprintln!("CI_PG_PUBLISHING_TYPED_RUNTIME_RENDER_AND_MATERIALIZE=PASS");
        *artifact
    };
    #[cfg(not(unix))]
    let artifact = sqlx_seo_cms_adapter::materialize_publishing_candidate(&root, &rendered).unwrap();
    let preview = ValidatePublishingPreview::evaluate(&artifact).unwrap();
    let input = ReleaseCheckInputV1 { approved: approved.clone(), artifact, preview };
    let mut tx = pool.begin().await.unwrap();
    use seo_steps::publishing_operations::{PreparedPublishingEffectV1 as P, PublishingEffectOutputV1 as O};
    assert!(sqlx_seo_cms_adapter::execute_native_publishing_admission_in_tx(
        &mut tx, "native-cms-tenant", "native-cms-context",
        "https://staging.alegria.by", &root, P::Render(Box::new(approved.clone())),
    ).await.is_err());
    let result = sqlx_seo_cms_adapter::execute_native_publishing_admission_in_tx(
        &mut tx, "native-cms-tenant", "native-cms-context",
        "https://staging.alegria.by", &root, P::Check(Box::new(input.clone())),
    ).await.unwrap();
    let O::Admission(admission) = result else { panic!("wrong admission output"); };
    let admission = *admission;
    tx.commit().await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    let replay = sqlx_seo_cms_adapter::record_native_publishing_admission_in_tx(
        &mut tx, "native-cms-tenant", "native-cms-context",
        "https://staging.alegria.by", &root, &input,
    ).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(admission,replay);
    let reserve_sql = "SELECT * FROM pipeline.reserve_publishing_delivery_v1($1,$2,$3,$4,$5)";
    let publication_run = Uuid::new_v4();
    let exact = serde_json::to_value(&admission).unwrap();
    let reserved: (String,bool) = sqlx::query_as(reserve_sql)
        .bind("native-cms-tenant").bind("native-cms-context")
        .bind("https://staging.alegria.by").bind(&exact).bind(publication_run).fetch_one(pool).await.unwrap();
    assert!(reserved.1);
    let delivery_key = reserved.0.clone();
    let duplicate: (String,bool) = sqlx::query_as(reserve_sql)
        .bind("native-cms-tenant").bind("native-cms-context")
        .bind("https://staging.alegria.by").bind(&exact).bind(publication_run).fetch_one(pool).await.unwrap();
    assert_eq!(duplicate,(reserved.0,false));
    let mut forged_admission = exact.clone();
    forged_admission["candidate_hash"] = serde_json::json!("0".repeat(64));
    assert!(sqlx::query_as::<_,(String,bool)>(reserve_sql)
        .bind("native-cms-tenant").bind("native-cms-context")
        .bind("https://staging.alegria.by").bind(&forged_admission).bind(publication_run).fetch_one(pool).await.is_err());
    assert!(sqlx::query_as::<_,(String,bool)>(reserve_sql)
        .bind("other-tenant").bind("native-cms-context")
        .bind("https://staging.alegria.by").bind(&exact).bind(publication_run).fetch_one(pool).await.is_err());
    assert!(sqlx::query("UPDATE pipeline.publishing_release_admissions_v1 SET origin='https://other.invalid'")
        .execute(pool).await.is_err());
    eprintln!("CI_PG_PUBLISHING_ADMISSION_REPLAY_AND_RESERVATION=PASS");
    // Private SQL fixture only: these synthetic observations exercise receipt
    // transactions, not actual Cloudflare activation or live HTTPS acceptance.
    let complete_sql = "SELECT pipeline.record_publishing_delivery_v1($1,$2,$3,$4,$5)";
    let require_sql = "SELECT pipeline.require_publishing_delivery_v1($1,$2,$3,$4)";
    let verify_sql = "SELECT pipeline.record_publishing_verification_v1($1,$2,$3,$4,$5)";
    let guessed = serde_json::json!({"delivery_key":delivery_key,"admission":exact});
    assert!(sqlx::query_scalar::<_,String>(require_sql)
        .bind("native-cms-tenant").bind("native-cms-context")
        .bind("https://staging.alegria.by").bind(&guessed).fetch_one(pool).await.is_err());
    let delivery: serde_json::Value = sqlx::query_scalar(complete_sql)
        .bind("native-cms-tenant").bind("native-cms-context")
        .bind("https://staging.alegria.by").bind(&delivery_key).bind(&exact)
        .fetch_one(pool).await.unwrap();
    let replay: serde_json::Value = sqlx::query_scalar(complete_sql)
        .bind("native-cms-tenant").bind("native-cms-context")
        .bind("https://staging.alegria.by").bind(&delivery_key).bind(&exact)
        .fetch_one(pool).await.unwrap();
    assert_eq!(delivery,replay);
    let typed_delivery: seo_steps::publishing_operations::DeliveryReceiptV1 =
        serde_json::from_value(delivery.clone()).unwrap();
    assert_eq!(typed_delivery.release_key, format!("release-{delivery_key}-published"));
    let mut files = input.artifact.candidate.files.iter()
        .filter(|file| file.relative_path != "alegria-static-manifest.json")
        .collect::<Vec<_>>();
    files.sort_by(|a,b| a.relative_path.cmp(&b.relative_path));
    let observed = serde_json::Value::Array(files.iter().map(|file| serde_json::json!({
        "relative_path":file.relative_path,"content_hash":file.content_hash,
        "byte_len":file.content.len(),"http_status":200
    })).collect());
    let mut bad = observed.clone();
    bad[0]["content_hash"] = serde_json::json!("0".repeat(64));
    assert!(sqlx::query_scalar::<_,serde_json::Value>(verify_sql)
        .bind("native-cms-tenant").bind("native-cms-context")
        .bind("https://staging.alegria.by").bind(&delivery).bind(&bad)
        .fetch_one(pool).await.is_err());
    assert!(sqlx::query_scalar::<_,serde_json::Value>(verify_sql)
        .bind("other-tenant").bind("native-cms-context")
        .bind("https://staging.alegria.by").bind(&delivery).bind(&observed)
        .fetch_one(pool).await.is_err());
    let proof: serde_json::Value = sqlx::query_scalar(verify_sql)
        .bind("native-cms-tenant").bind("native-cms-context")
        .bind("https://staging.alegria.by").bind(&delivery).bind(&observed)
        .fetch_one(pool).await.unwrap();
    let replay: serde_json::Value = sqlx::query_scalar(verify_sql)
        .bind("native-cms-tenant").bind("native-cms-context")
        .bind("https://staging.alegria.by").bind(&delivery).bind(&observed)
        .fetch_one(pool).await.unwrap();
    assert_eq!(proof,replay);
    let typed: seo_steps::publishing_operations::ReleaseVerificationV1 =
        serde_json::from_value(proof.clone()).unwrap();
    assert_eq!(typed.release.candidate_hash,admission.candidate_hash);
    let predecessor: Option<String> = sqlx::query_scalar(
        "SELECT previous_delivery_key FROM pipeline.publishing_delivery_attempts_v1 WHERE delivery_key=$1")
        .bind(&delivery_key).fetch_one(pool).await.unwrap();
    assert!(predecessor.is_none());
    let rollback_sql = "SELECT * FROM pipeline.require_publishing_rollback_v1($1,$2,$3,$4,$5)";
    assert!(sqlx::query(rollback_sql)
        .bind("native-cms-tenant").bind("native-cms-context")
        .bind("https://staging.alegria.by").bind(&delivery).bind(&proof)
        .fetch_optional(pool).await.is_err());
    let mut forged_previous = proof.clone();
    forged_previous["delivery_key"] = serde_json::json!("9".repeat(64));
    assert!(sqlx::query(rollback_sql)
        .bind("native-cms-tenant").bind("native-cms-context")
        .bind("https://staging.alegria.by").bind(&delivery).bind(&forged_previous)
        .fetch_optional(pool).await.is_err());
    eprintln!("CI_PG_PUBLISHING_FIRST_DELIVERY_HAS_NO_ROLLBACK_AUTHORITY=PASS");
    assert!(sqlx::query("DELETE FROM pipeline.publishing_verification_receipts_v1")
        .execute(pool).await.is_err());
    eprintln!("CI_PG_PUBLISHING_PRIVATE_DELIVERY_AND_VERIFICATION_RECEIPTS=PASS");
    // Deliberately omit the Outbox event: the deferred constraint must
    // abort the entire private finalization. This is not a live publish.
    let mut tx = pool.begin().await.unwrap();
    let manifest = serde_json::json!({
        "native_delivery_key": delivery_key,
        "native_candidate_hash": admission.candidate_hash,
        "native_manifest_hash": "a".repeat(64),
        "publication_run_id": publication_run.to_string(),
        "base_url": "https://staging.alegria.by",
        "page_node_key": "native-cms-page",
        "revision_id": "native-cms-revision"
    });
    let result: (String,bool) = sqlx::query_as(
        "SELECT * FROM pipeline.finalize_publishing_release_v1($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)")
        .bind("native-cms-tenant").bind("native-cms-context")
        .bind("https://staging.alegria.by").bind(&delivery).bind(&proof)
        .bind("fixture-immutable-release").bind(&manifest)
        .bind("fixture-run").bind("fixture-outbox-key").bind("a".repeat(64))
        .fetch_one(&mut *tx).await.unwrap();
    assert!(result.1);
    // Synthetic ledger rows solely to exercise exact predecessor binding,
    // with no upload and no committed CMS publication.
    let later_admission = "8".repeat(64);
    let later_hash = "7".repeat(64);
    let later_delivery = "6".repeat(64);
    let mut later = exact.clone();
    later["admission_key"] = serde_json::json!(later_admission);
    later["candidate_hash"] = serde_json::json!(later_hash);
    later["materialization_key"] = serde_json::json!(format!("candidate-{later_hash}"));
    sqlx::query("INSERT INTO pipeline.publishing_release_admissions_v1(
        admission_key,tenant_id,context_key,scope_signature,page_node_key,revision_id,
        origin,candidate_hash,materialization_key,approved_payload,expected_observations,result_payload)
        SELECT $1,tenant_id,context_key,scope_signature,page_node_key,revision_id,
            origin,$2,'candidate-'||$2,approved_payload,expected_observations,$3
        FROM pipeline.publishing_release_admissions_v1 WHERE admission_key=$4")
        .bind(&later_admission).bind(&later_hash).bind(&later).bind(&admission.admission_key)
        .execute(&mut *tx).await.unwrap();
    sqlx::query("INSERT INTO pipeline.publishing_delivery_attempts_v1(
        delivery_key,admission_key,origin,publication_run_id,previous_delivery_key)
        VALUES($1,$2,'https://staging.alegria.by',$3,$4)")
        .bind(&later_delivery).bind(&later_admission).bind(Uuid::new_v4()).bind(&delivery_key)
        .execute(&mut *tx).await.unwrap();
    let later_receipt: serde_json::Value = sqlx::query_scalar(complete_sql)
        .bind("native-cms-tenant").bind("native-cms-context")
        .bind("https://staging.alegria.by").bind(&later_delivery).bind(&later)
        .fetch_one(&mut *tx).await.unwrap();
    let previous: (String,String,String,Uuid,String) = sqlx::query_as(rollback_sql)
        .bind("native-cms-tenant").bind("native-cms-context")
        .bind("https://staging.alegria.by").bind(&later_receipt).bind(&proof)
        .fetch_one(&mut *tx).await.unwrap();
    assert_eq!(previous.0,"native-cms-page");
    assert_eq!(previous.1,"native-cms-revision");
    assert_eq!(previous.2,admission.materialization_key);
    assert_eq!(previous.3,publication_run);
    assert_eq!(previous.4,"a".repeat(64));
    eprintln!("CI_PG_PUBLISHING_EXACT_ROLLBACK_PREDECESSOR=PASS");
    let rollback_reserve = "SELECT * FROM pipeline.reserve_publishing_rollback_v1($1,$2,$3,$4,$5)";
    let (rollback_key, fresh): (String,bool) = sqlx::query_as(rollback_reserve)
        .bind("native-cms-tenant").bind("native-cms-context").bind("https://staging.alegria.by")
        .bind(&later_receipt).bind(&proof).fetch_one(&mut *tx).await.unwrap();
    assert!(fresh);
    let again: (String,bool) = sqlx::query_as(rollback_reserve)
        .bind("native-cms-tenant").bind("native-cms-context").bind("https://staging.alegria.by")
        .bind(&later_receipt).bind(&proof).fetch_one(&mut *tx).await.unwrap();
    assert_eq!(again,(rollback_key.clone(),false));
    sqlx::query("SAVEPOINT rollback_cms_change").execute(&mut *tx).await.unwrap();
    sqlx::query("UPDATE site.cms_page_revisions SET publish_notes='changed after reservation' WHERE revision_id='native-cms-revision'")
        .execute(&mut *tx).await.unwrap();
    assert!(sqlx::query_as::<_,(String,bool)>(rollback_reserve)
        .bind("native-cms-tenant").bind("native-cms-context").bind("https://staging.alegria.by")
        .bind(&later_receipt).bind(&proof).fetch_one(&mut *tx).await.is_err());
    sqlx::query("ROLLBACK TO SAVEPOINT rollback_cms_change").execute(&mut *tx).await.unwrap();
    eprintln!("CI_PG_PUBLISHING_ROLLBACK_RECHECKS_RESERVED_CMS=PASS");
    let rollback: serde_json::Value = sqlx::query_scalar(
        "SELECT pipeline.record_publishing_rollback_v1($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)")
        .bind("native-cms-tenant").bind("native-cms-context").bind("https://staging.alegria.by")
        .bind(&later_receipt).bind(&proof).bind(&observed).bind("fixture-rollback-run")
        .bind("fixture-rollback-outbox").bind("b".repeat(64)).bind("2026-12-05T00:00:00Z")
        .fetch_one(&mut *tx).await.unwrap();
    let typed_rollback: seo_steps::publishing_operations::RollbackReceiptV1 =
        serde_json::from_value(rollback).unwrap();
    assert_eq!(typed_rollback.rollback_key,rollback_key);
    assert_eq!(typed_rollback.restored,typed.release);
    eprintln!("CI_PG_PUBLISHING_ROLLBACK_RESERVATION_AND_RECEIPT=PASS");
    assert!(tx.commit().await.is_err());
    let status: String = sqlx::query_scalar(
        "SELECT revision_status FROM site.cms_page_revisions WHERE revision_id='native-cms-revision'")
        .fetch_one(pool).await.unwrap();
    assert_eq!(status,"review_required");
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM pipeline.publishing_finalizations_v1")
        .fetch_one(pool).await.unwrap();
    assert_eq!(count,0);
    eprintln!("CI_PG_PUBLISHING_FINALIZATION_WITHOUT_OUTBOX_ROLLS_BACK=PASS");
    let mut tx = pool.begin().await.unwrap();
    assert!(static_site_builder_adapter::render_native_publishing_candidate_in_tx(
        &mut tx, "other-tenant", "native-cms-context",
        "https://staging.alegria.by", &approved,
    ).await.is_err());
    tx.rollback().await.unwrap();
    let mut forged = receipt.clone();
    forged["checked"]["decision"]["reason"] = serde_json::json!("changed");
    assert!(sqlx::query_scalar::<_,serde_json::Value>(select_sql)
        .bind("native-cms-tenant").bind("native-cms-context")
        .bind(&revision).bind(&forged).fetch_one(pool).await.is_err());
    // A real editor may revoke an approval before publication. Old
    // immutable receipts remain replayable, but are never current authority.
    let mut reopened = checked.clone();
    reopened["decision"]["decision"] = serde_json::json!("reopened");
    reopened["decision"]["reason"] = serde_json::json!("editor correction");
    let reopened_key = "e".repeat(64);
    let reopened_receipt: serde_json::Value = sqlx::query_scalar(commit_sql)
        .bind("native-cms-tenant").bind("native-cms-context").bind(&reopened_key)
        .bind("editor-principal").bind(&reopened).bind("reopened").fetch_one(pool).await.unwrap();
    assert_eq!(reopened_receipt["checked"],reopened);
    assert!(sqlx::query_as::<_,(String,bool)>(reserve_sql)
        .bind("native-cms-tenant").bind("native-cms-context")
        .bind("https://staging.alegria.by").bind(&exact).bind(publication_run).fetch_one(pool).await.is_err());
    let mut tx = pool.begin().await.unwrap();
    assert!(sqlx_seo_cms_adapter::check_native_publishing_release_in_tx(
        &mut tx, "native-cms-tenant", "native-cms-context",
        "https://staging.alegria.by", &root, &input,
    ).await.is_err());
    tx.rollback().await.unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    eprintln!("CI_PG_NATIVE_PUBLISHING_CURRENT_APPROVAL_AND_EXACT_BYTES=PASS");
    assert!(sqlx::query_scalar::<_,serde_json::Value>(select_sql)
        .bind("native-cms-tenant").bind("native-cms-context")
        .bind(&revision).bind(&receipt).fetch_one(pool).await.is_err());
    let reapproved_key = "f".repeat(64);
    let reapproved: serde_json::Value = sqlx::query_scalar(commit_sql)
        .bind("native-cms-tenant").bind("native-cms-context").bind(&reapproved_key)
        .bind("editor-principal").bind(&checked).bind("resolved").fetch_one(pool).await.unwrap();
    assert_ne!(receipt,reapproved);
    assert!(sqlx::query_scalar::<_,serde_json::Value>(select_sql)
        .bind("native-cms-tenant").bind("native-cms-context")
        .bind(&revision).bind(&receipt).fetch_one(pool).await.is_err());
    let selected: serde_json::Value = sqlx::query_scalar(select_sql)
        .bind("native-cms-tenant").bind("native-cms-context")
        .bind(&revision).bind(&reapproved).fetch_one(pool).await.unwrap();
    assert_eq!(selected["decision"],reapproved);
    assert!(sqlx::query_scalar::<_,serde_json::Value>(request_sql)
        .bind("native-cms-tenant").bind("native-cms-context").bind("1".repeat(64))
        .bind(&candidate).bind(&revision).bind(&assessment).bind(&document_id).fetch_one(pool).await.is_err());
    let live: (String,String) = sqlx::query_as(
        "SELECT current_revision_id,current_status FROM site.cms_pages WHERE page_node_key='native-cms-page'"
    ).fetch_one(pool).await.unwrap();
    assert_eq!(live,("native-cms-revision".into(),"review_required".into()));
    let stored_document: String = sqlx::query_scalar(
        "SELECT cms_document_id FROM site.cms_pages WHERE page_node_key='native-cms-page'")
        .fetch_one(pool).await.unwrap();
    assert_eq!(stored_document,document_id);
    eprintln!("CI_PG_CMS_FIRST_PAGE_ATOMIC_MATERIALIZATION=PASS");
    sqlx::query("UPDATE site.cms_page_revisions SET required_link_payload='[{\"changed\":true}]' WHERE revision_id='native-cms-revision'")
        .execute(pool).await.unwrap();
    assert!(sqlx::query_scalar::<_,serde_json::Value>(select_sql)
        .bind("native-cms-tenant").bind("native-cms-context")
        .bind(&revision).bind(&reapproved).fetch_one(pool).await.is_err());
    assert!(sqlx::query("UPDATE pipeline.cms_review_receipts_v1 SET principal_id='forged' WHERE execution_key=$1")
        .bind(&decision_key).execute(pool).await.is_err());
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM pipeline.cms_review_receipts_v1")
        .fetch_one(pool).await.unwrap();
    assert_eq!(count,4);
    eprintln!("CI_PG_CMS_PRIVATE_REVIEW_TRANSACTIONS=PASS");
    eprintln!("CI_PG_CMS_REOPEN_INVALIDATES_OLD_APPROVAL=PASS");
}

// Real PG commits, immutable files, independent local HTTP responses and
// existing Outbox. This is deliberately not a Cloudflare live acceptance.
#[cfg(all(feature = "e2e", unix))]
#[tokio::test]
#[serial]
async fn cms_revision_native_publishing_delivery_verify_and_rollback() {
    use editorial_core::cms_review_contracts::CmsApprovedRevisionV1;
    use editorial_core::operation_owner_schema_json::cms_revision_hash;
    use editorial_core::owner_pure_operations::{EditorialDraftInputV1, NormalizeEditorialDraft};
    use infrastructure::adapters::{sqlx_seo_cms_adapter as cms, static_site_builder_adapter};
    use operation_protocol::OwnerPureOperation;
    use publication_http_fixture::Fault;
    use seo_steps::publishing_operations::{
        ReleaseCheckInputV1, ReleaseDeliverInputV1, ReleaseVerifyInputV1,
        ReleaseRollbackInputV1, ReleaseVerificationV1, ValidatePublishingPreview,
    };
    use std::sync::atomic::Ordering;

    let pg = PostgresHarness::start().await.unwrap();
    let pool = &pg.pool;
    sqlx::raw_sql(include_str!("../../../../../db/migrations/20261204_0013_native_cms_review_transactions.sql"))
        .execute(pool).await.unwrap();
    sqlx::raw_sql(include_str!("../../../../../db/migrations/20261204_0015_native_publishing_admission.sql"))
        .execute(pool).await.unwrap();
    sqlx::raw_sql(r###"
        INSERT INTO kb.visa_contexts(context_key,country_code,visa_family,citizenship_code)
            VALUES ('native-cms-context','ZZ','tourist','BY');
        INSERT INTO pipeline.tenant_context_ownership(context_key,tenant_id)
            VALUES ('native-cms-context','native-cms-tenant');
        INSERT INTO site.site_scopes(scope_signature,locale,context_key)
            VALUES ('native-cms-scope','en','native-cms-context');
        INSERT INTO site.page_blueprints(blueprint_key,page_type_key,dominant_intent)
            VALUES ('native-cms-blueprint','country_hub_page','informational');
        INSERT INTO site.page_nodes(page_node_key,scope_signature,blueprint_key,page_type_key,
            dominant_intent,canonical_slug,canonical_url_path,lifecycle_state)
            VALUES ('native-cms-page','native-cms-scope','native-cms-blueprint',
                'country_hub_page','informational','review','/review/','draft_ready');
        INSERT INTO site.page_briefs(page_brief_key,page_node_key,blueprint_key,title,meta_description,status,required_sections)
            VALUES ('native-cms-brief','native-cms-page','native-cms-blueprint','Review','Terms','ready','["overview"]');
    "###).execute(pool).await.unwrap();

    let root = std::env::temp_dir().join(format!("native-publishing-http-{}", Uuid::new_v4()));
    std::fs::create_dir(&root).unwrap();
    let public = root.join("public");
    let origin = "https://staging.alegria.by";
    let _env = integration_harness::env_overrides::EnvOverrideGuard::apply([
        ("SEO_STATIC_OUTPUT_DIR".into(), public.to_str().unwrap().into()),
        ("SEO_STATIC_RELEASE_ROOT".into(), root.to_str().unwrap().into()),
        ("SEO_STATIC_BASE_URL".into(), origin.into()),
    ]);
    let (transport, server) = publication_http_fixture::start(origin).await;
    let tenant = "native-cms-tenant";
    let context = "native-cms-context";
    let page = "native-cms-page";
    let document = editorial_core::cms_review_contracts::cms_document_id(page);
    let mut previous: Option<(ReleaseVerificationV1, String)> = None;
    for ordinal in 1_i32..=2 {
        let draft_key = format!("native-cms-draft-{ordinal}");
        let revision_id = format!("native-cms-revision-{ordinal}");
        let markdown = format!("# Review\n\n## Coverage\n\nCurrent release {ordinal}\n");
        let body = format!("Current release {ordinal}");
        let truth = format!("truth-{ordinal}");
        let mut wire: serde_json::Value = serde_json::from_slice(
            br###"{"page_node_key":"native-cms-page","draft_key":"native-cms-draft","title":"Review","meta_description":"Terms","draft":{"body_markdown":"# Review\n\n## Coverage\n\nCurrent\n","locale":"en","truth_snapshot_ref":"truth-2","schema_markup_json":"{\"@type\":\"Article\"}","sections":[{"role":"overview","heading":"Coverage","body_markdown":"Current","support_refs":[],"required":true}],"expected_required_sections":["overview"],"blocks":[{"role":"overview","block_type":"prose","heading":"Coverage","markdown":"Current","support_refs":[],"required":true}],"claims":[],"traceability":[],"verified_support":[],"supported_fragments":[]}}"###,
        ).unwrap();
        wire["draft_key"] = serde_json::json!(draft_key);
        wire["draft"]["body_markdown"] = serde_json::json!(markdown);
        wire["draft"]["truth_snapshot_ref"] = serde_json::json!(truth);
        wire["draft"]["sections"][0]["body_markdown"] = serde_json::json!(body);
        wire["draft"]["blocks"][0]["markdown"] = serde_json::json!(body);
        let draft: EditorialDraftInputV1 = serde_json::from_value(wire).unwrap();
        let normalized = NormalizeEditorialDraft::evaluate(&draft).unwrap();
        let revision = serde_json::to_value(&normalized).unwrap();
        let candidate = serde_json::json!({
            "page_node_key":page,"revision_id":revision_id,"draft_key":draft_key,
            "revision_hash":cms_revision_hash(&normalized).unwrap()
        });
        let trace = serde_json::json!({
            "content_blocks":[{"section_role":"overview","block_type":"prose","heading":"Coverage",
                "markdown":body,"support_refs":[],"required":true}],
            "claim_ledger":[],"traceability_entries":[],
            "schema_markup_json":"{\"@type\":\"Article\"}","faq_json":"[]","llm_provider_key":"manual"
        });
        sqlx::query("INSERT INTO site.page_drafts(page_draft_key,page_node_key,page_brief_key,draft_revision,
            body_markdown,truth_snapshot_ref,qa_verdict,traceability_manifest,normalized_editorial_revision,qa_blockers)
            VALUES($1,$2,'native-cms-brief',$3,$4,$5,'publish_ready',$6,$7,$8)")
            .bind(&draft_key).bind(page).bind(ordinal).bind(&markdown).bind(&truth)
            .bind(&trace).bind(&revision)
            .bind(serde_json::json!({"blocking_reasons":[],"blockers":[],"required_next_action":"request_human_review"}))
            .execute(pool).await.unwrap();
        let request_key = operation_protocol::owner_content_hash(format!("native-publication-request-{ordinal}").as_bytes());
        let decision_key = operation_protocol::owner_content_hash(format!("native-publication-decision-{ordinal}").as_bytes());
        let assessment = serde_json::json!({"page_node_key":page,"revision_id":revision_id,
            "status":"conditionally_eligible","issues":[]});
        let request: serde_json::Value = sqlx::query_scalar("SELECT pipeline.record_cms_review_request_v1($1,$2,$3,$4,$5,$6,$7)")
            .bind(tenant).bind(context).bind(&request_key).bind(&candidate).bind(&revision)
            .bind(&assessment).bind(&document).fetch_one(pool).await.unwrap();
        let checked = serde_json::json!({"request":request,"decision":{
            "request_key":request_key,"candidate":candidate,"actor_role":"seo_editor",
            "decision":"approved","reason":"checked","source":"cms"
        }});
        let decision: serde_json::Value = sqlx::query_scalar("SELECT pipeline.record_cms_review_decision_v1($1,$2,$3,$4,$5,$6)")
            .bind(tenant).bind(context).bind(&decision_key).bind("fixture-editor").bind(&checked).bind("resolved")
            .fetch_one(pool).await.unwrap();
        let approved: sqlx::types::Json<CmsApprovedRevisionV1> = sqlx::query_scalar("SELECT pipeline.select_cms_approved_revision_v1($1,$2,$3,$4)")
            .bind(tenant).bind(context).bind(&revision).bind(&decision).fetch_one(pool).await.unwrap();
        let mut tx = pool.begin().await.unwrap();
        let rendered = static_site_builder_adapter::render_native_publishing_candidate_in_tx(
            &mut tx,tenant,context,origin,&approved.0,
        ).await.unwrap();
        tx.commit().await.unwrap();
        let canonical_route = rendered.pages.iter()
            .find(|entry| entry.relative_path == "review/index.html")
            .expect("canonical rendered review page")
            .canonical_url_path.clone();
        let artifact = cms::materialize_publishing_candidate(&root,&rendered).unwrap();
        let preview = ValidatePublishingPreview::evaluate(&artifact).unwrap();
        let check = ReleaseCheckInputV1 {approved:approved.0,artifact:artifact.clone(),preview};
        let mut tx = pool.begin().await.unwrap();
        let admission = cms::record_native_publishing_admission_in_tx(
            &mut tx,tenant,context,origin,&root,&check,
        ).await.unwrap();
        tx.commit().await.unwrap();

        let input = ReleaseDeliverInputV1 {admission,artifact};
        let run = Uuid::new_v4();
        if ordinal == 1 {
            // An unresolved legacy renderer journal must not be bypassed
            // by the first native delivery. No reservation or upload.
            let renderer_journal = root.join(".alegria-pending-render-refresh.json");
            std::fs::write(&renderer_journal, b"unresolved legacy refresh").unwrap();
            assert!(cms::deliver_native_publishing_release(
                pool,tenant,context,origin,&root,run,&input,&transport,
            ).await.is_err());
            let attempts:i64=sqlx::query_scalar("SELECT count(*) FROM pipeline.publishing_delivery_attempts_v1")
                .fetch_one(pool).await.unwrap();
            assert_eq!(attempts,0);
            assert_eq!(transport.deployments.load(Ordering::SeqCst),0);
            std::fs::remove_file(renderer_journal).unwrap();
        }
        let delivery = cms::deliver_native_publishing_release(
            pool,tenant,context,origin,&root,run,&input,&transport,
        ).await.unwrap();
        assert_eq!(transport.deployments.load(Ordering::SeqCst),ordinal as usize);
        assert_eq!(std::fs::read_link(&public).unwrap(),root.join(&delivery.release_key));
        let status: String = sqlx::query_scalar("SELECT revision_status FROM site.cms_page_revisions WHERE revision_id=$1")
            .bind(&revision_id).fetch_one(pool).await.unwrap();
        assert_eq!(status,"review_required","upload alone must not publish the CMS revision");
        let duplicate = cms::deliver_native_publishing_release(
            pool,tenant,context,origin,&root,Uuid::new_v4(),&input,&transport,
        ).await.unwrap();
        assert_eq!(duplicate,delivery);
        assert_eq!(transport.deployments.load(Ordering::SeqCst),ordinal as usize);

        let verify = ReleaseVerifyInputV1 {delivery:delivery.clone(),artifact:input.artifact};
        let verify_run = Uuid::new_v4().to_string();
        transport.set_fault(Fault::Readback);
        assert!(cms::verify_and_finalize_native_publishing_release(
            pool,tenant,context,origin,&root,&verify_run,&verify,&transport,
        ).await.is_err());
        let count:i64 = sqlx::query_scalar("SELECT count(*) FROM pipeline.publishing_finalizations_v1 WHERE delivery_key=$1")
            .bind(&delivery.delivery_key).fetch_one(pool).await.unwrap();
        assert_eq!(count,0);
        let proof = cms::verify_and_finalize_native_publishing_release(
            pool,tenant,context,origin,&root,&verify_run,&verify,&transport,
        ).await.unwrap();
        assert_eq!(proof.delivery_key,delivery.delivery_key);
        assert_eq!(transport.deployments.load(Ordering::SeqCst),ordinal as usize);
        assert!(!root.join(".alegria-pending-publication.json").exists());
        let live:(String,String)=sqlx::query_as("SELECT current_revision_id,current_status FROM site.cms_pages WHERE page_node_key=$1")
            .bind(page).fetch_one(pool).await.unwrap();
        assert_eq!(live,(revision_id.clone(),"published".into()));
        let count:i64=sqlx::query_scalar("SELECT count(*) FROM system.sync_outbox WHERE aggregate_key=$1 AND event_type='seo_page_published'")
            .bind(page).fetch_one(pool).await.unwrap();
        assert_eq!(count,i64::from(ordinal));
        // A second publication mechanism must never replace a native
        // immutable release, even after its pending journal was removed.
        assert!(!cms::refresh_published_renderer_if_stale_with_delivery(pool,&transport).await.unwrap());
        use contracts::generated::alegria::temporal::v1::{
            FinalizePublishInputPayload, RenderPreviewValidateOutputPayload,
        };
        let legacy = FinalizePublishInputPayload {
            run_id:Uuid::new_v4().to_string(),page_node_key:page.into(),
            revision_id:revision_id.clone(),
            render_validation:Some(RenderPreviewValidateOutputPayload {
                verdict:"render_ready".into(),..Default::default()
            }),
            ..Default::default()
        };
        let planned=seo_application::review_publish::plan_finalize_publish(&legacy);
        let denied=cms::persist_finalize_publish_output_with_delivery(
            pool,&legacy,&planned,&transport,
        ).await.unwrap_err();
        assert!(denied.to_string().contains("native Publishing owns this public origin"));
        assert_eq!(std::fs::read_link(&public).unwrap(),root.join(&delivery.release_key));
        assert_eq!(transport.deployments.load(Ordering::SeqCst),ordinal as usize);
        let repeated = cms::verify_and_finalize_native_publishing_release(
            pool,tenant,context,origin,&root,&verify_run,&verify,&transport,
        ).await.unwrap();
        assert_eq!(repeated,proof);
        assert_eq!(transport.deployments.load(Ordering::SeqCst),ordinal as usize);

        if let Some((first, first_route)) = previous.take() {
            assert_eq!(canonical_route,first_route);
            let rollback = ReleaseRollbackInputV1 {delivery,previous:first.clone()};
            let mut forged = rollback.clone();
            forged.previous.release.verification_key = "forged-verification".into();
            let rollback_run = Uuid::new_v4().to_string();
            assert!(cms::rollback_native_publishing_release(
                pool,tenant,context,origin,&root,&rollback_run,&forged,&transport,
            ).await.is_err());
            assert_eq!(transport.deployments.load(Ordering::SeqCst),2);
            let restored = cms::rollback_native_publishing_release(
                pool,tenant,context,origin,&root,&rollback_run,&rollback,&transport,
            ).await.unwrap();
            assert_eq!(restored.restored,first.release);
            assert_eq!(std::fs::read_link(&public).unwrap(),root.join(&first.release.release_key));
            assert_eq!(transport.deployments.load(Ordering::SeqCst),3);
            let replay = cms::rollback_native_publishing_release(
                pool,tenant,context,origin,&root,&rollback_run,&rollback,&transport,
            ).await.unwrap();
            assert_eq!(replay,restored);
            assert_eq!(transport.deployments.load(Ordering::SeqCst),3);
            assert!(!root.join(".alegria-pending-publication.json").exists());
            let live:(String,String)=sqlx::query_as("SELECT current_revision_id,current_status FROM site.cms_pages WHERE page_node_key=$1")
                .bind(page).fetch_one(pool).await.unwrap();
            assert_eq!(live,(first.release.revision.revision_id.clone(),"published".into()));
            let counts:(i64,i64)=sqlx::query_as("SELECT
                (SELECT count(*) FROM system.sync_outbox WHERE aggregate_key=$1 AND event_type='seo_page_published'),
                (SELECT count(*) FROM system.sync_outbox WHERE aggregate_key=$1 AND event_type='seo_page_rolled_back')")
                .bind(page).fetch_one(pool).await.unwrap();
            assert_eq!(counts,(2,1));
            let html = transport.read_page(&first_route).await;
            assert!(html.contains("Current release 1"));
            assert!(!html.contains("Current release 2"));
        } else {
            previous = Some((proof, canonical_route));
        }
    }
    server.abort();
    std::fs::remove_dir_all(&root).unwrap();
    eprintln!("CI_PG_NATIVE_PUBLISHING_EXCLUSIVE_ORIGIN_OWNER=PASS");
    eprintln!("CI_PG_NATIVE_PUBLISHING_LOCAL_HTTP_DELIVER_VERIFY_ROLLBACK=PASS");
}
