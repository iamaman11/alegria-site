// Native manual task ownership uses one real PostgreSQL inbox, not a second
// queue. The final phase exercises the actual native ED-02 owner on the
// same disposable PostgreSQL, separate SQL identities and Temporal History.
#[tokio::test]
#[serial]
async fn pg_v3_manual_editorial_task_native_login_and_immutable_identity() {
    use sqlx::Row;

    let pg = PostgresHarness::start().await.unwrap();
    for migration in [
        include_str!("../../../../../db/migrations/20261125_0017_qdrant_mixed_owner_v2.sql"),
        include_str!("../../../../../db/migrations/20261125_0018_pg_generic_owner_v1.sql"),
        include_str!("../../../../../db/migrations/20261125_0019_qdrant_generic_owner_v3.sql"),
        include_str!("../../../../../db/migrations/20261125_0020_operation_dag_run_governance_v1.sql"),
        include_str!("../../../../../db/migrations/20261125_0021_pg_vector_projection_v1.sql"),
        include_str!("../../../../../db/migrations/20261125_0022_pg_owner_v2_admission.sql"),
        include_str!("../../../../../db/migrations/20261127_0002_operation_dag_external_source_attestation_v1.sql"),
        include_str!("../../../../../db/migrations/20261127_0003_operation_dag_one_step_request_grants_v1.sql"),
        include_str!("../../../../../db/migrations/20261130_0004_ex02_pure_one_step_grant_v1.sql"),
        include_str!("../../../../../db/migrations/20261203_0001_truth_source_policy_confirmation.sql"),
        include_str!("../../../../../db/migrations/20261203_0002_truth_run_context_observation.sql"),
        include_str!("../../../../../db/migrations/20261203_0003_manual_editorial_native_task_ownership.sql"),
        include_str!("../../../../../db/migrations/20261203_0004_manual_editorial_native_completion.sql"),
        include_str!("../../../../../db/migrations/20261203_0005_manual_editorial_native_read.sql"),
    ] {
        sqlx::raw_sql(migration).execute(&pg.pool).await.unwrap();
    }
    let nonce = Uuid::new_v4().simple().to_string();
    let context = format!("kitchen-editorial:{nonce}");
    let tenant = format!("tenant-{nonce}");
    let root = format!("ed_root_{nonce}");
    let issuer = format!("ed_issuer_{nonce}");
    let foreign = format!("ed_foreign_{nonce}");
    let legacy = format!("ed_legacy_{nonce}");
    let password = "disposable_editorial_task_test";
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE ROLE {root} LOGIN NOINHERIT PASSWORD '{password}';
         CREATE ROLE {issuer} LOGIN NOINHERIT PASSWORD '{password}';
         CREATE ROLE {foreign} LOGIN NOINHERIT PASSWORD '{password}';
         CREATE ROLE {legacy} LOGIN NOINHERIT PASSWORD '{password}';
         GRANT USAGE ON SCHEMA pipeline TO {root},{issuer},{foreign},{legacy};
         GRANT INSERT,SELECT,UPDATE(revoked_at)
             ON pipeline.operation_dag_business_runs_v1 TO {root};
         GRANT EXECUTE ON FUNCTION pipeline.issue_manual_editorial_task_v1(UUID,TEXT,TEXT,JSONB)
             TO {issuer},{foreign},{root};
         GRANT SELECT ON pipeline.manual_llm_jobs TO {issuer},{foreign},{legacy};
         GRANT UPDATE,TRUNCATE ON pipeline.manual_llm_jobs TO {legacy};"
    )))
    .execute(&pg.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO pipeline.tenant_role_ownership(role_name,tenant_id)
         VALUES ($1::name,$4),($2::name,$4),($3::name,'foreign-tenant')",
    )
    .bind(&root)
    .bind(&issuer)
    .bind(&foreign)
    .bind(&tenant)
    .execute(&pg.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO pipeline.tenant_context_ownership(context_key,tenant_id) VALUES ($1,$2)",
    )
    .bind(&context)
    .bind(&tenant)
    .execute(&pg.pool)
    .await
    .unwrap();
    let login = |role: &str| {
        pg.database_url.replacen(
            "postgres://postgres:postgres_password@",
            &format!("postgres://{role}:{password}@"),
            1,
        )
    };
    let root_pool = sqlx::PgPool::connect(&login(&root)).await.unwrap();
    let issuer_pool = sqlx::PgPool::connect(&login(&issuer)).await.unwrap();
    let foreign_pool = sqlx::PgPool::connect(&login(&foreign)).await.unwrap();
    let legacy_pool = sqlx::PgPool::connect(&login(&legacy)).await.unwrap();
    let run = Uuid::new_v4();
    let plan = "a".repeat(64);
    sqlx::query(
        "INSERT INTO pipeline.operation_dag_business_runs_v1
         (run_id,tenant_id,context_key,plan_hash,parent_workflow_id,expires_at)
         VALUES ($1,$2,$3,$4,$5,clock_timestamp()+interval '10 minutes')",
    )
    .bind(run)
    .bind(&tenant)
    .bind(&context)
    .bind(&plan)
    .bind(format!("alegria-operation-dag-v2-{run}"))
    .execute(&root_pool)
    .await
    .unwrap();
    let input = serde_json::json!({
        "run_id":run.to_string(),
        "provider_policy":"chat_manual",
        "request":{
            "run_id":run.to_string(),
            "request_key":"kitchen-request",
            "output_contract":"llm_draft_candidate@2",
            "provider_policy":"chat_manual",
            "editorial_brief":{"page_node_key":"kitchen"}
        }
    });
    let issue_sql = "SELECT task_id,input_sha256
        FROM pipeline.issue_manual_editorial_task_v1($1,$2,$3,$4)";
    let issue = |pool: sqlx::PgPool, input: serde_json::Value| {
        let context = context.clone();
        let plan = plan.clone();
        async move {
            sqlx::query(issue_sql)
                .bind(run)
                .bind(context)
                .bind(plan)
                .bind(sqlx::types::Json(input))
                .fetch_one(&pool)
                .await
        }
    };
    assert!(issue(foreign_pool.clone(), input.clone()).await.is_err());
    assert!(issue(root_pool.clone(), input.clone()).await.is_err());
    let first = issue(issuer_pool.clone(), input.clone()).await.unwrap();
    let task: String = first.get("task_id");
    let hash: String = first.get("input_sha256");
    assert_eq!(task.len(), 64);
    assert_eq!(hash.len(), 64);
    let retry = issue(issuer_pool.clone(), input.clone()).await.unwrap();
    assert_eq!(retry.get::<String, _>("task_id"), task);
    assert_eq!(retry.get::<String, _>("input_sha256"), hash);
    let mut changed = input.clone();
    changed["request"]["request_key"] = serde_json::json!("changed");
    assert!(issue(issuer_pool.clone(), changed).await.is_err());
    let visible_sql = "SELECT count(*) FROM pipeline.manual_llm_jobs WHERE task_id=$1";
    for (pool, count) in [(&issuer_pool, 1_i64), (&foreign_pool, 0), (&legacy_pool, 0)] {
        let actual: i64 = sqlx::query_scalar(visible_sql)
            .bind(&task)
            .fetch_one(pool)
            .await
            .unwrap();
        assert_eq!(actual, count);
    }
    // Even an administrative direct mutation cannot silently reassign or
    // complete a native task while the actual submission owner is absent.
    assert!(sqlx::query("UPDATE pipeline.manual_llm_jobs SET tenant_id='foreign-tenant' WHERE task_id=$1")
        .bind(&task).execute(&pg.pool).await.is_err());
    assert!(sqlx::query("DELETE FROM pipeline.manual_llm_jobs WHERE task_id=$1")
        .bind(&task).execute(&pg.pool).await.is_err());
    assert!(sqlx::query("TRUNCATE pipeline.manual_llm_jobs")
        .execute(&legacy_pool).await.is_err());
    sqlx::query(
        "UPDATE pipeline.operation_dag_business_runs_v1 SET revoked_at=now() WHERE run_id=$1",
    )
    .bind(run)
    .execute(&root_pool)
    .await
    .unwrap();
    assert!(issue(issuer_pool.clone(), input).await.is_err());
    pg_v3_manual_editorial_native_temporal(&pg, &root_pool, &issuer_pool, &tenant, &context).await;
}

