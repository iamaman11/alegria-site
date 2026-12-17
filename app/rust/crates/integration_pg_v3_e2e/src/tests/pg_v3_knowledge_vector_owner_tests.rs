// Real independent Temporal vector owner: valid typed input must reach
// restricted PostgreSQL admission and fail before any provider send.
#[tokio::test]
#[serial]
async fn pg_v3_knowledge_vector_native_owner_denies_unadmitted_start() {
    knowledge_vector_native_acceptance(None).await;
    // The same native operation, independently admitted, must refuse a
    // missing credential before preclaim. No dummy key or provider call.
    knowledge_vector_native_acceptance(Some(VectorAcceptanceConfig {
        paid:None,
        qdrant_url:"http://127.0.0.1:1".into(),
        collection:"fixture-collection".into(),
        embedding_model:"fixture-embedding".into(),
        rerank_model:"fixture-rerank".into(),
        embedding_limit:100,
        rerank_limit:200,
        embedding_rate:100_000,
        rerank_rate:200_000,
        max_cost:50,
    })).await;
}

// Explicit test configuration; only the separately authorized mode has a
// credential and expected real Qdrant candidate. No Debug/serialization.
struct AuthorizedVectorTransport {
    api_key: String,
    expected_key: String,
}

struct VectorAcceptanceConfig {
    paid: Option<AuthorizedVectorTransport>,
    qdrant_url: String,
    collection: String,
    embedding_model: String,
    rerank_model: String,
    embedding_limit: i64,
    rerank_limit: i64,
    embedding_rate: i64,
    rerank_rate: i64,
    max_cost: i64,
}

