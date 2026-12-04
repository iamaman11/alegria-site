// Physical one-use siteArchitect authorization -> native Temporal V2 parent
// -> independent Acquisition ValidateOnly and owner Child Histories. There
// are deliberately five SQL roles (business, source, approver, request
// issuer, reserver), plus a SELECT-only reader. The private request is not
// treated as authenticated
// ChatGPT identity or permission to mutate the provider without SQL.

#[tokio::test]
#[serial]
async fn one_step_grant_native_v1_approved_acquisition_start_and_replay_refusal() {
    use acquisition::operation_owner_schema_json::acquisition_owner_schemas;
    use acquisition::operations::{ClassifySourcePage, ClassifySourcePageInput};
    use acquisition::source_relevance::PageUtilityClassifierOutput;
    use acquisition::trusted_source_transform_v1::{
        classify_source_page_payload_from_pinned_html_v1, CapturedHtmlPageV1,
    };
    use operation_protocol::{
        operation_dag_parent_workflow_id_v2, owner_content_hash, OneStepResourceLimitsV1,
        Operation, OperationDagReceiptV1, PinnedOwnerRouteV1, PlanHash,
        SiteArchitectExpectedStartV1, TrustedRouteCatalog,
        OPERATION_DAG_PARENT_QUEUE_V2, SITE_ARCHITECT_START_PREFLIGHT_SCHEMA_REVISION_V1,
    };
    use seo_domain::extraction::{
        entity_spans,
        operations::{EntitySpans, PureExtractionOperation},
    };
    use seo_steps::operation_owner_schema_json::seo_steps_owner_schemas;
    use seo_steps::owner_pure_operations::{
        BuildSeoOpportunities, ExtractProceduralRules, NormalizeSerpQueries,
    };
    use truth_domain::operation_owner_schema_json::truth_pure_operation_owner_schemas;
    use truth_domain::operations::{DetectContradictionsV1, JudgeCompletenessV1};

    #[derive(serde::Serialize)]
    struct ExactStartIntent<'a> {
        schema_revision: u16,
        run: &'a operation_protocol::OperationDagRunV6,
        context_key: &'a str,
        expected: &'a SiteArchitectExpectedStartV1,
        expires_at_unix_seconds: u64,
    }
    #[derive(serde::Serialize)]
    struct SourceIssuerIntent<'a> {
        schema_revision: u16,
        run: &'a operation_protocol::OperationDagRunV6,
        context_key: &'a str,
        source_page_id: i64,
        expires_at_unix_seconds: i64,
    }
    #[derive(serde::Serialize)]
    struct RequestIssuerIntent<'a> {
        schema_revision: u16,
        request_id: Uuid,
        authorization_event_id: Uuid,
        run: &'a operation_protocol::OperationDagRunV6,
        expected: &'a SiteArchitectExpectedStartV1,
        context_key: &'a str,
        expires_at_unix_seconds: i64,
    }
    #[derive(serde::Serialize)]
    struct GrantedStartIntent<'a> {
        schema_revision: u16,
        request_id: Uuid,
        intent: ExactStartIntent<'a>,
    }
    #[derive(serde::Serialize)]
    struct GrantedStatusLocator {
        schema_revision: u16,
        request_id: Uuid,
    }
    let expected_for = |run: &operation_protocol::OperationDagRunV6| SiteArchitectExpectedStartV1 {
        schema_revision: SITE_ARCHITECT_START_PREFLIGHT_SCHEMA_REVISION_V1,
        plan_hash: run.plan.hash.clone(),
        command_hashes: run.owner_commands.iter().map(|(id, wire)| {
            (id.clone(), owner_content_hash(&wire.command_bytes))
        }).collect(),
        source_payload_hashes: run.admitted.iter().map(|(id, artifact)| {
            (id.clone(), owner_content_hash(&artifact.payload))
        }).collect(),
    };

    let build_id = env::var("GITHUB_SHA").expect("physical test pins exact-source native workers");
    assert_eq!(build_id.len(), 40);
    let tenant = "ci-native-acquisition-owner";
    let context = format!("one-step-grant-{}", Uuid::new_v4().simple());
    let record_id = Uuid::new_v4();
    let source_url = "https://ci-native-source.example.test/approved-directory";
    let raw_html = "<html><head><title>Approved directory</title></head><body><main><p>Locations and requirements</p></main></body></html>";
    let raw_hash = owner_content_hash(raw_html.as_bytes());

    let pg = PostgresHarness::start().await.expect("disposable authenticated PG roles");
    mixed_v2_install_native_admissions(&pg.pool).await;
    for (label, migration) in [
        ("immutable raw source", include_str!("../../../../../db/migrations/20261127_0002_operation_dag_external_source_attestation_v1.sql")),
        ("separate user grant", include_str!("../../../../../db/migrations/20261127_0003_operation_dag_one_step_request_grants_v1.sql")),
        ("EX-02 pure grant allowlist", include_str!("../../../../../db/migrations/20261130_0004_ex02_pure_one_step_grant_v1.sql")),
    ] {
        sqlx::raw_sql(migration).execute(&pg.pool).await
            .unwrap_or_else(|error| panic!("{label} migration failed: {error}"));
    }
    sqlx::query(
        "INSERT INTO kb.visa_contexts(context_key,country_code,visa_family,citizenship_code)
         VALUES ($1,'ES','tourist','BY')",
    )
    .bind(&context).execute(&pg.pool).await.unwrap();
    sqlx::query(
        "INSERT INTO pipeline.tenant_context_ownership(context_key,tenant_id) VALUES ($1,$2)",
    )
    .bind(&context).bind(tenant).execute(&pg.pool).await.unwrap();
    let source_page_id: i64 = sqlx::query_scalar(
        "INSERT INTO raw.pages
            (url,final_url,domain,dtype,tenant_id,status_code,content_type,
             raw_html,raw_html_bytes,content_hash)
         VALUES ($1,$1,'ci-native-source.example.test','government',$2,200,'text/html',
                 $3,$4,$5) RETURNING id",
    )
    .bind(source_url).bind(tenant).bind(raw_html)
    .bind(i32::try_from(raw_html.len()).unwrap()).bind(&raw_hash)
    .fetch_one(&pg.pool).await.unwrap();
    let transformed = classify_source_page_payload_from_pinned_html_v1(&CapturedHtmlPageV1 {
        page_id: source_page_id,
        url: source_url.into(), final_url: Some(source_url.into()),
        content_type: Some("text/html".into()), status_code: Some(200),
        raw_html: Some(raw_html.into()),
        raw_html_bytes: Some(i32::try_from(raw_html.len()).unwrap()),
        content_hash: Some(raw_hash),
    }).expect("only pinned captured HTML may derive the typed Acquisition DTO");
    let strict: ClassifySourcePageInput = serde_json::from_slice(&transformed.payload).unwrap();
    assert_eq!(strict.title, "Approved directory");
    let (mut run, routes) = acquisition_native_v2_case(
        ClassifySourcePage::contract(), transformed.payload, &build_id,
    );
    let provenance = format!("source-record-v1:{record_id}");
    run.plan.external_artifacts.get_mut(&"source".into()).unwrap().provenance = provenance.clone();
    run.admitted.get_mut(&"source".into()).unwrap().provenance = provenance;
    run.plan.hash = PlanHash(String::new());
    run.plan = run.plan.clone().seal(routes.catalog()).unwrap();
    routes.validate_run_routes(&run).unwrap();
    let expected = expected_for(&run);
    let parent_id = operation_dag_parent_workflow_id_v2(&run.plan.scope.run_id);
    let run_uuid = Uuid::parse_str(&run.plan.scope.run_id).unwrap();
    let request_id = Uuid::new_v4();
    let authorization_event_id = Uuid::new_v4();
    let limits = OneStepResourceLimitsV1 {
        max_admitted_source_bytes: 65536,
        max_effect_dispatches: 0,
        max_provider_requests: 0,
        currency_code: "USD".into(),
        max_charge_minor_units: 0,
    };
    let maximum_limits = OneStepResourceLimitsV1 {
        max_admitted_source_bytes: 524288,
        max_effect_dispatches: 1,
        max_provider_requests: 1000,
        currency_code: "USD".into(),
        max_charge_minor_units: 10000,
    };

    let operator_catalog = mixed_v6_governance_issuer_catalog(&run, &routes);
    let schemas = acquisition_owner_schemas().unwrap();
    let contract = routes.catalog().contract(&run.pinned_routes[0].operation).unwrap();
    let owner_pin = &schemas[&contract.reference];
    owner_pin.validate(contract).unwrap();
    // EX-02 is a real independent pure semantic owner. Import the exact
    // source-verified route and DTO schema from its *own* native binary, not
    // a caller-authored contract or a duplicate operation registry.
    let semantic_owner_bin = binary("INTEGRATION_SEMANTIC_PURE_OWNER_BIN");
    let semantic_export = Command::new(&semantic_owner_bin)
        .arg("--export-trusted-catalog-v3")
        .env("WORKER_BUILD_ID", &build_id)
        .env_remove("ALEGRIA_SEMANTIC_PURE_WORKER_KIND")
        .output().expect("semantic owner exports its strict installed catalog");
    assert!(semantic_export.status.success(),
        "semantic export: stdout={} stderr={}",
        String::from_utf8_lossy(&semantic_export.stdout),
        String::from_utf8_lossy(&semantic_export.stderr));
    let semantic_export: serde_json::Value =
        serde_json::from_slice(&semantic_export.stdout).unwrap();
    assert_eq!(semantic_export["schema_revision"], 3);
    let semantic_contract = EntitySpans::contract();
    let semantic_entry = semantic_export["entries"].as_array().unwrap().iter()
        .find(|entry| entry["contract"]["reference"]["id"]
            == semantic_contract.reference.id.as_str())
        .expect("EX-02 installed in independent semantic owner").clone();
    let semantic_route: PinnedOwnerRouteV1 =
        serde_json::from_value(semantic_entry["route"].clone()).unwrap();
    assert_eq!(semantic_route.operation, semantic_contract.reference);
    assert_eq!(semantic_route.task_queue, "alegria-semantic-pure-owner-v1");
    let semantic_input = entity_spans::EntitySpanInput {
        section_id: "user-inline-ex02".into(),
        raw_text: "Изготовление кухни на заказ — 15 дней. Замер стоит 80 EUR.".into(),
    };
    assert!(serde_json::from_value::<entity_spans::EntitySpanInput>(serde_json::json!({
        "section_id": "user-inline-ex02", "raw_text": 42,
    })).is_err(), "EX-02 never coerces a number into typed source text");
    let (mut semantic_run, _) = seo_steps_native_v2_case(
        semantic_contract.clone(), serde_json::to_vec(&semantic_input).unwrap(), &build_id,
    );
    let mut semantic_routes = TrustedRouteCatalog::default();
    semantic_routes.register(semantic_contract.clone(), semantic_route).unwrap();
    semantic_run.pinned_routes = semantic_routes
        .trusted_snapshot_for([&semantic_contract.reference]).unwrap();
    // Inline test text is sufficient to exercise EX-02, but it is not an
    // independently attested crawl/source and must not claim such authority.
    let provenance = "ci-inline-user-text-unverified".to_owned();
    let artifact_id = match &semantic_run.plan.nodes[0].inputs[&"input".into()] {
        operation_protocol::ArtifactBinding::External { artifact } => artifact.clone(),
        _ => panic!("independent semantic Start must bind external typed input"),
    };
    semantic_run.plan.external_artifacts.get_mut(&artifact_id)
        .expect("external input binding must resolve in the sealed plan").provenance =
        provenance.clone();
    semantic_run.admitted.get_mut(&artifact_id)
        .expect("external input binding must resolve in admitted artifacts").provenance = provenance;
    // The exact same granted Start bridge must also serve separately compiled
    // pure SEO, Truth and semantic owners. Only trusted source contracts are installed;
    // source-free experiments are not misrepresented as authenticated facts.
    let mut pure_cases = vec![
        seo_steps_native_v2_case(
            ExtractProceduralRules::contract(),
            br#"{"section_id":"section-1","raw_text":"unverified context","mentions":[{"raw_text":"80 EUR","entity_type":"fee","has_numeric":true,"is_central":true,"confidence":0.9}]}"#.to_vec(),
            &build_id,
        ),
        seo_steps_native_v2_case(
            NormalizeSerpQueries::contract(),
            br#"{"run_id":"grant-run","queries":["spain visa fee"]}"#.to_vec(),
            &build_id,
        ),
        seo_steps_native_v2_case(
            BuildSeoOpportunities::contract(),
            br#"{"serp_patterns":[{"serp_pattern_key":"p1","query_batch_key":"q1","scope_signature":"","query":"spain visa fee","pattern_type":"query_intent","dominant_intent":"informational","reliability_score":0.75,"evidence_ref":"q1","status":"active"}]}"#.to_vec(),
            &build_id,
        ),
        truth_native_v2_case(
            JudgeCompletenessV1::contract(),
            br#"{"section_id":"grant-fee","raw_text":"Fee EUR 25","source_numeric_tokens":["25"],"extracted_numeric_tokens":[],"extracted_rule_keys":[]}"#.to_vec(),
            &build_id,
        ),
        truth_native_v2_case(
            DetectContradictionsV1::contract(),
            br#"{"run_id":"grant-truth","facts":[{"subject_key":"fee","predicate_key":"amount","value_normalized":"80 EUR","source_key":"source-a","confidence":0.96},{"subject_key":"fee","predicate_key":"amount","value_normalized":"120 EUR","source_key":"source-b","confidence":0.94}]}"#.to_vec(),
            &build_id,
        ),
        (semantic_run, semantic_routes),
    ];
    for (pure_run, pure_routes) in &mut pure_cases {
        pure_run.plan.scope.tenant_id = tenant.to_owned();
        for external in pure_run.plan.external_artifacts.values_mut() {
            external.scope.tenant_id = tenant.to_owned();
        }
        for admitted in pure_run.admitted.values_mut() {
            admitted.scope.tenant_id = tenant.to_owned();
        }
        pure_run.plan.hash = PlanHash(String::new());
        pure_run.plan = pure_run.plan.clone().seal(pure_routes.catalog()).unwrap();
        pure_routes.validate_run_routes(pure_run).unwrap();
    }
    let seo_pins = seo_steps_owner_schemas().unwrap();
    let truth_pins = truth_pure_operation_owner_schemas().unwrap();
    let mut catalog_entries = vec![serde_json::json!({
        "contract": contract,
        "route": run.pinned_routes[0],
        "parameter_schema": {"type":"object","additionalProperties":false},
        "owner_schema": owner_pin,
    })];
    for (pure_run, pure_routes) in &pure_cases {
        let route = &pure_run.pinned_routes[0];
        let pure_contract = pure_routes.catalog().contract(&route.operation).unwrap();
        if route.operation == semantic_contract.reference {
            assert_eq!(semantic_entry["contract"], serde_json::to_value(pure_contract).unwrap());
            catalog_entries.push(semantic_entry.clone());
            continue;
        }
        let pin = seo_pins.get(&route.operation)
            .or_else(|| truth_pins.get(&route.operation)).unwrap();
        pin.validate(pure_contract).unwrap();
        catalog_entries.push(serde_json::json!({
            "contract": pure_contract,
            "route": route,
            "parameter_schema": {"type":"object","additionalProperties":false},
            "owner_schema": pin,
        }));
    }
    let trusted_catalog = SiteArchitectV2CiRootCatalog::new();
    trusted_catalog.install(&serde_json::json!({
        "schema_revision": 3,
        "entries": catalog_entries,
    }));

    let nonce = Uuid::new_v4().simple().to_string();
    let business_role = format!("grant_business_{nonce}");
    let source_role = format!("grant_source_{nonce}");
    let approver_role = format!("grant_approver_{nonce}");
    let issuer_role = format!("grant_issuer_{nonce}");
    let operator_role = format!("grant_operator_{nonce}");
    let reader_role = format!("grant_reader_{nonce}");
    let history_role = format!("grant_history_{nonce}");
    let status_role = format!("grant_status_{nonce}");
    let governance_role = format!("grant_governance_{nonce}");
    const PASSWORD: &str = "disposable_native_one_step_grant_password";
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE ROLE {business_role} LOGIN NOINHERIT PASSWORD '{PASSWORD}';
         CREATE ROLE {source_role} LOGIN NOINHERIT PASSWORD '{PASSWORD}';
         CREATE ROLE {approver_role} LOGIN NOINHERIT PASSWORD '{PASSWORD}';
         CREATE ROLE {issuer_role} LOGIN NOINHERIT PASSWORD '{PASSWORD}';
         CREATE ROLE {operator_role} LOGIN NOINHERIT PASSWORD '{PASSWORD}';
         CREATE ROLE {reader_role} LOGIN NOINHERIT PASSWORD '{PASSWORD}';
         CREATE ROLE {history_role} LOGIN NOINHERIT NOSUPERUSER NOBYPASSRLS NOCREATEROLE NOCREATEDB NOREPLICATION PASSWORD '{PASSWORD}';
         CREATE ROLE {status_role} LOGIN NOINHERIT NOSUPERUSER NOBYPASSRLS NOCREATEROLE NOCREATEDB NOREPLICATION PASSWORD '{PASSWORD}';
         CREATE ROLE {governance_role} LOGIN NOINHERIT NOSUPERUSER NOBYPASSRLS NOCREATEROLE NOCREATEDB NOREPLICATION PASSWORD '{PASSWORD}';
         GRANT CONNECT ON DATABASE alegria TO {business_role},{source_role},{approver_role},{issuer_role},{operator_role},{reader_role},{history_role},{status_role},{governance_role};
         GRANT USAGE ON SCHEMA pipeline TO {business_role},{source_role},{approver_role},{issuer_role},{operator_role},{reader_role},{history_role},{status_role},{governance_role};
         GRANT USAGE ON SCHEMA raw TO {source_role};
         GRANT INSERT ON pipeline.operation_dag_business_runs_v1 TO {business_role};
         GRANT INSERT,UPDATE(revoked_at) ON pipeline.operation_dag_external_source_attestations_v1 TO {source_role};
         GRANT SELECT ON raw.pages TO {source_role};
         GRANT INSERT ON pipeline.operation_dag_one_step_request_approvals_v1 TO {approver_role};
         GRANT SELECT ON pipeline.operation_dag_one_step_request_approvals_v1,
             pipeline.operation_dag_one_step_principal_policies_v1 TO {issuer_role};
         GRANT INSERT ON pipeline.operation_dag_one_step_request_grants_v1 TO {issuer_role};
         GRANT SELECT ON pipeline.operation_dag_business_runs_v1,
             pipeline.operation_dag_external_source_attestations_v1 TO {reader_role};
         GRANT SELECT ON pipeline.operation_dag_business_runs_v1,
             pipeline.operation_dag_run_governance_v2 TO {history_role};
         GRANT SELECT ON pipeline.operation_dag_business_runs_v1 TO {governance_role};
         GRANT INSERT ON pipeline.operation_dag_run_governance_v2 TO {governance_role};
         GRANT SELECT ON pipeline.operation_dag_one_step_request_grants_v1 TO {operator_role};
         GRANT SELECT ON pipeline.operation_dag_one_step_request_grants_v1 TO {status_role};
         GRANT EXECUTE ON FUNCTION pipeline.one_step_limits_valid_v1(jsonb)
             TO {approver_role},{issuer_role};
         GRANT EXECUTE ON FUNCTION pipeline.one_step_expected_valid_v1(jsonb,text)
             TO {approver_role},{issuer_role};
         GRANT EXECUTE ON FUNCTION pipeline.reserve_operation_dag_one_step_request_v1(uuid,uuid,text,text,text,text,text,uuid)
             TO {operator_role};
         GRANT EXECUTE ON FUNCTION pipeline.mark_operation_dag_one_step_start_unknown_v1(uuid,uuid)
             TO {operator_role};
         GRANT EXECUTE ON FUNCTION pipeline.confirm_operation_dag_one_step_start_v1(uuid,uuid,text,text)
             TO {operator_role};
         REVOKE EXECUTE ON FUNCTION pipeline.reserve_operation_dag_one_step_request_v1(uuid,uuid,text,text,text,text,text,uuid)
             FROM {status_role};
         REVOKE EXECUTE ON FUNCTION pipeline.mark_operation_dag_one_step_start_unknown_v1(uuid,uuid)
             FROM {status_role};
         REVOKE EXECUTE ON FUNCTION pipeline.confirm_operation_dag_one_step_start_v1(uuid,uuid,text,text)
             FROM {status_role};"
    )))
    .execute(&pg.pool).await.expect("DBA provisions separately credentialed grant owners");
    for role in [&business_role, &source_role, &approver_role, &issuer_role, &operator_role, &reader_role, &history_role, &status_role, &governance_role] {
        sqlx::query("INSERT INTO pipeline.tenant_role_ownership(role_name,tenant_id) VALUES ($1::name,$2)")
            .bind(role).bind(tenant).execute(&pg.pool).await.unwrap();
    }
    // The grant issuer intentionally has NO raw namespace capability. Its
    // privilege probe must use pg_catalog OIDs, not require a new USAGE grant.
    let issuer_raw_usage: bool = sqlx::query_scalar(
        "SELECT has_schema_privilege($1::name,'raw','USAGE')",
    )
    .bind(&issuer_role)
    .fetch_one(&pg.pool)
    .await
    .unwrap();
    let source_raw_usage: bool = sqlx::query_scalar(
        "SELECT has_schema_privilege($1::name,'raw','USAGE')",
    )
    .bind(&source_role)
    .fetch_one(&pg.pool)
    .await
    .unwrap();
    assert!(!issuer_raw_usage && source_raw_usage,
        "grant issuer must inspect raw DML ACL by catalog OID without raw schema USAGE");
    let source_raw_acl: (bool, bool, bool, bool, bool) = sqlx::query_as(
        "SELECT has_table_privilege($1::name,'raw.pages','SELECT'),
                has_table_privilege($1::name,'raw.pages','INSERT'),
                has_table_privilege($1::name,'raw.pages','UPDATE'),
                has_table_privilege($1::name,'raw.pages','DELETE'),
                has_table_privilege($1::name,'raw.pages','TRUNCATE')",
    )
    .bind(&source_role)
    .fetch_one(&pg.pool)
    .await
    .unwrap();
    assert_eq!(
        source_raw_acl, (true, false, false, false, false),
        "source issuer must read captured raw HTML without write, delete, or truncate authority"
    );
    let (start_reader_governance, history_reader_governance): (bool, bool) = sqlx::query_as(
        "SELECT has_table_privilege($1::name,
                    'pipeline.operation_dag_run_governance_v2','SELECT'),
                has_table_privilege($2::name,
                    'pipeline.operation_dag_run_governance_v2','SELECT')",
    )
    .bind(&reader_role)
    .bind(&history_role)
    .fetch_one(&pg.pool)
    .await
    .unwrap();
    assert_eq!(
        (start_reader_governance, history_reader_governance),
        (false, true),
        "root-only Start preflight and independent History reader must have separate SQL grants"
    );
    let (status_select, status_insert, status_update, status_reserve,
        status_unknown, status_confirm): (bool, bool, bool, bool, bool, bool) = sqlx::query_as(
        "SELECT has_table_privilege($1::name,
                    'pipeline.operation_dag_one_step_request_grants_v1','SELECT'),
                has_table_privilege($1::name,
                    'pipeline.operation_dag_one_step_request_grants_v1','INSERT'),
                has_table_privilege($1::name,
                    'pipeline.operation_dag_one_step_request_grants_v1','UPDATE'),
                has_function_privilege($1::name,
                    'pipeline.reserve_operation_dag_one_step_request_v1(uuid,uuid,text,text,text,text,text,uuid)',
                    'EXECUTE'),
                has_function_privilege($1::name,
                    'pipeline.mark_operation_dag_one_step_start_unknown_v1(uuid,uuid)',
                    'EXECUTE'),
                has_function_privilege($1::name,
                    'pipeline.confirm_operation_dag_one_step_start_v1(uuid,uuid,text,text)',
                    'EXECUTE')",
    )
    .bind(&status_role)
    .fetch_one(&pg.pool)
    .await
    .unwrap();
    assert!(status_select && !status_insert && !status_update
        && !status_reserve && !status_unknown && !status_confirm,
        "private status login must be SELECT-only and unable to reserve, mutate or confirm Start");
    assert_ne!(status_role, operator_role, "status reader must not reuse the reserver SQL LOGIN");
    // A successful end-to-end test must not hide a privileged all-in-one
    // operator. Every authority has exactly one SQL write responsibility;
    // membership and inherited privileges may not silently combine them.
    for (role, expected_writes) in [
        (&business_role, [true, false, false, false]),
        (&source_role, [false, true, false, false]),
        (&approver_role, [false, false, true, false]),
        (&issuer_role, [false, false, false, true]),
        (&operator_role, [false, false, false, false]),
        (&reader_role, [false, false, false, false]),
        (&history_role, [false, false, false, false]),
        (&status_role, [false, false, false, false]),
        (&governance_role, [false, false, false, false]),
    ] {
        let actual: (bool, bool, bool, bool, bool) = sqlx::query_as(
            "SELECT has_table_privilege($1::name,
                        'pipeline.operation_dag_business_runs_v1','INSERT'),
                    has_table_privilege($1::name,
                        'pipeline.operation_dag_external_source_attestations_v1','INSERT'),
                    has_table_privilege($1::name,
                        'pipeline.operation_dag_one_step_request_approvals_v1','INSERT'),
                    has_table_privilege($1::name,
                        'pipeline.operation_dag_one_step_request_grants_v1','INSERT'),
                    EXISTS (SELECT 1 FROM pg_catalog.pg_auth_members m
                            WHERE m.member = (SELECT oid FROM pg_catalog.pg_roles
                                              WHERE rolname=$1::text))",
        )
        .bind(role)
        .fetch_one(&pg.pool)
        .await
        .unwrap();
        assert_eq!(
            [actual.0, actual.1, actual.2, actual.3],
            expected_writes,
            "SQL role {role} must not gain another authority's write capability"
        );
        assert!(!actual.4, "SQL role {role} must remain membership-free");
    }
    let prefix = "postgres://postgres:postgres_password@";
    assert!(pg.database_url.starts_with(prefix));
    let role_dsn = |role: &str| pg.database_url.replacen(
        prefix, &format!("postgres://{role}:{PASSWORD}@"), 1,
    );
    let business_pool = sqlx::PgPool::connect(&role_dsn(&business_role)).await.unwrap();
    let approver_pool = sqlx::PgPool::connect(&role_dsn(&approver_role)).await.unwrap();
    sqlx::query(
        "INSERT INTO pipeline.operation_dag_business_runs_v1
           (run_id,tenant_id,context_key,plan_hash,parent_workflow_id,expires_at)
         VALUES ($1,$2,$3,$4,$5,clock_timestamp()+interval '15 minutes')",
    )
    .bind(run_uuid).bind(tenant).bind(&context).bind(run.plan.hash.as_str())
    .bind(&parent_id).execute(&business_pool).await.unwrap();
    sqlx::query(
        "INSERT INTO pipeline.operation_dag_one_step_principal_policies_v1
           (role_name,context_key,tenant_id,principal_id,policy_id,max_limits)
         VALUES ($1::name,$2,$3,$4,$5,$6::jsonb)",
    )
    .bind(&approver_role).bind(&context).bind(tenant)
    .bind("ci-authenticated-user").bind("ci-safe-zero-cost-v1")
    .bind(serde_json::to_string(&maximum_limits).unwrap())
    .execute(&pg.pool).await.unwrap();
    sqlx::query(
        "INSERT INTO pipeline.operation_dag_one_step_start_principals_v1
           (role_name,context_key,tenant_id,principal_id,policy_id,max_limits)
         VALUES ($1::name,$2,$3,$4,$5,$6::jsonb)",
    )
    .bind(&operator_role).bind(&context).bind(tenant)
    .bind("ci-authenticated-user").bind("ci-safe-zero-cost-v1")
    .bind(serde_json::to_string(&maximum_limits).unwrap())
    .execute(&pg.pool).await.expect("independent DBA-approved reserver LOGIN principal/ACL budget");
    sqlx::query(
        "INSERT INTO pipeline.operation_dag_one_step_request_approvals_v1
           (authorization_event_id,request_id,run_id,tenant_id,principal_id,policy_id,
            context_key,operation_id,operation_revision,parent_workflow_id,plan_hash,
            expected_start,limits,expires_at)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12::jsonb,$13::jsonb,
                 clock_timestamp()+interval '5 minutes')",
    )
    .bind(authorization_event_id).bind(request_id).bind(run_uuid).bind(tenant)
    .bind("ci-authenticated-user").bind("ci-safe-zero-cost-v1").bind(&context)
    .bind(contract.reference.id.as_str()).bind(i32::try_from(contract.reference.revision).unwrap())
    .bind(&parent_id).bind(run.plan.hash.as_str())
    .bind(serde_json::to_string(&expected).unwrap())
    .bind(serde_json::to_string(&limits).unwrap())
    .execute(&approver_pool).await.expect("separately credentialed approved user intent");

    let temporal = TemporalHarness::start().await.expect("real disposable Temporal server");
    let _parent = ChildGuard(Some(Command::new(binary("INTEGRATION_EFFECT_DAG_WORKER_BIN"))
        .env("ALLOW_OPERATION_DAG_V2_WITH_OWNER_VALIDATION", "true")
        .env("TEMPORAL_ORCHESTRATOR_TASK_QUEUE", OPERATION_DAG_PARENT_QUEUE_V2)
        .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH", &trusted_catalog.0)
        .env("WORKER_BUILD_ID", &build_id)
        .env("TEMPORAL_URL", &temporal.temporal_url)
        .env("TEMPORAL_NAMESPACE", &temporal.namespace)
        .env_remove("DATABASE_URL")
        .spawn().expect("native V2 generic parent")));
    let _owner = ChildGuard(Some(Command::new(binary("INTEGRATION_ACQUISITION_PURE_OWNER_BIN"))
        .env("ALEGRIA_ENABLE_ACQUISITION_PURE_OWNER_V1", "true")
        .env("WORKER_BUILD_ID", &build_id)
        .env("TEMPORAL_URL", &temporal.temporal_url)
        .env("TEMPORAL_NAMESPACE", &temporal.namespace)
        .env_remove("DATABASE_URL")
        .spawn().expect("strict independent Acquisition ValidateOnly and owner")));
    let _seo_owner = ChildGuard(Some(Command::new(binary("INTEGRATION_SEO_STEPS_PURE_OWNER_BIN"))
        .env("ALEGRIA_ENABLE_SEO_STEPS_PURE_OWNER_V1", "true")
        .env("WORKER_BUILD_ID", &build_id)
        .env("TEMPORAL_URL", &temporal.temporal_url)
        .env("TEMPORAL_NAMESPACE", &temporal.namespace)
        .env_remove("DATABASE_URL")
        .spawn().expect("strict independent SEO ValidateOnly and owner")));
    let _truth_owner = ChildGuard(Some(Command::new(binary("INTEGRATION_TRUTH_PURE_OWNER_BIN"))
        .env("ALEGRIA_ENABLE_TRUTH_PURE_OWNER_V1", "true")
        .env("WORKER_BUILD_ID", &build_id)
        .env("TEMPORAL_URL", &temporal.temporal_url)
        .env("TEMPORAL_NAMESPACE", &temporal.namespace)
        .env_remove("DATABASE_URL")
        .spawn().expect("strict independent Truth ValidateOnly and owner")));
    let _semantic_owner = ChildGuard(Some(Command::new(&semantic_owner_bin)
        .env("ALEGRIA_ENABLE_SEMANTIC_PURE_OWNER_V1", "true")
        .env("WORKER_BUILD_ID", &build_id)
        .env("TEMPORAL_URL", &temporal.temporal_url)
        .env("TEMPORAL_NAMESPACE", &temporal.namespace)
        .env_remove("DATABASE_URL")
        .spawn().expect("strict independent EX-02 semantic ValidateOnly and owner")));
    let client = connect_client(&temporal.temporal_url,
        format!("ci-one-step-grant-{request_id}"), &temporal.namespace).await.unwrap();

    let private = MixedV2PrivateLocatorFiles::new();
    let source_dsn = private.request("source-issuer-dsn", &role_dsn(&source_role));
    let request_dsn = private.request("request-issuer-dsn", &role_dsn(&issuer_role));
    let operator_dsn = private.request("one-use-operator-dsn", &role_dsn(&operator_role));
    let reader_dsn = private.request("one-use-read-only-dsn", &role_dsn(&reader_role));
    let history_dsn = private.request("one-use-history-read-only-dsn", &role_dsn(&history_role));
    let status_dsn = private.request("one-use-status-select-only-dsn", &role_dsn(&status_role));
    let governance_dsn = private.request("one-use-governance-issuer-dsn", &role_dsn(&governance_role));
    let limits_path = private.request("one-use-operator-max-limits", &serde_json::to_string(&maximum_limits).unwrap());
    let deadline = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() + 240;
    let run_source_issuer = |intent_path: &std::path::Path| {
        Command::new(binary("INTEGRATION_ACQUISITION_SOURCE_ISSUER_BIN"))
            .arg("--issue-source-v1").arg(intent_path)
            .env("ALEGRIA_ENABLE_ACQUISITION_SOURCE_ISSUER_V1", "true")
            .env("ACQUISITION_SOURCE_ISSUER_DATABASE_URL_FILE", &source_dsn)
            .env_remove("DATABASE_URL")
            .output().expect("independent immutable source issuer binary")
    };
    // An authentic sealed plan and provenance label are NOT raw source proof.
    // Keep the plan hash/route valid and forge a *type-correct* Acquisition
    // DTO instead of corrupting JSON; the issuer must independently rederive
    // the exact bytes from the real captured page before creating evidence.
    let mut forged_typed = strict.clone();
    forged_typed.title.push_str(" (forged title)");
    let forged_payload = serde_json::to_vec(&forged_typed).unwrap();
    assert_ne!(forged_payload, run.admitted[&"source".into()].payload);
    assert!(serde_json::from_slice::<ClassifySourcePageInput>(&forged_payload).is_ok(),
        "negative fixture must remain valid strict Acquisition JSON");
    let mut forged_run = run.clone();
    forged_run.admitted.get_mut(&"source".into()).unwrap().payload = forged_payload;
    assert_eq!(forged_run.plan.hash, run.plan.hash,
        "typed payload forgery must leave the canonical sealed plan untouched");
    forged_run.plan.validate(routes.catalog()).unwrap();
    routes.validate_run_routes(&forged_run).unwrap();
    let forged_intent = private.request(
        "forged-source-payload",
        &serde_json::to_string(&SourceIssuerIntent {
            schema_revision: 1, run: &forged_run, context_key: &context,
            source_page_id, expires_at_unix_seconds: deadline as i64,
        }).unwrap(),
    );
    assert!(!run_source_issuer(&forged_intent).status.success(),
        "type-correct forged title under the same sealed plan and page ID must not produce a source attestation");
    // The same .test content captured for another tenant remains foreign,
    // even if the caller knows that page's ID and has a valid plan hash.
    let foreign_url = format!("https://ci-foreign-{request_id}.example.test/approved-directory");
    let foreign_page_id: i64 = sqlx::query_scalar(
        "INSERT INTO raw.pages
            (url,final_url,domain,dtype,tenant_id,status_code,content_type,
             raw_html,raw_html_bytes,content_hash)
         VALUES ($1,$1,'ci-foreign.example.test','government',
                 'ci-foreign-tenant',200,'text/html',$2,$3,$4) RETURNING id",
    )
    .bind(&foreign_url).bind(raw_html)
    .bind(i32::try_from(raw_html.len()).unwrap())
    .bind(owner_content_hash(raw_html.as_bytes()))
    .fetch_one(&pg.pool).await.unwrap();
    let foreign_transformed = classify_source_page_payload_from_pinned_html_v1(
        &CapturedHtmlPageV1 {
            page_id: foreign_page_id,
            url: foreign_url.clone(), final_url: Some(foreign_url),
            content_type: Some("text/html".into()), status_code: Some(200),
            raw_html: Some(raw_html.into()),
            raw_html_bytes: Some(i32::try_from(raw_html.len()).unwrap()),
            content_hash: Some(owner_content_hash(raw_html.as_bytes())),
        },
    ).unwrap();
    let mut foreign_run = run.clone();
    foreign_run.admitted.get_mut(&"source".into()).unwrap().payload =
        foreign_transformed.payload;
    let foreign_intent = private.request(
        "foreign-tenant-source-page",
        &serde_json::to_string(&SourceIssuerIntent {
            schema_revision: 1, run: &foreign_run, context_key: &context,
            source_page_id: foreign_page_id,
            expires_at_unix_seconds: deadline as i64,
        }).unwrap(),
    );
    assert!(!run_source_issuer(&foreign_intent).status.success(),
        "a separately authenticated tenant may not attest a foreign page");
    let premature_attestation_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pipeline.operation_dag_external_source_attestations_v1
         WHERE record_id=$1",
    ).bind(record_id).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(premature_attestation_count, 0,
        "failed source attempts must not mint a durable attestation");
    let source_intent = private.request("source-from-real-raw-html", &serde_json::to_string(
        &SourceIssuerIntent { schema_revision: 1, run: &run, context_key: &context,
            source_page_id, expires_at_unix_seconds: deadline as i64 },
    ).unwrap());
    let issue_source = run_source_issuer(&source_intent);
    assert!(issue_source.status.success(), "source issuance failed: stdout={} stderr={}",
        String::from_utf8_lossy(&issue_source.stdout), String::from_utf8_lossy(&issue_source.stderr));
    let issued_source: (String, String, i64, String) = sqlx::query_as(
        "SELECT issued_by::text, tenant_id, source_page_id, payload_hash
         FROM pipeline.operation_dag_external_source_attestations_v1
         WHERE record_id=$1 AND run_id=$2",
    ).bind(record_id).bind(run_uuid).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(issued_source.0, source_role,
        "the source proof must be issued by the distinct source SQL LOGIN");
    assert_eq!(issued_source.1, tenant);
    assert_eq!(issued_source.2, source_page_id);
    assert_eq!(issued_source.3,
        owner_content_hash(&run.admitted[&"source".into()].payload),
        "source proof must pin independently derived typed payload bytes");

    let request_intent = private.request("approved-user-request", &serde_json::to_string(
        &RequestIssuerIntent { schema_revision: 1, request_id, authorization_event_id,
            run: &run, expected: &expected, context_key: &context,
            expires_at_unix_seconds: deadline as i64 },
    ).unwrap());
    let issue_request = Command::new(binary("INTEGRATION_ONE_STEP_REQUEST_ISSUER_BIN"))
        .arg("--issue-request-v1").arg(&request_intent)
        .env("ALEGRIA_ENABLE_ONE_STEP_REQUEST_ISSUER_V1", "true")
        .env("ONE_STEP_REQUEST_ISSUER_DATABASE_URL_FILE", &request_dsn)
        .env("ONE_STEP_REQUEST_ISSUER_TRUSTED_CATALOG_FILE", &operator_catalog)
        .env_remove("DATABASE_URL")
        .output().expect("independent request issuer binary");
    assert!(issue_request.status.success(), "request issuance failed: stdout={} stderr={}",
        String::from_utf8_lossy(&issue_request.stdout), String::from_utf8_lossy(&issue_request.stderr));
    let issued: serde_json::Value = serde_json::from_slice(&issue_request.stdout).unwrap();
    assert_eq!(issued["status"], "one_step_request_issued_not_started");
    let (grant_state, actual_issuer, actual_approver, effect_cap, provider_cap, charge_cap):
        (String, String, String, i64, i64, i64) =
        sqlx::query_as(
            "SELECT g.state, g.issued_by::text, a.approved_by::text,
                    (g.limits->>'max_effect_dispatches')::bigint,
                    (g.limits->>'max_provider_requests')::bigint,
                    (g.limits->>'max_charge_minor_units')::bigint
             FROM pipeline.operation_dag_one_step_request_grants_v1 g
             JOIN pipeline.operation_dag_one_step_request_approvals_v1 a
               ON a.authorization_event_id=g.authorization_event_id
             WHERE g.request_id=$1",
        )
        .bind(request_id)
        .fetch_one(&pg.pool)
        .await
        .unwrap();
    assert_eq!(grant_state, "unclaimed", "issuance is not a Temporal Start");
    assert_eq!(actual_issuer, issuer_role);
    assert_eq!(actual_approver, approver_role);
    assert_ne!(actual_issuer, actual_approver,
        "SQL grant issuance and user approval require different LOGINs");
    assert_eq!((effect_cap, provider_cap, charge_cap), (0, 0, 0),
        "persisted authorization must forbid effect dispatch, paid providers, and charge");

    // Status is a third, independently bound SELECT-only SQL LOGIN, distinct
    // from both issuer and Start reserver. The opaque UUID cannot reserve or
    // attest execution, and reserved_by is matched to the separately pinned
    // reserver SQL identity, never to the status reader's identity.
    let status_locator = private.request("approved-grant-status-locator", &serde_json::to_string(
        &GrantedStatusLocator { schema_revision: 1, request_id },
    ).unwrap());
    let read_grant_with = |principal: &str, history_reader: &std::path::Path, history_namespace: &str|
        Command::new(binary("INTEGRATION_PG_EFFECT_WORKER_BIN"))
        .arg("--operator-read-granted-single-v1").arg(&status_locator)
        .env("ALEGRIA_ENABLE_SITE_ARCHITECT_GRANTED_V1_STATUS", "true")
        .env("ALEGRIA_ENABLE_OPERATION_DAG_READ_V2", "true")
        .env("SITE_ARCHITECT_SINGLE_V2_TENANT_ID", tenant)
        .env("OPERATION_DAG_READ_V2_TENANT_ID", tenant)
        .env("SITE_ARCHITECT_GRANTED_V1_STATUS_DATABASE_URL_FILE", &status_dsn)
        .env("SITE_ARCHITECT_GRANTED_V1_RESERVER_LOGIN", &operator_role)
        .env("SITE_ARCHITECT_GRANTED_V1_PRINCIPAL_ID", principal)
        .env("SITE_ARCHITECT_GRANTED_V1_POLICY_ID", "ci-safe-zero-cost-v1")
        .env("SITE_ARCHITECT_GRANTED_V1_CONTEXT_KEY", &context)
        // A separate governance reader cannot prove a Start before the
        // independent V2 governance issuer has actually sealed real History.
        .env("OPERATION_DAG_READ_V2_DATABASE_URL_FILE", history_reader)
        .env("OPERATION_DAG_READ_V2_TEMPORAL_URL", &temporal.temporal_url)
        .env("OPERATION_DAG_READ_V2_TEMPORAL_NAMESPACE", history_namespace)
        .env("OPERATION_DAG_READ_V2_TRUSTED_CATALOG_FILE", &operator_catalog)
        .env_remove("SITE_ARCHITECT_GRANTED_V1_DATABASE_URL_FILE")
        .env_remove("DATABASE_URL")
        .output().expect("native SQL one-shot grant status reader");
    let read_grant_as = |principal: &str| read_grant_with(
        principal, &history_dsn, &temporal.namespace,
    );
    let before_start = read_grant_as("ci-authenticated-user");
    assert!(before_start.status.success(), "status reader rejected a live unclaimed grant: stdout={} stderr={}",
        String::from_utf8_lossy(&before_start.stdout), String::from_utf8_lossy(&before_start.stderr));
    let before_status: serde_json::Value = serde_json::from_slice(&before_start.stdout).unwrap();
    assert_eq!(before_status["status"], "grant_unclaimed");
    assert_eq!(before_status["grant_state"], "unclaimed");
    assert_eq!(before_status["execution"], "not_confirmed");
    assert_eq!(before_status["owner_admission"], "not_issued_by_status");
    assert!(before_status.get("step_outcome").is_none(),
        "unclaimed grant has no independently authorized Temporal step evidence");
    let forged_status = read_grant_as("forged-user");
    assert!(!forged_status.status.success(),
        "a copied opaque status locator cannot enumerate another principal's grant");

    let grant_intent = private.request("approved-one-use-temporal-start", &serde_json::to_string(
        &GrantedStartIntent { schema_revision: 1, request_id, intent: ExactStartIntent {
            schema_revision: 1, run: &run, context_key: &context,
            expected: &expected, expires_at_unix_seconds: deadline,
        } },
    ).unwrap());
    // This is a fixture signer, not a simulated verified ChatGPT OAuth login.
    // It exercises the exact independently keyed Worker->native proof format
    // and the real SQL reservation/Temporal Start without any remote bridge.
    let signer_key = [0xab; 32];
    let signer_key_file = private.request("worker-to-native-hmac-key", &"ab".repeat(32));
    let signed_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    let signed = operation_protocol::seal_one_step_admission_for_private_fixture_v1(
        &request_id.to_string(),
        "https://auth.example.test", "https://mcp.example.test/mcp",
        "ci-oauth-subject", signed_at, &Uuid::new_v4().to_string(), &signer_key,
    );
    let signed_proof = private.request("signed-oauth-subject-proof", &serde_json::to_string(&signed).unwrap());
    let configure_start = |principal: &str, oauth_subject: &str| {
        let mut command = Command::new(binary("INTEGRATION_PG_EFFECT_WORKER_BIN"));
        command
        .env("ALEGRIA_ENABLE_SITE_ARCHITECT_SINGLE_V2_START", "true")
        .env("ALEGRIA_ENABLE_SITE_ARCHITECT_GRANTED_V1_START", "true")
        .env("SITE_ARCHITECT_SIGNED_ADMISSION_V1_KEY_FILE", &signer_key_file)
        .env("SITE_ARCHITECT_SIGNED_ADMISSION_V1_ISSUER", "https://auth.example.test")
        .env("SITE_ARCHITECT_SIGNED_ADMISSION_V1_RESOURCE", "https://mcp.example.test/mcp")
        .env("SITE_ARCHITECT_SIGNED_ADMISSION_V1_SUBJECT", oauth_subject)
        .env("SITE_ARCHITECT_SINGLE_V2_TENANT_ID", tenant)
        .env("SITE_ARCHITECT_SINGLE_V2_DATABASE_URL_FILE", &reader_dsn)
        .env("SITE_ARCHITECT_SINGLE_V2_TEMPORAL_URL", &temporal.temporal_url)
        .env("SITE_ARCHITECT_SINGLE_V2_TEMPORAL_NAMESPACE", &temporal.namespace)
        .env("SITE_ARCHITECT_SINGLE_V2_TRUSTED_CATALOG_FILE", &operator_catalog)
        .env("SITE_ARCHITECT_GRANTED_V1_DATABASE_URL_FILE", &operator_dsn)
        .env("SITE_ARCHITECT_GRANTED_V1_PRINCIPAL_ID", principal)
        .env("SITE_ARCHITECT_GRANTED_V1_POLICY_ID", "ci-safe-zero-cost-v1")
        .env("SITE_ARCHITECT_GRANTED_V1_CONTEXT_KEY", &context)
        .env("SITE_ARCHITECT_GRANTED_V1_MAX_LIMITS_FILE", &limits_path)
        .env_remove("DATABASE_URL");
        command
    };
    // The private ingress selects only this separately provisioned canonical UUID
    // file. Its ancestry is the same CI-only trusted directory as other locators.
    let ingress_dir = private.root.join("signed-ingress-intents");
    fs::create_dir(&ingress_dir).unwrap();
    fs::set_permissions(&ingress_dir, fs::Permissions::from_mode(0o700)).unwrap();
    let ingress_intent = ingress_dir.join(format!("{request_id}.json"));
    fs::copy(&grant_intent, &ingress_intent).unwrap();
    fs::set_permissions(&ingress_intent, fs::Permissions::from_mode(0o600)).unwrap();
    let port_listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let ingress_port = port_listener.local_addr().unwrap().port();
    drop(port_listener);
    let ingress_child = configure_start("ci-authenticated-user", "ci-oauth-subject")
        .arg("--operator-serve-signed-granted-single-v1")
        .env("ALEGRIA_ENABLE_SITE_ARCHITECT_SIGNED_INGRESS_V1", "true")
        // The Status route reuses this listener but needs a separate, SELECT-only
        // SQL credential. It cannot use the Start reserver's SQL LOGIN.
        .env("ALEGRIA_ENABLE_SITE_ARCHITECT_GRANTED_V1_STATUS", "true")
        .env("SITE_ARCHITECT_GRANTED_V1_STATUS_DATABASE_URL_FILE", &status_dsn)
        .env("SITE_ARCHITECT_GRANTED_V1_RESERVER_LOGIN", &operator_role)
        .env("ALEGRIA_ENABLE_OPERATION_DAG_READ_V2", "true")
        .env("OPERATION_DAG_READ_V2_TENANT_ID", tenant)
        .env("OPERATION_DAG_READ_V2_DATABASE_URL_FILE", &history_dsn)
        .env("OPERATION_DAG_READ_V2_TEMPORAL_URL", &temporal.temporal_url)
        .env("OPERATION_DAG_READ_V2_TEMPORAL_NAMESPACE", &temporal.namespace)
        .env("OPERATION_DAG_READ_V2_TRUSTED_CATALOG_FILE", &operator_catalog)
        .env("SITE_ARCHITECT_SIGNED_INGRESS_V1_PORT", ingress_port.to_string())
        .env("SITE_ARCHITECT_SIGNED_INGRESS_V1_INTENT_DIR", &ingress_dir)
        .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null())
        .spawn().expect("start private loopback signed ingress");
    let mut ingress_guard = ChildGuard(Some(ingress_child));
    let address = (std::net::Ipv4Addr::LOCALHOST, ingress_port);
    let mut listening = false;
    for _ in 0..100 {
        if std::net::TcpStream::connect(address).is_ok() {
            listening = true;
            break;
        }
        assert!(ingress_guard.0.as_mut().unwrap().try_wait().unwrap().is_none(),
            "private signed ingress exited before listening");
        sleep(Duration::from_millis(50)).await;
    }
    assert!(listening, "private signed ingress did not listen on loopback");
    let helper = PathBuf::from(env::var("GITHUB_WORKSPACE").unwrap())
        .join("infra/cloudflare/site-architect-mcp/test/loopback-admission.ts");
    let post = |scenario: &str| -> serde_json::Value {
        let output = Command::new("node")
            .arg("--experimental-strip-types").arg(&helper)
            .arg(ingress_port.to_string()).arg(request_id.to_string())
            .arg(&signer_key_file).arg(scenario)
            .output().expect("run Node private ingress fixture (Node >=24)");
        assert!(
            output.status.success(),
            "private ingress fixture failed for {scenario}: status={} stderr={}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).expect("private ingress returns a bounded JSON reply")
    };
    for scenario in ["wrong-subject", "bad-signature", "expired"] {
        let denied = post(scenario);
        assert_eq!(denied["status"], "launch_blocked", "{scenario} must be denied");
        assert_eq!(denied["code"], "signed_remote_admission_not_verified");
        let state: String = sqlx::query_scalar(
            "SELECT state FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE request_id=$1",
        ).bind(request_id).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(state, "unclaimed", "{scenario} must not reserve the grant");
    }
    // Exercise the actual Worker HMAC status scope through the same private
    // loopback HTTP listener and independently scoped native SQL reader. A
    // valid status proof is read-only, including before a grant is consumed.
    let remote_before = post("status");
    assert_eq!(remote_before["status"], "observed", "native status route must be reachable");
    assert_eq!(remote_before["request_id"], request_id.to_string());
    assert_eq!(remote_before["observation"]["status"], "grant_unclaimed");
    assert_eq!(remote_before["observation"]["grant_state"], "unclaimed");
    assert_eq!(remote_before["observation"]["execution"], "not_confirmed");
    assert_eq!(remote_before["observation"]["owner_admission"], "not_issued_by_status");
    assert_eq!(remote_before["observation"]["canonical_run_id"], run.plan.scope.run_id);
    assert_eq!(remote_before["observation"]["parent_workflow_id"], parent_id);

    // Proofs share the HMAC key and exact issuer/subject, yet their signed
    // scopes are mutually exclusive. Neither an intercepted Start signature
    // nor a status signature can cross this native HTTP boundary.
    let status_with_start_scope = post("status-start-scope");
    assert_eq!(status_with_start_scope["status"], "status_unavailable");
    assert_eq!(status_with_start_scope["code"], "status_outcome_unconfirmed");
    let start_with_status_scope = post("start-status-scope");
    assert_eq!(start_with_status_scope["status"], "launch_blocked");
    assert_eq!(start_with_status_scope["code"], "signed_remote_admission_not_verified");
    let state_after_status: String = sqlx::query_scalar(
        "SELECT state FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE request_id=$1",
    ).bind(request_id).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(state_after_status, "unclaimed",
        "status reads and cross-scope proofs cannot reserve or consume the grant");
    let denied_principal = configure_start("forged-user", "ci-oauth-subject")
        .arg("--operator-start-signed-granted-single-v1")
        .arg(&signed_proof)
        .arg(&grant_intent)
        .output()
        .expect("native SQL one-use grant Temporal Start bridge");
    assert!(!denied_principal.status.success(),
        "even knowing exact private intent and grant UUID does not authorize another principal");
    assert!(client.get_workflow_handle::<UntypedWorkflow>(parent_id.clone())
        .describe(WorkflowDescribeOptions::builder().build()).await.is_err(),
        "denied admissions must not create a Temporal workflow");
    let started_report = post("valid");
    assert_eq!(started_report["status"], "request_reserved");
    assert_eq!(started_report["code"], "one_use_reserved_execution_unverified");
    let duplicate = post("valid");
    assert_eq!(duplicate["status"], "start_outcome_unknown",
        "a repeated admission must not claim another reservation");
    assert_eq!(duplicate["code"], "operator_start_outcome_unconfirmed");

    let parent = client.get_workflow_handle::<UntypedWorkflow>(parent_id.clone());
    let result = timeout(Duration::from_secs(90),
        parent.get_result(WorkflowGetResultOptions::default())).await
        .expect("real one-step user-approved parent timed out")
        .expect("real one-step user-approved parent failed");
    let receipt: OperationDagReceiptV1 = result.to_value(&PayloadConverter::serde_json());
    assert_eq!(receipt.order, vec!["one_step".into()]);
    let classified: PageUtilityClassifierOutput = serde_json::from_slice(
        &receipt.artifacts[&"result".into()].payload).unwrap();
    assert!(!classified.allow_structural_extraction);
    let events = parent.fetch_history(WorkflowFetchHistoryOptions::builder().build())
        .into_events().await.unwrap();
    assert_eq!(events.iter().filter(|event| matches!(
        &event.attributes, Some(Attributes::WorkflowExecutionStartedEventAttributes(_))
    )).count(), 1, "one parent execution was started");
    for prefix in ["alegria-owner-validate-v1-", "alegria-owner-operation-v2-"] {
        assert_eq!(events.iter().filter(|event| matches!(
            &event.attributes,
            Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(attributes))
                if attributes.workflow_id.starts_with(prefix)
        )).count(), 1, "exactly one independent native owner child {prefix}");
    }
    assert_eq!(events.iter().filter(|event| matches!(
        &event.attributes,
        Some(Attributes::ChildWorkflowExecutionCompletedEventAttributes(_))
    )).count(), 2,
        "the parent must have two server-observed completed children: validation then operation");
    let final_state: String = sqlx::query_scalar(
        "SELECT state FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE request_id=$1",
    ).bind(request_id).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(final_state, "start_outcome_unknown",
        "without an independent History/governance issuer the Start cannot mark itself confirmed");
    let actual_reserver: String = sqlx::query_scalar(
        "SELECT reserved_by::text FROM pipeline.operation_dag_one_step_request_grants_v1
         WHERE request_id=$1",
    ).bind(request_id).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(actual_reserver, operator_role,
        "a verified native Start reservation must belong to the distinct operator SQL LOGIN");
    let after_start = read_grant_as("ci-authenticated-user");
    assert!(after_start.status.success(), "status reader rejected a consumed grant: stdout={} stderr={}",
        String::from_utf8_lossy(&after_start.stdout), String::from_utf8_lossy(&after_start.stderr));
    let after_status: serde_json::Value = serde_json::from_slice(&after_start.stdout).unwrap();
    assert_eq!(after_status["status"], "start_outcome_unknown");
    assert_eq!(after_status["grant_state"], "start_outcome_unknown");
    assert_eq!(after_status["temporal_start_history_attestation"], "unavailable_or_unverified");
    assert_eq!(after_status["execution"], "not_confirmed",
        "status without independent governance may never promote RPC ACK to execution proof");
    assert_eq!(after_status["owner_admission"], "not_issued_by_status");
    assert!(after_status.get("step_outcome").is_none(),
        "unverified Start must not expose a Child phase or receipt digest");
    let remote_after = post("status");
    assert_eq!(remote_after["status"], "observed",
        "consumed grant remains readable through the signed status route");
    assert_eq!(remote_after["observation"]["status"], "start_outcome_unknown");
    assert_eq!(remote_after["observation"]["grant_state"], final_state);
    assert_eq!(remote_after["observation"]["temporal_start_history_attestation"],
        "unavailable_or_unverified");
    assert_eq!(remote_after["observation"]["execution"], "not_confirmed");
    assert_eq!(remote_after["observation"]["owner_admission"], "not_issued_by_status");
    assert!(remote_after["observation"].get("step_outcome").is_none(),
        "the signed request-status route cannot promote missing governance");
    let after_status_state: String = sqlx::query_scalar(
        "SELECT state FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE request_id=$1",
    ).bind(request_id).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(after_status_state, final_state,
        "status reads cannot mutate a consumed one-shot grant or re-open Start");

    // Confirming an already-submitted Start is a *different operator action*:
    // the private request UUID alone cannot issue SQL confirmation, even
    // though the native parent and both Child Workflows have completed.
    let confirm_grant_as = |principal: &str, enabled: bool, namespace: &str| {
        let mut command = Command::new(binary("INTEGRATION_PG_EFFECT_WORKER_BIN"));
        command
            .arg("--operator-confirm-granted-single-v1").arg(&status_locator)
            .env("ALEGRIA_ENABLE_SITE_ARCHITECT_GRANTED_V1_STATUS", "true")
            .env("SITE_ARCHITECT_SINGLE_V2_TENANT_ID", tenant)
            .env("SITE_ARCHITECT_GRANTED_V1_STATUS_DATABASE_URL_FILE", &status_dsn)
            .env("SITE_ARCHITECT_GRANTED_V1_DATABASE_URL_FILE", &operator_dsn)
            .env("SITE_ARCHITECT_GRANTED_V1_RESERVER_LOGIN", &operator_role)
            .env("SITE_ARCHITECT_GRANTED_V1_PRINCIPAL_ID", principal)
            .env("SITE_ARCHITECT_GRANTED_V1_POLICY_ID", "ci-safe-zero-cost-v1")
            .env("SITE_ARCHITECT_GRANTED_V1_CONTEXT_KEY", &context)
            .env("OPERATION_DAG_READ_V2_DATABASE_URL_FILE", &history_dsn)
            .env("OPERATION_DAG_READ_V2_TEMPORAL_URL", &temporal.temporal_url)
            .env("OPERATION_DAG_READ_V2_TEMPORAL_NAMESPACE", namespace)
            .env("OPERATION_DAG_READ_V2_TRUSTED_CATALOG_FILE", &operator_catalog)
            .env_remove("DATABASE_URL");
        if enabled {
            command.env("ALEGRIA_ENABLE_SITE_ARCHITECT_GRANTED_V1_CONFIRM", "true");
        } else {
            command.env_remove("ALEGRIA_ENABLE_SITE_ARCHITECT_GRANTED_V1_CONFIRM");
        }
        command.output().expect("separately gated native History confirmation")
    };
    let disabled = confirm_grant_as("ci-authenticated-user", false, &temporal.namespace);
    assert!(!disabled.status.success(),
        "read-only status authority cannot implicitly enable grant confirmation");
    let missing_governance = confirm_grant_as("ci-authenticated-user", true, &temporal.namespace);
    assert!(!missing_governance.status.success(),
        "Temporal completion alone cannot confirm a grant without an independent governance seal");
    let unverified_state: String = sqlx::query_scalar(
        "SELECT state FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE request_id=$1",
    ).bind(request_id).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(unverified_state, "start_outcome_unknown",
        "failed confirmation may not consume, reopen or fabricate a one-use grant");

    // A *different SQL LOGIN* independently verifies exact real Temporal
    // parent Start bytes and issues V2 governance. It cannot reserve the
    // grant, confirm it, or issue the tenant business root.
    let parent_run_id = parent.describe(WorkflowDescribeOptions::builder().build()).await
        .expect("actual Temporal parent Describe")
        .run_id().to_owned();
    assert!(!Uuid::parse_str(&parent_run_id).unwrap().is_nil());
    let governance_locator = private.request("one-use-independent-governance", &serde_json::json!({
        "canonical_run_id": run_uuid,
        "context_key": context,
        "parent_workflow_id": parent_id,
        "parent_workflow_run_id": parent_run_id,
        "expires_in_seconds": 600,
    }).to_string());
    let issue_governance = Command::new(binary("INTEGRATION_PG_EFFECT_WORKER_BIN"))
        .arg("--operator-admit-dag-run-v2").arg(&governance_locator)
        .env("ALEGRIA_ENABLE_OPERATION_DAG_GOVERNANCE_OPERATOR_V2", "true")
        .env("OPERATION_DAG_GOVERNANCE_V2_OPERATOR_DATABASE_URL_FILE", &governance_dsn)
        .env("OPERATION_DAG_GOVERNANCE_TENANT_ID", tenant)
        .env("OPERATION_DAG_GOVERNANCE_TEMPORAL_URL", &temporal.temporal_url)
        .env("OPERATION_DAG_GOVERNANCE_TEMPORAL_NAMESPACE", &temporal.namespace)
        .env("OPERATION_DAG_GOVERNANCE_TRUSTED_CATALOG_FILE", &operator_catalog)
        .env_remove("DATABASE_URL")
        .output().expect("independent V2 governance issuer for one-use grant");
    assert!(issue_governance.status.success(),
        "native V2 governance issuance: stdout={} stderr={}",
        String::from_utf8_lossy(&issue_governance.stdout),
        String::from_utf8_lossy(&issue_governance.stderr));
    let governance_issuer: String = sqlx::query_scalar(
        "SELECT issued_by::text FROM pipeline.operation_dag_run_governance_v2
         WHERE canonical_run_id=$1",
    ).bind(run_uuid).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(governance_issuer, governance_role);
    assert_ne!(governance_issuer, operator_role);
    let verified_pending = read_grant_as("ci-authenticated-user");
    assert!(verified_pending.status.success(),
        "independent verified status: stdout={} stderr={}",
        String::from_utf8_lossy(&verified_pending.stdout),
        String::from_utf8_lossy(&verified_pending.stderr));
    let verified_pending: serde_json::Value =
        serde_json::from_slice(&verified_pending.stdout).unwrap();
    assert_eq!(verified_pending["status"],
        "temporal_start_history_verified_grant_pending_confirmation");
    assert_eq!(verified_pending["grant_state"], "start_outcome_unknown");
    assert_eq!(verified_pending["execution"], "not_confirmed");
    assert_eq!(verified_pending["owner_admission"], "not_issued_by_status");
    assert_eq!(verified_pending["parent_workflow_run_id"], parent_run_id);
    let step = &verified_pending["step_outcome"];
    assert_eq!(step["operation"]["id"], contract.reference.id.as_str());
    assert_eq!(step["operation"]["revision"], contract.reference.revision);
    assert_eq!(step["state"], "completed_owner_unverified");
    assert!(step.get("instance").is_none());
    assert!(step.get("failure_kind").is_none());
    assert!(step.get("observed_event_id").is_none());
    let digest = step["receipt_blake3"].as_str().expect("bounded native receipt locator");
    assert_eq!(digest.len(), 64);
    assert!(digest.bytes().all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()));
    assert!(!verified_pending.to_string().contains("provider_verified"));
    let signed_verified = post("status");
    assert_eq!(signed_verified["status"], "observed");
    assert_eq!(signed_verified["request_id"], request_id.to_string());
    assert_eq!(signed_verified["observation"]["canonical_run_id"], run_uuid.to_string());
    assert_eq!(signed_verified["observation"]["grant_state"], "start_outcome_unknown");
    assert_eq!(signed_verified["observation"]["step_outcome"], *step,
        "signed status must expose only the same independent one-step History projection");
    let wrong_namespace_status = read_grant_with(
        "ci-authenticated-user", &history_dsn, "ci-unrelated-temporal-namespace",
    );
    assert!(wrong_namespace_status.status.success());
    let wrong_namespace_status: serde_json::Value =
        serde_json::from_slice(&wrong_namespace_status.stdout).unwrap();
    assert!(wrong_namespace_status.get("step_outcome").is_none(),
        "unavailable exact server History must omit the step outcome");
    assert_eq!(wrong_namespace_status["temporal_start_history_attestation"],
        "unavailable_or_unverified");
    let wrong_history_role_status = read_grant_with(
        "ci-authenticated-user", &status_dsn, &temporal.namespace,
    );
    assert!(wrong_history_role_status.status.success());
    let wrong_history_role_status: serde_json::Value =
        serde_json::from_slice(&wrong_history_role_status.stdout).unwrap();
    assert!(wrong_history_role_status.get("step_outcome").is_none(),
        "one-use status-only SQL LOGIN cannot attest Temporal owner History");
    assert_eq!(wrong_history_role_status["temporal_start_history_attestation"],
        "unavailable_or_unverified");

    let wrong_principal = confirm_grant_as("forged-user", true, &temporal.namespace);
    assert!(!wrong_principal.status.success(),
        "a copied UUID and all History proof cannot bypass the separately pinned SQL principal");
    let wrong_temporal_namespace = confirm_grant_as(
        "ci-authenticated-user", true, "ci-not-the-parent-history-namespace",
    );
    assert!(!wrong_temporal_namespace.status.success(),
        "a real SQL governance seal cannot confirm Start against unrelated Temporal History");
    let still_unknown: String = sqlx::query_scalar(
        "SELECT state FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE request_id=$1",
    ).bind(request_id).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(still_unknown, "start_outcome_unknown");
    let confirmed = confirm_grant_as("ci-authenticated-user", true, &temporal.namespace);
    assert!(confirmed.status.success(),
        "native History confirmation: stdout={} stderr={}",
        String::from_utf8_lossy(&confirmed.stdout),
        String::from_utf8_lossy(&confirmed.stderr));
    let confirmed_report: serde_json::Value = serde_json::from_slice(&confirmed.stdout).unwrap();
    assert_eq!(confirmed_report["status"], "temporal_start_history_verified_grant_confirmed");
    assert_eq!(confirmed_report["parent_workflow_run_id"], parent_run_id);
    assert_eq!(confirmed_report["grant_state"], "start_confirmed");
    assert_eq!(confirmed_report["execution"], "not_confirmed");
    assert_eq!(confirmed_report["owner_admission"], "not_issued_by_confirmation");
    let confirmed_status = read_grant_as("ci-authenticated-user");
    assert!(confirmed_status.status.success(), "confirmed grant must remain independently readable");
    let confirmed_status: serde_json::Value =
        serde_json::from_slice(&confirmed_status.stdout).unwrap();
    assert_eq!(confirmed_status["status"], "temporal_start_history_verified_grant_confirmed");
    assert_eq!(confirmed_status["grant_state"], "start_confirmed");
    assert_eq!(confirmed_status["execution"], "not_confirmed");
    assert_eq!(confirmed_status["owner_admission"], "not_issued_by_status");
    assert_eq!(confirmed_status["step_outcome"], *step,
        "SQL reconciliation must not silently promote owner receipt verification");
    let signed_confirmed = post("status");
    assert_eq!(signed_confirmed["status"], "observed");
    assert_eq!(signed_confirmed["observation"]["grant_state"], "start_confirmed");
    assert_eq!(signed_confirmed["observation"]["step_outcome"], *step);
    assert_eq!(signed_confirmed["observation"]["execution"], "not_confirmed");
    let repeated_confirmation = confirm_grant_as("ci-authenticated-user", true, &temporal.namespace);
    assert!(!repeated_confirmation.status.success(),
        "confirmed one-use grant cannot be confirmed a second time");
    let repeated_start = post("valid");
    assert_eq!(repeated_start["status"], "start_outcome_unknown",
        "SQL History confirmation must never reopen one-use Temporal Start");
    let after_confirmation_history = parent
        .fetch_history(WorkflowFetchHistoryOptions::builder().build())
        .into_events().await.unwrap();
    assert_eq!(after_confirmation_history.iter().filter(|event| matches!(
        &event.attributes, Some(Attributes::WorkflowExecutionStartedEventAttributes(_))
    )).count(), 1, "History confirmation must not produce another Temporal parent Start");
    let final_confirmed_state: String = sqlx::query_scalar(
        "SELECT state FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE request_id=$1",
    ).bind(request_id).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(final_confirmed_state, "start_confirmed");

    // Six separately routable pure operations now cross exactly the same
    // independently authenticated, tenant-bound SQL grant -> one-use reserve
    // -> native Temporal Start path. This is NOT a remote ChatGPT OAuth test,
    // source attestation, or permission for a paid provider effect.
    for (index, (pure_run, pure_routes)) in pure_cases.iter().enumerate() {
        let pure_id = Uuid::parse_str(&pure_run.plan.scope.run_id).unwrap();
        let pure_parent_id = operation_dag_parent_workflow_id_v2(&pure_run.plan.scope.run_id);
        let pure_request_id = Uuid::new_v4();
        let pure_approval_id = Uuid::new_v4();
        let pure_expected = expected_for(pure_run);
        let pure_contract = pure_routes.catalog()
            .contract(&pure_run.pinned_routes[0].operation).unwrap();
        let pure_deadline = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() + 240;
        sqlx::query(
            "INSERT INTO pipeline.operation_dag_business_runs_v1
             (run_id,tenant_id,context_key,plan_hash,parent_workflow_id,expires_at)
             VALUES ($1,$2,$3,$4,$5,clock_timestamp()+interval '15 minutes')",
        ).bind(pure_id).bind(tenant).bind(&context)
         .bind(pure_run.plan.hash.as_str()).bind(&pure_parent_id)
         .execute(&business_pool).await.expect("independent business root for pure Start");
        sqlx::query(
            "INSERT INTO pipeline.operation_dag_one_step_request_approvals_v1
             (authorization_event_id,request_id,run_id,tenant_id,principal_id,policy_id,
              context_key,operation_id,operation_revision,parent_workflow_id,plan_hash,
              expected_start,limits,expires_at)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12::jsonb,$13::jsonb,
                     clock_timestamp()+interval '5 minutes')",
        ).bind(pure_approval_id).bind(pure_request_id).bind(pure_id).bind(tenant)
         .bind("ci-authenticated-user").bind("ci-safe-zero-cost-v1").bind(&context)
         .bind(pure_contract.reference.id.as_str())
         .bind(i32::try_from(pure_contract.reference.revision).unwrap())
         .bind(&pure_parent_id).bind(pure_run.plan.hash.as_str())
         .bind(serde_json::to_string(&pure_expected).unwrap())
         .bind(serde_json::to_string(&limits).unwrap())
         .execute(&approver_pool).await.expect("distinct pure-operation user approval");

        let pure_operator_catalog = mixed_v6_governance_issuer_catalog(pure_run, pure_routes);
        let issue_intent = private.request(&format!("pure-user-approved-{index}"),
            &serde_json::to_string(&RequestIssuerIntent {
                schema_revision: 1,
                request_id: pure_request_id,
                authorization_event_id: pure_approval_id,
                run: pure_run,
                expected: &pure_expected,
                context_key: &context,
                expires_at_unix_seconds: pure_deadline as i64,
            }).unwrap());
        let issued = Command::new(binary("INTEGRATION_ONE_STEP_REQUEST_ISSUER_BIN"))
            .arg("--issue-request-v1").arg(&issue_intent)
            .env("ALEGRIA_ENABLE_ONE_STEP_REQUEST_ISSUER_V1", "true")
            .env("ONE_STEP_REQUEST_ISSUER_DATABASE_URL_FILE", &request_dsn)
            .env("ONE_STEP_REQUEST_ISSUER_TRUSTED_CATALOG_FILE", &pure_operator_catalog)
            .env_remove("DATABASE_URL")
            .output().expect("separate pure request issuer");
        assert!(issued.status.success(), "{index}: request issuer: stdout={} stderr={}",
            String::from_utf8_lossy(&issued.stdout),
            String::from_utf8_lossy(&issued.stderr));
        let issued_report: serde_json::Value = serde_json::from_slice(&issued.stdout).unwrap();
        assert_eq!(issued_report["status"], "one_step_request_issued_not_started");

        let pure_intent = private.request(&format!("pure-start-{index}"),
            &serde_json::to_string(&GrantedStartIntent {
                schema_revision: 1,
                request_id: pure_request_id,
                intent: ExactStartIntent {
                    schema_revision: 1,
                    run: pure_run,
                    context_key: &context,
                    expected: &pure_expected,
                    expires_at_unix_seconds: pure_deadline,
                },
            }).unwrap());
        let pure_signed = operation_protocol::seal_one_step_admission_for_private_fixture_v1(
            &pure_request_id.to_string(),
            "https://auth.example.test", "https://mcp.example.test/mcp",
            "ci-oauth-subject", std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64,
            &Uuid::new_v4().to_string(), &signer_key,
        );
        let pure_proof = private.request(&format!("pure-proof-{index}"),
            &serde_json::to_string(&pure_signed).unwrap());
        let run_pure_start = |principal: &str, subject: &str| {
            Command::new(binary("INTEGRATION_PG_EFFECT_WORKER_BIN"))
                .arg("--operator-start-signed-granted-single-v1")
                .arg(&pure_proof).arg(&pure_intent)
                .env("ALEGRIA_ENABLE_SITE_ARCHITECT_SINGLE_V2_START", "true")
                .env("ALEGRIA_ENABLE_SITE_ARCHITECT_GRANTED_V1_START", "true")
                .env("SITE_ARCHITECT_SIGNED_ADMISSION_V1_KEY_FILE", &signer_key_file)
                .env("SITE_ARCHITECT_SIGNED_ADMISSION_V1_ISSUER", "https://auth.example.test")
                .env("SITE_ARCHITECT_SIGNED_ADMISSION_V1_RESOURCE", "https://mcp.example.test/mcp")
                .env("SITE_ARCHITECT_SIGNED_ADMISSION_V1_SUBJECT", subject)
                .env("SITE_ARCHITECT_SINGLE_V2_TENANT_ID", tenant)
                .env("SITE_ARCHITECT_SINGLE_V2_DATABASE_URL_FILE", &reader_dsn)
                .env("SITE_ARCHITECT_SINGLE_V2_TEMPORAL_URL", &temporal.temporal_url)
                .env("SITE_ARCHITECT_SINGLE_V2_TEMPORAL_NAMESPACE", &temporal.namespace)
                .env("SITE_ARCHITECT_SINGLE_V2_TRUSTED_CATALOG_FILE", &pure_operator_catalog)
                .env("SITE_ARCHITECT_GRANTED_V1_DATABASE_URL_FILE", &operator_dsn)
                .env("SITE_ARCHITECT_GRANTED_V1_PRINCIPAL_ID", principal)
                .env("SITE_ARCHITECT_GRANTED_V1_POLICY_ID", "ci-safe-zero-cost-v1")
                .env("SITE_ARCHITECT_GRANTED_V1_CONTEXT_KEY", &context)
                .env("SITE_ARCHITECT_GRANTED_V1_MAX_LIMITS_FILE", &limits_path)
                .env_remove("DATABASE_URL")
                .output().expect("one-use signed pure Start operator")
        };
        assert!(!run_pure_start("forged-user", "ci-oauth-subject").status.success(),
            "{index}: cross-principal request must not authorize Temporal Start");
        assert!(!run_pure_start("ci-authenticated-user", "forged-subject").status.success(),
            "{index}: copied SQL grant must not authorize another signed OAuth subject");
        assert!(client.get_workflow_handle::<UntypedWorkflow>(pure_parent_id.clone())
            .describe(WorkflowDescribeOptions::builder().build()).await.is_err(),
            "{index}: forged pure Start must have no server workflow");
        let started = run_pure_start("ci-authenticated-user", "ci-oauth-subject");
        assert!(started.status.success(), "{index}: approved pure Start: stdout={} stderr={}",
            String::from_utf8_lossy(&started.stdout),
            String::from_utf8_lossy(&started.stderr));
        let accepted: serde_json::Value = serde_json::from_slice(&started.stdout).unwrap();
        assert_eq!(accepted["status"],
            "temporal_start_acknowledged_grant_pending_independent_history");
        assert!(!run_pure_start("ci-authenticated-user", "ci-oauth-subject").status.success(),
            "{index}: one approved pure operation may Start exactly once");
        let pure_parent = client.get_workflow_handle::<UntypedWorkflow>(pure_parent_id);
        let completed = timeout(Duration::from_secs(90),
            pure_parent.get_result(WorkflowGetResultOptions::default())).await
            .expect("pure granted Start result timed out")
            .expect("pure granted Start owner Child failed");
        let pure_receipt: OperationDagReceiptV1 = completed.to_value(&PayloadConverter::serde_json());
        assert_eq!(pure_receipt.order, vec!["one_step".into()]);
        assert_eq!(pure_receipt.owner_results.len(), 1);
        assert_eq!(pure_receipt.produced_evidence.len(), 1);
        assert!(serde_json::from_slice::<serde_json::Value>(
            &pure_receipt.artifacts[&"result".into()].payload).unwrap().is_object());
        if pure_contract.reference == semantic_contract.reference {
            let typed: entity_spans::EntitySpanOutput = serde_json::from_slice(
                &pure_receipt.artifacts[&"result".into()].payload,
            ).expect("EX-02 must emit its declared output DTO");
            assert_eq!(
                serde_json::to_value(&typed).unwrap(),
                serde_json::to_value(EntitySpans::evaluate(&semantic_input)).unwrap(),
                "independent EX-02 Result must equal the pure typed owner result",
            );
            assert!(typed.mentions.iter().any(|item|
                item.raw_text == "15 дней" && item.entity_type == "timeline"));
            assert!(typed.mentions.iter().any(|item|
                item.raw_text == "80 EUR" && item.entity_type == "fee"));
        }
        let history = pure_parent.fetch_history(WorkflowFetchHistoryOptions::builder().build())
            .into_events().await.expect("real pure grant parent History");
        for prefix in ["alegria-owner-validate-v1-", "alegria-owner-operation-v2-"] {
            assert_eq!(history.iter().filter(|event| matches!(
                &event.attributes,
                Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(a))
                    if a.workflow_id.starts_with(prefix)
            )).count(), 1, "{index}: one native {prefix} child in server History");
        }
        if pure_contract.reference == semantic_contract.reference {
            let semantic_child = history.iter().find_map(|event| match &event.attributes {
                Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(a))
                    if a.workflow_id.starts_with("alegria-owner-operation-v2-") => Some(a),
                _ => None,
            }).expect("EX-02 has a real owner Child in server History");
            assert_eq!(semantic_child.task_queue.as_ref().unwrap().name,
                "alegria-semantic-pure-owner-v1",
                "EX-02 must dispatch to its independent typed owner");
        }
        assert_eq!(history.iter().filter(|event| matches!(
            &event.attributes,
            Some(Attributes::ChildWorkflowExecutionCompletedEventAttributes(_))
        )).count(), 2,
            "{index}: both owner ValidateOnly and operation must complete in actual History");
        let grant_state: String = sqlx::query_scalar(
            "SELECT state FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE request_id=$1",
        ).bind(pure_request_id).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(grant_state, "start_outcome_unknown",
            "{index}: native Start cannot self-confirm SQL grant or owner receipt");
    }
}