#[cfg(unix)]
async fn pg_v3_manual_editorial_native_temporal(
    pg: &PostgresHarness,
    root_pool: &sqlx::PgPool,
    task_pool: &sqlx::PgPool,
    tenant: &str,
    context: &str,
) {
    use contracts::generated::alegria::temporal::v1::{
        EditorialBrief, EditorialDraftGenerateInputPayload, LlmDraftRequest,
        SectionTemplateBinding, SeoVerifiedFactSupportState,
    };
    use editorial_core::editorial_effect_contracts::{
        EditorialEffectScopeV1, ManualEditorialClaimV1, ManualEditorialResponseV1,
        SubmitManualEditorialDraft, SubmitManualEditorialDraftInputV1,
    };
    use editorial_core::operation_owner_schema_json::{
        decode_editorial_draft_result, editorial_effect_owner_schemas,
    };
    use operation_protocol::{
        operation_dag_parent_workflow_id_v2, owner_content_hash, AdmittedArtifactV1,
        ArtifactBinding, ContractCatalog, ExecutionPlan, ExternalArtifact, Operation,
        OperationDagReceiptV1, OperationDagRunV6, OperationNode, OwnerCommandWireV1,
        PinnedOwnerRouteV1, PlanHash, RunScope, OPERATION_DAG_PARENT_QUEUE_V2,
        OPERATION_DAG_PARENT_TYPE_V2, OPERATION_DAG_RUN_SCHEMA_REVISION_V6,
        PLAN_SCHEMA_REVISION,
    };
    use sqlx::Row;
    use std::{collections::{BTreeMap, BTreeSet}, io::Write, os::unix::fs::OpenOptionsExt};
    use temporalio_client::WorkflowDescribeOptions;
    use temporalio_common::data_converters::{PayloadConverter, RawValue};

    assert_eq!(env::var("GITHUB_ACTIONS").as_deref(), Ok("true"));
    assert_eq!(env::var("ALEGRIA_CI_ROOT_CATALOG_INSTALL_OK").as_deref(), Ok("true"));
    let build = env::var("GITHUB_SHA").expect("exact-source CI binary");
    let worker_bin = pg_v3_effect_worker_binary();
    let parent_bin = PathBuf::from(env::var_os("INTEGRATION_EFFECT_DAG_WORKER_BIN").unwrap());
    let export = Command::new(&worker_bin)
        .arg("--export-manual-editorial-catalog")
        .env("WORKER_BUILD_ID", &build)
        .output().unwrap();
    assert!(export.status.success(), "manual owner catalog export failed");
    let document: serde_json::Value = serde_json::from_slice(&export.stdout).unwrap();
    let contract = SubmitManualEditorialDraft::contract();
    let schemas = editorial_effect_owner_schemas().unwrap();
    let entry = &document["entries"][0];
    assert_eq!(document["entries"].as_array().unwrap().len(), 1);
    assert_eq!(entry["contract"], serde_json::to_value(&contract).unwrap());
    assert_eq!(entry["owner_schema"], serde_json::to_value(&schemas[&contract.reference]).unwrap());
    let route: PinnedOwnerRouteV1 = serde_json::from_value(entry["route"].clone()).unwrap();
    assert_eq!(route.build_id, build);

    let marker = Uuid::new_v4().simple().to_string();
    let approval = format!("ed_approve_{marker}");
    let issuer = format!("ed_grant_{marker}");
    let reserver = format!("ed_start_{marker}");
    let governance = format!("ed_governance_{marker}");
    let completion = format!("ed_complete_{marker}");
    let password = "disposable_native_ed02_e2e";
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE ROLE {approval} LOGIN NOINHERIT PASSWORD '{password}';
         CREATE ROLE {issuer} LOGIN NOINHERIT PASSWORD '{password}';
         CREATE ROLE {reserver} LOGIN NOINHERIT PASSWORD '{password}';
         CREATE ROLE {governance} LOGIN NOINHERIT PASSWORD '{password}';
         CREATE ROLE {completion} LOGIN NOINHERIT PASSWORD '{password}';
         GRANT USAGE ON SCHEMA pipeline TO {approval},{issuer},{reserver},{governance},{completion};
         GRANT INSERT ON pipeline.operation_dag_one_step_request_approvals_v1 TO {approval};
         GRANT SELECT ON pipeline.operation_dag_one_step_request_approvals_v1,
             pipeline.operation_dag_one_step_principal_policies_v1 TO {issuer};
         GRANT INSERT,SELECT ON pipeline.operation_dag_one_step_request_grants_v1 TO {issuer};
         GRANT SELECT ON pipeline.operation_dag_one_step_request_grants_v1 TO {reserver};
         GRANT EXECUTE ON FUNCTION pipeline.one_step_limits_valid_v1(jsonb),
             pipeline.one_step_expected_valid_v1(jsonb,text) TO {approval},{issuer};
         GRANT EXECUTE ON FUNCTION pipeline.reserve_operation_dag_one_step_request_v1(uuid,uuid,text,text,text,text,text,uuid),
             pipeline.mark_operation_dag_one_step_start_unknown_v1(uuid,uuid),
             pipeline.confirm_operation_dag_one_step_start_v1(uuid,uuid,text,text) TO {reserver};
         GRANT INSERT ON pipeline.operation_dag_run_governance_v2 TO {governance};
         GRANT EXECUTE ON FUNCTION pipeline.read_manual_editorial_completion_input_v1(uuid,text,bytea,bytea),
             pipeline.complete_manual_editorial_task_v1(uuid,text,bytea,text,bytea,bytea) TO {completion};"
    ))).execute(&pg.pool).await.unwrap();
    for role in [&approval,&issuer,&reserver,&governance,&completion] {
        sqlx::query("INSERT INTO pipeline.tenant_role_ownership(role_name,tenant_id) VALUES ($1::name,$2)")
            .bind(role).bind(tenant).execute(&pg.pool).await.unwrap();
    }
    let login = |role: &str| pg.database_url.replacen(
        "postgres://postgres:postgres_password@",
        &format!("postgres://{role}:{password}@"),1);
    let approval_pool = sqlx::PgPool::connect(&login(&approval)).await.unwrap();
    let issuer_pool = sqlx::PgPool::connect(&login(&issuer)).await.unwrap();
    let start_pool = sqlx::PgPool::connect(&login(&reserver)).await.unwrap();
    let governance_pool = sqlx::PgPool::connect(&login(&governance)).await.unwrap();
    let limits = serde_json::json!({
        "max_admitted_source_bytes":524288,"max_effect_dispatches":1,
        "max_provider_requests":0,"currency_code":"USD","max_charge_minor_units":0
    }).to_string();
    for (sql, role) in [
        ("INSERT INTO pipeline.operation_dag_one_step_principal_policies_v1
          (role_name,context_key,tenant_id,principal_id,policy_id,max_limits)
          VALUES ($1::name,$2,$3,$4,$5,$6::jsonb)", &approval),
        ("INSERT INTO pipeline.operation_dag_one_step_start_principals_v1
          (role_name,context_key,tenant_id,principal_id,policy_id,max_limits)
          VALUES ($1::name,$2,$3,$4,$5,$6::jsonb)", &reserver),
    ] {
        sqlx::query(sql).bind(role).bind(context).bind(tenant)
            .bind("ci-editorial-user").bind("ci-ed02").bind(&limits)
            .execute(&pg.pool).await.unwrap();
    }

    // One independently issued task, with real typed editorial content.
    // Origin identity is intentionally distinct from the submission run.
    let origin = Uuid::new_v4();
    let origin_plan = "a".repeat(64);
    let root_sql = "INSERT INTO pipeline.operation_dag_business_runs_v1
        (run_id,tenant_id,context_key,plan_hash,parent_workflow_id,expires_at)
        VALUES ($1,$2,$3,$4,$5,clock_timestamp()+interval '10 minutes')";
    sqlx::query(root_sql).bind(origin).bind(tenant).bind(context).bind(&origin_plan)
        .bind(operation_dag_parent_workflow_id_v2(&origin.to_string()))
        .execute(root_pool).await.unwrap();
    let task_input = EditorialDraftGenerateInputPayload {
        run_id: origin.to_string(),
        provider_policy: "chat_manual".into(),
        request: Some(LlmDraftRequest {
            run_id: origin.to_string(),
            request_key: "request-1".into(),
            output_contract: "llm_draft_candidate@2".into(),
            provider_policy: "chat_manual".into(),
            editorial_brief: Some(EditorialBrief {
                page_node_key: "test-page".into(),
                locale_code: "ru".into(),
                truth_snapshot_ref: "snapshot-1".into(),
                section_templates: vec![SectionTemplateBinding {
                    section_role: "timing".into(),
                    heading: "Сроки".into(),
                    required: true,
                    ..Default::default()
                }],
                verified_support: vec![SeoVerifiedFactSupportState {
                    support_ref: "rule1".into(),
                    role_type: "timeline_item".into(),
                    freshness_class: "fresh".into(),
                    fragment_text: "The decision normally takes 15 days.".into(),
                    source_url: "https://example.org/official".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    };
    let task = sqlx::query("SELECT task_id,input_sha256 FROM pipeline.issue_manual_editorial_task_v1($1,$2,$3,$4)")
        .bind(origin).bind(context).bind(&origin_plan)
        .bind(sqlx::types::Json(task_input)).fetch_one(task_pool).await.unwrap();
    let task_id: String = task.get("task_id");
    let task_hash: String = task.get("input_sha256");
    let submission_run = Uuid::new_v4();
    let scope = RunScope {tenant_id:tenant.into(),run_id:submission_run.to_string()};
    let submission = SubmitManualEditorialDraftInputV1 {
        scope: EditorialEffectScopeV1 {tenant_id:scope.tenant_id.clone(),run_id:scope.run_id.clone()},
        task_id:task_id.clone(),input_sha256:task_hash,model:"test".into(),
        response:ManualEditorialResponseV1 {
            title:"Сроки рассмотрения заявления".into(),
            description:"Официальные сведения о порядке и сроках рассмотрения заявлений.".into(),
            claims:BTreeMap::from([("timing".into(),vec![ManualEditorialClaimV1 {
                support_ref:"rule1".into(),text:"Обычно решение принимается за 15 дней.".into(),
                question:String::new(),evidence_spans:Vec::new(),
            }])]),
        },
    };
    let submission_bytes = serde_json::to_vec(&submission).unwrap();
    let mut catalog = ContractCatalog::default();
    catalog.register_contract(contract.clone()).unwrap();
    let source = ExternalArtifact {
        schema:contract.inputs[&"input".into()].clone(),scope:scope.clone(),
        provenance:"ci:authenticated-manual-response".into(),
    };
    let plan = ExecutionPlan {
        schema_revision:PLAN_SCHEMA_REVISION,scope:scope.clone(),
        allowed_effects:contract.effects.clone(),
        external_artifacts:BTreeMap::from([("source".into(),source.clone())]),
        pinned_contracts:Vec::new(),
        nodes:vec![OperationNode {
            instance:"one_step".into(),operation:contract.reference.clone(),
            inputs:BTreeMap::from([("input".into(),ArtifactBinding::External{artifact:"source".into()})]),
            outputs:BTreeMap::from([("output".into(),"result".into())]),
            after:BTreeSet::new(),permitted_effects:contract.effects.clone(),
        }],
        hash:PlanHash(String::new()),
    }.seal(&catalog).unwrap();
    let run = OperationDagRunV6 {
        schema_revision:OPERATION_DAG_RUN_SCHEMA_REVISION_V6,plan,
        admitted:BTreeMap::from([("source".into(),AdmittedArtifactV1{
            schema:source.schema,scope:scope.clone(),provenance:source.provenance,
            payload:submission_bytes.clone(),
        })]),
        owner_commands:BTreeMap::from([("one_step".into(),OwnerCommandWireV1 {
            operation:contract.reference.clone(),owner:contract.owner.clone(),
            contract_hash:contract.fingerprint().unwrap(),command_bytes:b"{}".to_vec(),
        })]),
        pinned_routes:vec![route],
    };
    let parent_id = operation_dag_parent_workflow_id_v2(&scope.run_id);
    sqlx::query(root_sql).bind(submission_run).bind(tenant).bind(context)
        .bind(run.plan.hash.as_str()).bind(&parent_id).execute(root_pool).await.unwrap();
    let expected = serde_json::json!({
        "schema_revision":1,"plan_hash":run.plan.hash,
        "command_hashes":{"one_step":owner_content_hash(b"{}")},
        "source_payload_hashes":{"source":owner_content_hash(&submission_bytes)}
    }).to_string();
    let request_id=Uuid::new_v4();
    let approval_id=Uuid::new_v4();
    for (sql,pool) in [
        ("INSERT INTO pipeline.operation_dag_one_step_request_approvals_v1
          (authorization_event_id,request_id,run_id,tenant_id,principal_id,policy_id,
           context_key,operation_id,operation_revision,parent_workflow_id,plan_hash,expected_start,limits,expires_at)
          VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12::jsonb,$13::jsonb,clock_timestamp()+interval '5 minutes')",&approval_pool),
        ("INSERT INTO pipeline.operation_dag_one_step_request_grants_v1
          (authorization_event_id,request_id,run_id,tenant_id,principal_id,policy_id,
           context_key,operation_id,operation_revision,parent_workflow_id,plan_hash,expected_start,limits,expires_at)
          VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12::jsonb,$13::jsonb,clock_timestamp()+interval '4 minutes')",&issuer_pool)
    ] {
        sqlx::query(sql).bind(approval_id).bind(request_id).bind(submission_run).bind(tenant)
            .bind("ci-editorial-user").bind("ci-ed02").bind(context)
            .bind(contract.reference.id.as_str()).bind(1_i32).bind(&parent_id)
            .bind(run.plan.hash.as_str()).bind(&expected).bind(&limits)
            .execute(pool).await.unwrap();
    }
    let nonce=Uuid::new_v4();
    let reserve="SELECT pipeline.reserve_operation_dag_one_step_request_v1($1,$2,$3,$4,$5,$6,$7,$8)";
    assert!(sqlx::query_scalar::<_,bool>(reserve)
        .bind(request_id).bind(submission_run).bind(tenant)
        .bind("ci-editorial-user").bind("ci-ed02").bind(context)
        .bind(run.plan.hash.as_str()).bind(nonce).fetch_one(&start_pool).await.unwrap());
    assert!(sqlx::query_scalar::<_,bool>(
        "SELECT pipeline.mark_operation_dag_one_step_start_unknown_v1($1,$2)")
        .bind(request_id).bind(nonce).fetch_one(&start_pool).await.unwrap());

    // Exact root-owned catalog and private credential path, no relaxation
    // of the production worker's file or PostgreSQL identity checks.
    struct Files {catalog:PathBuf,dsn:PathBuf,source:PathBuf,history:PathBuf}
    impl Drop for Files {
        fn drop(&mut self) {
            let _=Command::new("sudo").args(["rm","-f","--"]).arg(&self.catalog).status();
            for path in [&self.dsn,&self.source,&self.history] { let _=fs::remove_file(path); }
        }
    }
    let files=Files {
        catalog:PathBuf::from(format!("/etc/alegria/ci-ed02-{marker}.json")),
        dsn:PathBuf::from(env::var_os("HOME").unwrap()).join(format!(".ci-ed02-{marker}.dsn")),
        source:env::temp_dir().join(format!("ci-ed02-{marker}.json")),
        history:env::temp_dir().join(format!("ci-ed02-{marker}.history")),
    };
    fs::write(&files.source,serde_json::to_vec(&document).unwrap()).unwrap();
    assert!(Command::new("sudo").args(["install","-o","root","-g","root","-m","0644"])
        .arg(&files.source).arg(&files.catalog).status().unwrap().success());
    fs::OpenOptions::new().create_new(true).write(true).mode(0o600)
        .open(&files.dsn).unwrap().write_all(login(&completion).as_bytes()).unwrap();
    let (_effect_pool,effect_url)=pg_v3_unprivileged_effect_identity(pg).await;
    let temporal=TemporalHarness::start().await.unwrap();
    let _parent=ChildGuard {child:Command::new(&parent_bin)
        .env("ALLOW_OPERATION_DAG_V2_WITH_OWNER_VALIDATION","true")
        .env("TEMPORAL_ORCHESTRATOR_TASK_QUEUE",OPERATION_DAG_PARENT_QUEUE_V2)
        .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH",&files.catalog)
        .env("WORKER_BUILD_ID",&build)
        .env("TEMPORAL_URL",&temporal.temporal_url).env("TEMPORAL_NAMESPACE",&temporal.namespace)
        .env_remove("DATABASE_URL").spawn().unwrap()};
    let _owner=ChildGuard {child:Command::new(&worker_bin)
        .env("ALEGRIA_ENABLE_PG_EFFECT_V3","true").env("ALEGRIA_ENABLE_PG_OWNER_V1","true")
        .env("PG_EFFECT_WORKER_DATABASE_URL",&effect_url)
        .env("PG_MANUAL_EDITORIAL_DATABASE_URL_FILE",&files.dsn)
        .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH",&files.catalog)
        .env("WORKER_BUILD_ID",&build)
        .env("TEMPORAL_URL",&temporal.temporal_url).env("TEMPORAL_NAMESPACE",&temporal.namespace)
        .env_remove("DATABASE_URL").spawn().unwrap()};
    let client=connect_client(&temporal.temporal_url,format!("ci-ed02-{marker}"),&temporal.namespace)
        .await.unwrap();
    let parent=client.start_workflow(UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
        RawValue::from_value(&run,&PayloadConverter::serde_json()),
        WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2,parent_id.clone()).build())
        .await.unwrap();

    // Governance is independently issued from the actual server Start event,
    // never from a constructed History or a success ACK. The SQL reserver
    // confirms the exact same immutable bytes before the effect can write.
    let parent_run=parent.describe(WorkflowDescribeOptions::builder().build()).await.unwrap().run_id().to_owned();
    assert!(!Uuid::parse_str(&parent_run).unwrap().is_nil());
    let events=parent.fetch_history(WorkflowFetchHistoryOptions::builder().build()).into_events().await.unwrap();
    let starts=events.iter().filter_map(|event| match &event.attributes {
        Some(Attributes::WorkflowExecutionStartedEventAttributes(a))=>Some(a),_=>None,
    }).collect::<Vec<_>>();
    assert_eq!(starts.len(),1);
    let start=starts[0];
    assert_eq!(start.workflow_type.as_ref().unwrap().name,OPERATION_DAG_PARENT_TYPE_V2);
    assert_eq!(start.task_queue.as_ref().unwrap().name,OPERATION_DAG_PARENT_QUEUE_V2);
    let payloads=&start.input.as_ref().unwrap().payloads;
    assert_eq!(payloads.len(),1);
    let parent_bytes=&payloads[0].data;
    assert_eq!(*parent_bytes,serde_json::to_vec(&run).unwrap());
    let sha:String=sqlx::query_scalar("SELECT encode(public.digest($1::bytea,'sha256'),'hex')")
        .bind(parent_bytes).fetch_one(&pg.pool).await.unwrap();
    sqlx::query("INSERT INTO pipeline.operation_dag_run_governance_v2
        (canonical_run_id,tenant_id,context_key,parent_workflow_id,parent_workflow_run_id,
         parent_workflow_type,parent_task_queue,plan_hash,parent_start_sha256,expires_at)
        VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,clock_timestamp()+interval '3 minutes')")
        .bind(submission_run).bind(tenant).bind(context).bind(&parent_id).bind(&parent_run)
        .bind(OPERATION_DAG_PARENT_TYPE_V2).bind(OPERATION_DAG_PARENT_QUEUE_V2)
        .bind(run.plan.hash.as_str()).bind(&sha).execute(&governance_pool).await.unwrap();
    assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.confirm_operation_dag_one_step_start_v1($1,$2,$3,$4)")
        .bind(request_id).bind(nonce).bind(&parent_run).bind(&sha).fetch_one(&start_pool).await.unwrap());
    assert!(!sqlx::query_scalar::<_,bool>(reserve)
        .bind(request_id).bind(submission_run).bind(tenant).bind("ci-editorial-user")
        .bind("ci-ed02").bind(context).bind(run.plan.hash.as_str()).bind(Uuid::new_v4())
        .fetch_one(&start_pool).await.unwrap());

    let result=timeout(Duration::from_secs(90),parent.get_result(WorkflowGetResultOptions::default()))
        .await.expect("native ED-02 timeout").expect("native ED-02 failed");
    let receipt:OperationDagReceiptV1=result.to_value(&PayloadConverter::serde_json());
    assert_eq!(receipt.order,vec!["one_step".into()]);
    assert_eq!(receipt.plan_hash,run.plan.hash);
    let output=&receipt.artifacts[&"result".into()];
    assert_eq!(output.schema,contract.outputs[&"output".into()]);
    assert_eq!(output.scope,scope);
    let hash=owner_content_hash(&output.payload);
    let draft=decode_editorial_draft_result(&output.payload,&hash).unwrap();
    assert_eq!(draft.page_node_key,"test-page");
    assert_eq!(draft.draft.truth_snapshot_ref,"snapshot-1");
    assert!(draft.draft.body_markdown.contains("15"));
    let persisted=sqlx::query("SELECT job_status,native_result_bytes,native_result_sha256,
        native_submission_run_id,native_grant_request_id,native_parent_workflow_run_id,native_dispatch_key
        FROM pipeline.manual_llm_jobs WHERE task_id=$1")
        .bind(&task_id).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(persisted.get::<String,_>("job_status"),"completed");
    assert_eq!(persisted.get::<Vec<u8>,_>("native_result_bytes"),output.payload);
    assert_eq!(persisted.get::<Uuid,_>("native_submission_run_id"),submission_run);
    assert_eq!(persisted.get::<Uuid,_>("native_grant_request_id"),request_id);
    assert_eq!(persisted.get::<String,_>("native_parent_workflow_run_id"),parent_run);
    let owner_result=&receipt.owner_results[&"one_step".into()];
    assert_eq!(persisted.get::<String,_>("native_dispatch_key"),owner_result.dispatch_execution_key);
    let wire_receipt:serde_json::Value=serde_json::from_slice(&owner_result.receipt_bytes).unwrap();
    assert_eq!(wire_receipt["grant_id"],request_id.to_string());
    assert_eq!(wire_receipt["result_content_hash"],hash);
    assert_eq!(wire_receipt["result_sha256"],persisted.get::<String,_>("native_result_sha256"));
    let events=parent.fetch_history(WorkflowFetchHistoryOptions::builder().build()).into_events().await.unwrap();
    assert_eq!(events.iter().filter(|event| matches!(&event.attributes,
        Some(Attributes::ChildWorkflowExecutionCompletedEventAttributes(_)))).count(),2);
    let evidence=&receipt.produced_evidence[&"result".into()];
    assert_eq!(evidence.payload_hash,hash);
    let child=client.get_workflow_handle::<UntypedWorkflow>(evidence.child_workflow_id.clone());
    let history=child.fetch_history(WorkflowFetchHistoryOptions::builder().build()).to_json().await.unwrap();
    assert_eq!(scheduled_temporal_activities(&history),vec!["complete_manual_editorial_owner_v1".to_string()]);
    let children=events.iter().filter_map(|event|match &event.attributes {
        Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(a))=>a.workflow_execution.as_ref().map(|x|x.workflow_id.clone()),
        _=>None,
    }).collect::<Vec<_>>();
    assert_eq!(children.len(),2);
    assert_eq!(children[1],evidence.child_workflow_id);
    let validation=gate_a_validation_history(&client,&run,&parent_run,&children[0]).await;

    // Independent malformed submission: use the same installed owner, not a
    // mock validator. No grant is issued and execution must never start.
    let mut routes=operation_protocol::TrustedRouteCatalog::default();
    routes.register(contract.clone(),run.pinned_routes[0].clone()).unwrap();
    let bad_id=Uuid::new_v4();
    let recipe=operation_protocol::InlinePureRecipe{steps:vec![operation_protocol::InlinePureRecipeStep{
        id:"one_step".into(),operation:contract.reference.clone(),
        inputs:BTreeMap::from([("input".into(),operation_protocol::InlinePureSource::Literal{payload:b"{}".to_vec()})]),
        after:BTreeSet::new(),
    }]};
    let (bad_run,_)=operation_protocol::compile_unadmitted_inline_recipe(&routes,tenant,&bad_id.to_string(),&recipe).unwrap();
    let bad_parent_id=operation_dag_parent_workflow_id_v2(&bad_id.to_string());
    sqlx::query(root_sql).bind(bad_id).bind(tenant).bind(context)
        .bind(bad_run.plan.hash.as_str()).bind(&bad_parent_id).execute(root_pool).await.unwrap();
    let bad_parent=client.start_workflow(UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
        RawValue::from_value(&bad_run,&PayloadConverter::serde_json()),
        WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2,&bad_parent_id).build()).await.unwrap();
    let bad_parent_run=bad_parent.describe(WorkflowDescribeOptions::builder().build()).await.unwrap().run_id().to_owned();
    let bad_bytes=serde_json::to_vec(&bad_run).unwrap();
    sqlx::query("INSERT INTO pipeline.operation_dag_run_governance_v2
        (canonical_run_id,tenant_id,context_key,parent_workflow_id,parent_workflow_run_id,
         parent_workflow_type,parent_task_queue,plan_hash,parent_start_sha256,expires_at)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8,encode(public.digest($9,'sha256'),'hex'),
               clock_timestamp()+interval '3 minutes')")
        .bind(bad_id).bind(tenant).bind(context).bind(&bad_parent_id).bind(&bad_parent_run)
        .bind(OPERATION_DAG_PARENT_TYPE_V2).bind(OPERATION_DAG_PARENT_QUEUE_V2)
        .bind(bad_run.plan.hash.as_str()).bind(&bad_bytes).execute(&governance_pool).await.unwrap();
    assert!(timeout(Duration::from_secs(90),bad_parent.get_result(WorkflowGetResultOptions::default()))
        .await.unwrap().is_err());
    let bad_events=bad_parent.fetch_history(WorkflowFetchHistoryOptions::builder().build()).into_events().await.unwrap();
    let bad_children=bad_events.iter().filter_map(|event|match &event.attributes {
        Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(a))=>a.workflow_execution.as_ref().map(|x|x.workflow_id.clone()),
        _=>None,
    }).collect::<Vec<_>>();
    assert_eq!(bad_children.len(),1);
    assert!(bad_children[0].starts_with("alegria-owner-validate-v1-"));
    assert!(!bad_events.iter().any(|e|matches!(&e.attributes,
        Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(a))
            if a.workflow_id.starts_with("alegria-owner-operation-v2-"))));
    let refused=client.get_workflow_handle::<UntypedWorkflow>(bad_children[0].clone())
        .fetch_history(WorkflowFetchHistoryOptions::builder().build()).to_json().await.unwrap();
    assert!(scheduled_temporal_activities(&refused).is_empty());
    assert_owner_failure_code(&refused,"editorial.effect.invalid_submission");
    let counts:(i64,i64)=sqlx::query_as("SELECT
        (SELECT count(*) FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE run_id=$1),
        (SELECT count(*) FROM pipeline.manual_llm_jobs WHERE native_submission_run_id=$1)")
        .bind(bad_id).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(counts,(0,0));
    for history in [history,validation,refused] {
        fs::write(&files.history,history).unwrap();
        let replay=Command::new(&worker_bin).arg("--replay-owner-history").arg(&files.history)
            .env_remove("PG_MANUAL_EDITORIAL_DATABASE_URL_FILE").env_remove("PG_EFFECT_WORKER_DATABASE_URL")
            .env_remove("DATABASE_URL").env("TEMPORAL_URL","http://127.0.0.1:1").output().unwrap();
        assert!(replay.status.success(),"native manual owner SDK replay failed: {}",String::from_utf8_lossy(&replay.stderr));
        assert!(String::from_utf8_lossy(&replay.stdout).contains("CI_TEMPORAL_PG_OWNER_REPLAY=PASS"));
    }
    gate_a_pg_child_readback(&client, &contract.reference, &receipt).await;
    gate_a_pg_evidence(&contract.reference, "sql_receipt_readback_and_execution_replay");
    gate_a_pg_evidence(&contract.reference, "validate_only_readback_and_replay");
    gate_a_pg_evidence(&contract.reference, "invalid_input_validate_only_no_execution");
    gate_a_pg_evidence(&contract.reference, "typed_owner_diagnostic_readback");
    eprintln!("CI_TEMPORAL_PG_MANUAL_EDITORIAL_COMPLETION=PASS");
}

#[cfg(not(unix))]
async fn pg_v3_manual_editorial_native_temporal(
    _pg: &PostgresHarness,_root_pool: &sqlx::PgPool,_task_pool: &sqlx::PgPool,
    _tenant: &str,_context: &str,
) {
    panic!("native manual editorial E2E requires the existing trusted-catalog Unix owner fence");
}