#[tokio::test]
#[serial]
#[ignore = "real Voyage AI calls require explicit bounded operator authorization"]
async fn live_paid_knowledge_vector_independent_search() {
    assert_eq!(env::var("CI_KNOWLEDGE_VECTOR_PAID_AUTHORIZED").as_deref(),Ok("true"));
    let file=PathBuf::from(env::var_os("CI_KNOWLEDGE_VECTOR_VOYAGE_KEY_FILE")
        .expect("private mounted Voyage key file required"));
    let metadata=fs::symlink_metadata(&file).expect("credential file metadata");
    assert!(file.is_absolute() && metadata.file_type().is_file() && (1..=8192).contains(&metadata.len()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(metadata.permissions().mode() & 0o077,0,"private key file required");
    }
    let api_key=fs::read_to_string(&file).expect("read private Voyage key").trim_end_matches(['\r','\n']).to_owned();
    assert!(!api_key.is_empty() && !api_key.chars().any(|c|c.is_control()||c.is_whitespace()));
    let qdrant_url=env::var("CI_KNOWLEDGE_VECTOR_QDRANT_URL").expect("isolated Qdrant required");
    let url=Url::parse(&qdrant_url).unwrap();
    // Read only from a separately prepared local fixture collection. No
    // production Qdrant writes and no provider endpoint overrides.
    assert!(matches!(url.scheme(),"http"|"https") && matches!(url.host_str(),Some("localhost"|"127.0.0.1"|"[::1]"))
        && url.username().is_empty() && url.password().is_none()
        && url.query().is_none() && url.fragment().is_none());
    let text=|name:&str| {
        let v=env::var(name).expect("explicit vector fixture/model required");
        assert!(!v.is_empty() && v.len()<=128 && v.trim()==v && !v.chars().any(char::is_control));
        v
    };
    let number=|name:&str,max:i64| {
        let v:i64=env::var(name).expect("operator-confirmed tariff required").parse().unwrap();
        assert!((1..=max).contains(&v));
        v
    };
    let embedding_limit=number("CI_KNOWLEDGE_VECTOR_EMBEDDING_TOKEN_LIMIT",10_000_000);
    let rerank_limit=number("CI_KNOWLEDGE_VECTOR_RERANK_TOKEN_LIMIT",10_000_000);
    let embedding_rate=number("CI_KNOWLEDGE_VECTOR_EMBEDDING_RATE",1_000_000_000);
    let rerank_rate=number("CI_KNOWLEDGE_VECTOR_RERANK_RATE",1_000_000_000);
    let ceil=|tokens:i64,rate:i64| (tokens*rate+999_999)/1_000_000;
    let max_cost=ceil(embedding_limit,embedding_rate)+ceil(rerank_limit,rerank_rate);
    // One text, at most one embedding + one rerank. Reuse the USD 0.10
    // acceptance cap; no automatic retry of an uncertain paid invocation.
    assert!((1..=100_000).contains(&max_cost));
    knowledge_vector_native_acceptance(Some(VectorAcceptanceConfig {
        paid:Some(AuthorizedVectorTransport{
            api_key,
            expected_key:text("CI_KNOWLEDGE_VECTOR_EXPECTED_CANONICAL_KEY"),
        }),
        qdrant_url,
        collection:text("CI_KNOWLEDGE_VECTOR_COLLECTION"),
        embedding_model:text("CI_KNOWLEDGE_VECTOR_EMBEDDING_MODEL"),
        rerank_model:text("CI_KNOWLEDGE_VECTOR_RERANK_MODEL"),
        embedding_limit,rerank_limit,embedding_rate,rerank_rate,max_cost,
    })).await;
}

async fn knowledge_vector_native_acceptance(admitted:Option<VectorAcceptanceConfig>) {
    let paid=admitted.as_ref().and_then(|config|config.paid.as_ref());
    use truth_domain::operation_owner_schema_json::knowledge_vector_owner_schema;
    use truth_domain::vector_candidates_contract::{
        CandidateQueryV1, SearchCanonicalVectorCandidates,
    };
    use operation_protocol::{
        operation_dag_parent_workflow_id_v2, AdmittedArtifactV1, ArtifactBinding,
        ContractCatalog, ExecutionPlan, ExternalArtifact, Operation, OperationDagRunV6,
        OperationNode, OwnerCommandWireV1, PinnedOwnerRouteV1, PlanHash, RunScope,
        OPERATION_DAG_PARENT_QUEUE_V2, OPERATION_DAG_PARENT_TYPE_V2,
        OPERATION_DAG_RUN_SCHEMA_REVISION_V6, PLAN_SCHEMA_REVISION,
    };
    use std::collections::{BTreeMap, BTreeSet};
    use temporalio_common::data_converters::{PayloadConverter, RawValue};

    assert_eq!(env::var("GITHUB_ACTIONS").as_deref(), Ok("true"));
    assert_eq!(env::var("ALEGRIA_CI_ROOT_CATALOG_INSTALL_OK").as_deref(), Ok("true"));
    let build = env::var("GITHUB_SHA").expect("exact-source CI binary");
    let worker_bin = PathBuf::from(
        env::var_os("INTEGRATION_KNOWLEDGE_VECTOR_OWNER_BIN")
            .expect("exact-source knowledge vector owner binary"),
    );
    let parent_bin = PathBuf::from(env::var_os("INTEGRATION_EFFECT_DAG_WORKER_BIN").unwrap());
    let export = Command::new(&worker_bin)
        .arg("--export-trusted-catalog-v3")
        .env("WORKER_BUILD_ID", &build)
        .output().unwrap();
    assert!(export.status.success(), "vector owner catalog export failed");
    let document: serde_json::Value = serde_json::from_slice(&export.stdout).unwrap();
    let contract = SearchCanonicalVectorCandidates::contract();
    let schema = knowledge_vector_owner_schema().unwrap();
    let entries = document["entries"].as_array().unwrap();
    let actual_ids: std::collections::BTreeSet<_> = entries.iter()
        .map(|entry| entry["contract"]["reference"]["id"].as_str().unwrap())
        .collect();
    assert_eq!(actual_ids, std::collections::BTreeSet::from([
        "knowledge.embeddings.compute", "knowledge.embeddings.read",
        "knowledge.rerank", "knowledge.source_text.search", "knowledge.source_vectors.index",
        "knowledge.source_vectors.discover", "knowledge.source_vectors.analyze",
        "knowledge.source_vectors.search", "knowledge.multimodal.read",
        "knowledge.multimodal.search", "knowledge.multimodal.compute",
        contract.reference.id.as_str(),
    ]));
    let actual_versions: BTreeSet<_> = entries.iter()
        .map(|entry| {
            let reference = &entry["contract"]["reference"];
            (reference["id"].as_str().unwrap(), reference["revision"].as_u64().unwrap())
        })
        .collect();
    let expected_versions: BTreeSet<_> = actual_ids.iter().map(|id| (*id, 1))
        .chain([
            ("knowledge.vector_candidates.search", 2),
            ("knowledge.multimodal.search", 2),
            ("knowledge.source_vectors.analyze", 2),
        ])
        .collect();
    assert_eq!(actual_versions, expected_versions);
    assert_eq!(entries.len(), actual_versions.len());
    let entry = &document["entries"][0];
    assert_eq!(entry["contract"], serde_json::to_value(&contract).unwrap());
    assert_eq!(entry["owner_schema"], serde_json::to_value(&schema).unwrap());
    let route: PinnedOwnerRouteV1 = serde_json::from_value(entry["route"].clone()).unwrap();
    assert_eq!(route.build_id, build);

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
        include_str!("../../../../../db/migrations/20261203_0006_editorial_generation_at_most_once.sql"),
        include_str!("../../../../../db/migrations/20261203_0007_editorial_generation_native_read.sql"),
        include_str!("../../../../../db/migrations/20261203_0008_editorial_evidence_observation.sql"),
        include_str!("../../../../../db/migrations/20261203_0009_editorial_generation_evidence_issuance.sql"),
        include_str!("../../../../../db/migrations/20261204_0010_knowledge_vector_at_most_once.sql"),
    ] {
        sqlx::raw_sql(migration).execute(&pg.pool).await.unwrap();
    }
    let marker = Uuid::new_v4().simple().to_string();
    let tenant = format!("vector-search-tenant-{marker}");
    let role = format!("vector_owner_{marker}");
    let password = "disposable_native_vector_owner";
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE ROLE {role} LOGIN NOINHERIT PASSWORD '{password}';
         GRANT USAGE ON SCHEMA pipeline TO {role};
         GRANT EXECUTE ON FUNCTION
           pipeline.begin_knowledge_vector_v1(uuid,text,text,text,bytea,bytea,text,text),
           pipeline.confirm_knowledge_vector_v1(uuid,uuid,text,bytea,bigint[],bigint[],bigint),
           pipeline.read_knowledge_vector_admission_v1(uuid,text,bytea,bytea),
           pipeline.read_knowledge_vector_receipt_v1(uuid,text,text,text)
         TO {role};"
    ))).execute(&pg.pool).await.unwrap();
    sqlx::query("INSERT INTO pipeline.tenant_role_ownership(role_name,tenant_id) VALUES ($1::name,$2)")
        .bind(&role).bind(&tenant).execute(&pg.pool).await.unwrap();
    let owner_dsn = pg.database_url.replacen(
        "postgres://postgres:postgres_password@",
        &format!("postgres://{role}:{password}@"), 1,
    );

    let scope = RunScope {tenant_id:tenant,run_id:Uuid::new_v4().to_string()};
    let input = CandidateQueryV1 {texts:if admitted.is_some() {
        vec!["passport".into()]
    } else {vec!["passport".into(),"fee".into()]} };
    input.validate().unwrap();
    let source_bytes = serde_json::to_vec(&input).unwrap();
    let mut catalog = ContractCatalog::default();
    catalog.register_contract(contract.clone()).unwrap();
    let source = ExternalArtifact {
        schema:contract.inputs[&"query".into()].clone(),scope:scope.clone(),
        provenance:"ci:unadmitted-typed-vector-query".into(),
    };
    let plan = ExecutionPlan {
        schema_revision:PLAN_SCHEMA_REVISION,scope:scope.clone(),
        allowed_effects:contract.effects.clone(),
        external_artifacts:BTreeMap::from([("source".into(),source.clone())]),
        pinned_contracts:Vec::new(),
        nodes:vec![OperationNode {
            instance:"one_step".into(),operation:contract.reference.clone(),
            inputs:BTreeMap::from([("query".into(),ArtifactBinding::External{artifact:"source".into()})]),
            outputs:BTreeMap::from([("matches".into(),"result".into())]),
            after:BTreeSet::new(),permitted_effects:contract.effects.clone(),
        }],
        hash:PlanHash(String::new()),
    }.seal(&catalog).unwrap();
    let run = OperationDagRunV6 {
        schema_revision:OPERATION_DAG_RUN_SCHEMA_REVISION_V6,plan,
        admitted:BTreeMap::from([("source".into(),AdmittedArtifactV1{
            schema:source.schema,scope:scope.clone(),provenance:source.provenance,
            payload:source_bytes.clone(),
        })]),
        owner_commands:BTreeMap::from([("one_step".into(),OwnerCommandWireV1 {
            operation:contract.reference.clone(),owner:contract.owner.clone(),
            contract_hash:contract.fingerprint().unwrap(),command_bytes:b"{}".to_vec(),
        })]),
        pinned_routes:vec![route],
    };
    struct Files {catalog:PathBuf,source:PathBuf,history:PathBuf}
    impl Drop for Files {
        fn drop(&mut self) {
            let _=Command::new("sudo").args(["rm","-f","--"]).arg(&self.catalog).status();
            for path in [&self.source,&self.history] { let _=fs::remove_file(path); }
        }
    }
    let files=Files {
        catalog:PathBuf::from(format!("/etc/alegria/ci-vector-search-{marker}.json")),
        source:env::temp_dir().join(format!("ci-vector-search-{marker}.json")),
        history:env::temp_dir().join(format!("ci-vector-search-{marker}.history")),
    };
    fs::write(&files.source,&export.stdout).unwrap();
    assert!(Command::new("sudo").args(["install","-o","root","-g","root","-m","0644"])
        .arg(&files.source).arg(&files.catalog).status().unwrap().success());
    let temporal=TemporalHarness::start().await.unwrap();
    let _parent=ChildGuard {child:Command::new(&parent_bin)
        .env("ALLOW_OPERATION_DAG_V2_WITH_OWNER_VALIDATION","true")
        .env("TEMPORAL_ORCHESTRATOR_TASK_QUEUE",OPERATION_DAG_PARENT_QUEUE_V2)
        .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH",&files.catalog)
        .env("WORKER_BUILD_ID",&build)
        .env("TEMPORAL_URL",&temporal.temporal_url).env("TEMPORAL_NAMESPACE",&temporal.namespace)
        .env_remove("DATABASE_URL").spawn().unwrap()};
    let mut command=Command::new(&worker_bin);
    command.env("ALEGRIA_ENABLE_KNOWLEDGE_VECTOR_OWNER_V1","true")
        .env("KNOWLEDGE_VECTOR_DATABASE_URL",&owner_dsn)
        .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH",&files.catalog)
        .env("WORKER_BUILD_ID",&build)
        .env("TEMPORAL_URL",&temporal.temporal_url).env("TEMPORAL_NAMESPACE",&temporal.namespace)
        .env_remove("DATABASE_URL");
    command.env_remove("KNOWLEDGE_VECTOR_VOYAGE_API_KEY");
    if let Some(config)=&admitted {
        if let Some(transport)=paid {
            command.env("KNOWLEDGE_VECTOR_VOYAGE_API_KEY",&transport.api_key);
        }
        command.env("KNOWLEDGE_VECTOR_QDRANT_URL",&config.qdrant_url)
            .env("KNOWLEDGE_VECTOR_COLLECTION",&config.collection)
            .env("KNOWLEDGE_VECTOR_EMBEDDING_MODEL",&config.embedding_model)
            .env("KNOWLEDGE_VECTOR_EMBEDDING_TOKEN_LIMIT",config.embedding_limit.to_string())
            .env("KNOWLEDGE_VECTOR_EMBEDDING_RATE",config.embedding_rate.to_string())
            .env("KNOWLEDGE_VECTOR_RERANK_MODEL",&config.rerank_model)
            .env("KNOWLEDGE_VECTOR_RERANK_TOKEN_LIMIT",config.rerank_limit.to_string())
            .env("KNOWLEDGE_VECTOR_RERANK_RATE",config.rerank_rate.to_string());
    } else {
        command.env("KNOWLEDGE_VECTOR_QDRANT_URL","http://127.0.0.1:1")
            .env("KNOWLEDGE_VECTOR_COLLECTION","fixture-collection")
            .env("KNOWLEDGE_VECTOR_EMBEDDING_MODEL","fixture-embedding")
            .env("KNOWLEDGE_VECTOR_EMBEDDING_TOKEN_LIMIT","100")
            .env("KNOWLEDGE_VECTOR_EMBEDDING_RATE","100000")
            .env("KNOWLEDGE_VECTOR_RERANK_MODEL","fixture-rerank")
            .env("KNOWLEDGE_VECTOR_RERANK_TOKEN_LIMIT","200")
            .env("KNOWLEDGE_VECTOR_RERANK_RATE","200000");
    }
    let _owner=ChildGuard {child:command.spawn().unwrap()};
    let client=connect_client(&temporal.temporal_url,format!("ci-vector-search-{marker}"),&temporal.namespace)
        .await.unwrap();
    // All authority is issued using the existing SQL identities and one-use
    // grant. The no-credential fixture exercises the same independent authority.
    let parent_id=operation_dag_parent_workflow_id_v2(&scope.run_id);
    let run_id=Uuid::parse_str(&scope.run_id).unwrap();
    let grant=if let Some(config)=&admitted {
        let tenant=&scope.tenant_id;
        let context=format!("ci-vector-{marker}");
        let password="disposable_vector_grant_password";
        let names=["vector_business","vector_governance","vector_approver","vector_grant","vector_starter","vector_tariff"];
        for role in names {
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                "CREATE ROLE {role} LOGIN NOINHERIT PASSWORD '{password}';
                 GRANT CONNECT ON DATABASE alegria TO {role};
                 GRANT USAGE ON SCHEMA pipeline TO {role};"
            ))).execute(&pg.pool).await.unwrap();
            sqlx::query("INSERT INTO pipeline.tenant_role_ownership(role_name,tenant_id) VALUES ($1::name,$2)")
                .bind(role).bind(tenant).execute(&pg.pool).await.unwrap();
        }
        sqlx::raw_sql("GRANT INSERT ON pipeline.operation_dag_business_runs_v1 TO vector_business;
            GRANT INSERT ON pipeline.operation_dag_run_governance_v2 TO vector_governance;
            GRANT INSERT ON pipeline.operation_dag_one_step_request_approvals_v1 TO vector_approver;
            GRANT SELECT ON pipeline.operation_dag_one_step_request_approvals_v1,
                pipeline.operation_dag_one_step_principal_policies_v1 TO vector_grant;
            GRANT INSERT,SELECT ON pipeline.operation_dag_one_step_request_grants_v1 TO vector_grant;
            GRANT EXECUTE ON FUNCTION pipeline.one_step_limits_valid_v1(jsonb),
                pipeline.one_step_expected_valid_v1(jsonb,text) TO vector_approver,vector_grant;
            GRANT EXECUTE ON FUNCTION pipeline.reserve_operation_dag_one_step_request_v1(uuid,uuid,text,text,text,text,text,uuid),
                pipeline.mark_operation_dag_one_step_start_unknown_v1(uuid,uuid),
                pipeline.confirm_operation_dag_one_step_start_v1(uuid,uuid,text,text) TO vector_starter;
            GRANT INSERT ON pipeline.knowledge_vector_admissions_v1 TO vector_tariff;")
            .execute(&pg.pool).await.unwrap();
        let pool=|role:&str|sqlx::PgPool::connect_lazy(&pg.database_url.replacen(
            "postgres://postgres:postgres_password@",&format!("postgres://{role}:{password}@"),1)).unwrap();
        sqlx::query("INSERT INTO kb.visa_contexts(context_key,country_code,visa_family,citizenship_code)
            VALUES($1,'US','tourist','BY')").bind(&context).execute(&pg.pool).await.unwrap();
        sqlx::query("INSERT INTO pipeline.tenant_context_ownership(context_key,tenant_id) VALUES($1,$2)")
            .bind(&context).bind(tenant).execute(&pg.pool).await.unwrap();
        sqlx::query("INSERT INTO pipeline.operation_dag_business_runs_v1
            (run_id,tenant_id,context_key,plan_hash,parent_workflow_id,expires_at)
            VALUES($1,$2,$3,$4,$5,clock_timestamp()+interval '10 minutes')")
            .bind(run_id).bind(tenant).bind(&context).bind(run.plan.hash.as_str()).bind(&parent_id)
            .execute(&pool("vector_business")).await.unwrap();
        let limits=serde_json::json!({"max_admitted_source_bytes":65536,
            "max_effect_dispatches":1,"max_provider_requests":2,"currency_code":"USD","max_charge_minor_units":10}).to_string();
        let source_hash=operation_protocol::owner_content_hash(&source_bytes);
        let command_hash=operation_protocol::owner_content_hash(b"{}");
        let expected=serde_json::json!({"schema_revision":1,"plan_hash":run.plan.hash,
            "command_hashes":{"one_step":command_hash},"source_payload_hashes":{"source":source_hash}}).to_string();
        for (sql,role) in [
            ("INSERT INTO pipeline.operation_dag_one_step_principal_policies_v1
              (role_name,context_key,tenant_id,principal_id,policy_id,max_limits)
              VALUES($1::name,$2,$3,'ci-user','ci-vector',$4::jsonb)","vector_approver"),
            ("INSERT INTO pipeline.operation_dag_one_step_start_principals_v1
              (role_name,context_key,tenant_id,principal_id,policy_id,max_limits)
              VALUES($1::name,$2,$3,'ci-user','ci-vector',$4::jsonb)","vector_starter"),
        ] {sqlx::query(sql).bind(role).bind(&context).bind(tenant).bind(&limits).execute(&pg.pool).await.unwrap();}
        let request=Uuid::new_v4();
        let authorization=Uuid::new_v4();
        for (sql,role) in [
            ("INSERT INTO pipeline.operation_dag_one_step_request_approvals_v1
              (authorization_event_id,request_id,run_id,tenant_id,principal_id,policy_id,context_key,
               operation_id,operation_revision,parent_workflow_id,plan_hash,expected_start,limits,expires_at)
              VALUES($1,$2,$3,$4,'ci-user','ci-vector',$5,$6,1,$7,$8,$9::jsonb,$10::jsonb,clock_timestamp()+interval '5 minutes')","vector_approver"),
            ("INSERT INTO pipeline.operation_dag_one_step_request_grants_v1
              (authorization_event_id,request_id,run_id,tenant_id,principal_id,policy_id,context_key,
               operation_id,operation_revision,parent_workflow_id,plan_hash,expected_start,limits,expires_at)
              VALUES($1,$2,$3,$4,'ci-user','ci-vector',$5,$6,1,$7,$8,$9::jsonb,$10::jsonb,clock_timestamp()+interval '4 minutes')","vector_grant"),
        ] {sqlx::query(sql).bind(authorization).bind(request).bind(run_id).bind(tenant)
                .bind(&context).bind(contract.reference.id.as_str()).bind(&parent_id).bind(run.plan.hash.as_str())
                .bind(&expected).bind(&limits).execute(&pool(role)).await.unwrap();}
        let nonce=Uuid::new_v4();
        let starter=pool("vector_starter");
        let reserve=||sqlx::query_scalar::<_,bool>(
            "SELECT pipeline.reserve_operation_dag_one_step_request_v1($1,$2,$3,'ci-user','ci-vector',$4,$5,$6)")
            .bind(request).bind(run_id).bind(tenant).bind(&context).bind(run.plan.hash.as_str()).bind(nonce)
            .fetch_one(&starter);
        assert!(!reserve().await.unwrap(),"no vector Start before independent tariff");
        sqlx::query("INSERT INTO pipeline.knowledge_vector_admissions_v1
            (grant_id,run_id,tenant_id,instance_id,artifact_id,source_hash,command_hash,source_bytes,
             collection,embedding_model,rerank_model,text_count,embedding_token_limit,rerank_token_limit,
             embedding_rate,rerank_rate,max_cost,expires_at)
             VALUES($1,$2,$3,'one_step','source',$4,$5,$6,$7,$8,$9,1,$10,$11,$12,$13,$14,
                 clock_timestamp()+interval '3 minutes')")
            .bind(request).bind(run_id).bind(tenant).bind(&source_hash).bind(&command_hash).bind(&source_bytes)
            .bind(&config.collection).bind(&config.embedding_model).bind(&config.rerank_model)
            .bind(config.embedding_limit).bind(config.rerank_limit).bind(config.embedding_rate)
            .bind(config.rerank_rate).bind(config.max_cost).execute(&pool("vector_tariff")).await.unwrap();
        assert!(reserve().await.unwrap());
        assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.mark_operation_dag_one_step_start_unknown_v1($1,$2)")
            .bind(request).bind(nonce).fetch_one(&starter).await.unwrap());
        Some((request,nonce,context,starter,pool("vector_governance")))
    } else {None};
    let parent=client.start_workflow(UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
        RawValue::from_value(&run,&PayloadConverter::serde_json()),
        WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2,parent_id.clone()).build())
        .await.unwrap();
    let parent_run=parent.describe(temporalio_client::WorkflowDescribeOptions::builder().build())
        .await.unwrap().run_id().to_owned();
    if let Some((request,nonce,context,starter,governance))=&grant {
        let events=parent.fetch_history(WorkflowFetchHistoryOptions::builder().build()).into_events().await.unwrap();
        let starts=events.iter().filter_map(|event|match &event.attributes {
            Some(Attributes::WorkflowExecutionStartedEventAttributes(a))=>Some(a),_=>None,
        }).collect::<Vec<_>>();
        assert_eq!(starts.len(),1);
        let payloads=&starts[0].input.as_ref().unwrap().payloads;
        assert_eq!(payloads.len(),1);
        let bytes=&payloads[0].data;
        assert_eq!(*bytes,serde_json::to_vec(&run).unwrap());
        let sha:String=sqlx::query_scalar("SELECT encode(public.digest($1::bytea,'sha256'),'hex')")
            .bind(bytes).fetch_one(&pg.pool).await.unwrap();
        sqlx::query("INSERT INTO pipeline.operation_dag_run_governance_v2
            (canonical_run_id,tenant_id,context_key,parent_workflow_id,parent_workflow_run_id,
             parent_workflow_type,parent_task_queue,plan_hash,parent_start_sha256,expires_at)
             VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,clock_timestamp()+interval '2 minutes')")
            .bind(run_id).bind(&scope.tenant_id).bind(context).bind(&parent_id).bind(&parent_run)
            .bind(OPERATION_DAG_PARENT_TYPE_V2).bind(OPERATION_DAG_PARENT_QUEUE_V2)
            .bind(run.plan.hash.as_str()).bind(&sha).execute(governance).await.unwrap();
        assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.confirm_operation_dag_one_step_start_v1($1,$2,$3,$4)")
            .bind(request).bind(nonce).bind(&parent_run).bind(&sha).fetch_one(starter).await.unwrap());
    }
    let completed=timeout(Duration::from_secs(if paid.is_some(){240}else{90}),
        parent.get_result(WorkflowGetResultOptions::default()))
        .await.expect("native vector operation did not terminate; do not retry an uncertain paid run");
    if paid.is_none(){assert!(completed.is_err(),"vector operation without credential must fail");}
    let events=parent.fetch_history(WorkflowFetchHistoryOptions::builder().build())
        .into_events().await.unwrap();
    assert_eq!(events.iter().filter(|e| matches!(&e.attributes,
        Some(Attributes::ChildWorkflowExecutionCompletedEventAttributes(_)))).count(),
        if paid.is_some(){2}else{1},"real owner ValidateOnly must succeed");
    assert_eq!(events.iter().filter(|e| matches!(&e.attributes,
        Some(Attributes::ChildWorkflowExecutionFailedEventAttributes(_)))).count(),
        if paid.is_some(){0}else{1},"real operation Child outcome");
    let children=events.iter().filter_map(|e| {
        let Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(a))=&e.attributes
            else {return None;};
        a.workflow_execution.as_ref().map(|x| x.workflow_id.clone())
    }).collect::<Vec<_>>();
    assert_eq!(children.len(),2);
    let validation_history=gate_a_validation_history(&client,&run,&parent_run,&children[0]).await;
    let child=client.get_workflow_handle::<UntypedWorkflow>(children[1].clone());
    let history=child.fetch_history(WorkflowFetchHistoryOptions::builder().build())
        .to_json().await.unwrap();
    assert_eq!(scheduled_temporal_activities(&history),
        vec!["search_knowledge_vector_owner_v1".to_string()]);
    if let (Some(config),Some(transport))=(&admitted,paid) {
        use truth_domain::vector_candidates_contract::{CandidateMatchesV1,CandidateRankingV1};
        let receipt:operation_protocol::OperationDagReceiptV1=completed
            .expect("authorized vector search failed; do not resubmit").to_value(&PayloadConverter::serde_json());
        let output=&receipt.artifacts[&"result".into()];
        let matches:CandidateMatchesV1=serde_json::from_slice(&output.payload).unwrap();
        matches.validate_for(&input).unwrap();
        assert_eq!(matches.collection,config.collection);
        assert_eq!(matches.embedding_model,config.embedding_model);
        assert_eq!(matches.groups[0].ranking,CandidateRankingV1::Reranked);
        assert!(matches.groups[0].candidates.iter().any(|hit|hit.canonical_key==transport.expected_key),
            "expected fixture candidate missing");
        let request=grant.as_ref().unwrap().0;
        let row:(Vec<u8>,String,Vec<i64>,Vec<i64>,i64,String,String,String)=sqlx::query_as(
            "SELECT r.result_bytes,r.result_sha256,r.embedding_call_tokens,r.rerank_call_tokens,
                    r.actual_cost,t.dispatch_key,t.parent_run,t.child_run FROM pipeline.knowledge_vector_receipts_v1 r
              JOIN pipeline.knowledge_vector_attempts_v1 t USING(grant_id) WHERE r.grant_id=$1")
            .bind(request).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(row.0,output.payload);
        assert_eq!(row.2.len(),1);assert_eq!(row.3.len(),1);
        assert!((1..=config.max_cost).contains(&row.4));
        let owner=&receipt.owner_results[&"one_step".into()];
        assert_eq!(row.5,owner.dispatch_execution_key);
        assert_eq!(row.6,parent_run);
        assert_eq!(row.7,child.describe(temporalio_client::WorkflowDescribeOptions::builder().build())
            .await.unwrap().run_id());
        let wire:serde_json::Value=serde_json::from_slice(&owner.receipt_bytes).unwrap();
        assert_eq!(wire["grant_id"],request.to_string());
        assert_eq!(wire["result_sha256"],row.1);
        assert_eq!(wire["calculated_cost_usd_micros"],row.4);
        gate_a_pg_child_readback(&client,&contract.reference,&receipt).await;
    } else if admitted.is_some() {
        let history_text=std::str::from_utf8(&history).unwrap();
        assert_owner_failure_code(&history,"knowledge.vector_search.transport_unavailable");
        gate_a_pg_evidence(&contract.reference,"typed_owner_diagnostic_readback");
        assert!(!history_text.contains("knowledge.vector_search.admission_denied"));
        assert!(!history_text.contains("knowledge.vector_search.admission_mismatch"));
        assert!(!history_text.contains("knowledge.vector_search.history_unverified"));
        assert!(!history_text.contains("knowledge.vector_search.outcome_unknown"));
    } else {
    let history_text=std::str::from_utf8(&history).unwrap();
    assert!(history_text.contains("knowledge.vector_search.admission_or_read_pending")
        || history_text.contains("knowledge.vector_search.admission_denied"),
        "expected the restricted PostgreSQL admission boundary to deny the native Activity");
    assert!(!history_text.contains("knowledge.vector_search.outcome_unknown"),
        "denial must occur before transport preparation");
    for sql in [
        "SELECT count(*) FROM pipeline.knowledge_vector_admissions_v1",
        "SELECT count(*) FROM pipeline.knowledge_vector_attempts_v1",
        "SELECT count(*) FROM pipeline.knowledge_vector_receipts_v1",
    ] {
        let count:i64=sqlx::query_scalar(sql).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(count,0,"unadmitted run cannot create paid-effect state");
    }
    }
    if let Some((request,_,_,_,_))=&grant {
        let (state,attempts,receipts):(String,i64,i64)=sqlx::query_as(
            "SELECT state,(SELECT count(*) FROM pipeline.knowledge_vector_attempts_v1 WHERE grant_id=$1),
              (SELECT count(*) FROM pipeline.knowledge_vector_receipts_v1 WHERE grant_id=$1)
             FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE request_id=$1")
            .bind(request).fetch_one(&pg.pool).await.unwrap();
        let count=if paid.is_some(){1_i64}else{0_i64};
        assert_eq!((state.as_str(),attempts,receipts),("start_confirmed",count,count));
    }
    for history in [validation_history,history] {
    fs::write(&files.history,history).unwrap();
    let replay=Command::new(&worker_bin).arg("--replay-history").arg(&files.history)
        .env_remove("KNOWLEDGE_VECTOR_DATABASE_URL").env_remove("KNOWLEDGE_VECTOR_VOYAGE_API_KEY")
        .env("TEMPORAL_URL","http://127.0.0.1:1").output().unwrap();
    assert!(replay.status.success(),"native knowledge vector SDK replay failed: {}",
        String::from_utf8_lossy(&replay.stderr));
    assert!(String::from_utf8_lossy(&replay.stdout).contains("CI_TEMPORAL_KNOWLEDGE_VECTOR_OWNER_REPLAY=PASS"));
    }
    gate_a_pg_evidence(&contract.reference,"validate_only_readback_and_replay");
    if paid.is_some(){
        gate_a_pg_evidence(&contract.reference,"real_paid_vector_sql_child_both_replays");
    }else if admitted.is_some(){
        gate_a_pg_evidence(&contract.reference,"admitted_vector_transport_refused_no_send_both_replays");
    }else{
        gate_a_pg_evidence(&contract.reference,"unadmitted_no_effect_execution_replay");
        eprintln!("CI_TEMPORAL_KNOWLEDGE_VECTOR_NO_ADMISSION=PASS");
    }
}
