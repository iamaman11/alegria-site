// Real independent Temporal vector owner: valid typed input must reach
// restricted PostgreSQL admission and fail before any provider send.
#[tokio::test]
#[serial]
async fn pg_v3_knowledge_vector_native_owner_denies_unadmitted_start() {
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
    assert_eq!(document["entries"].as_array().unwrap().len(), 1);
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
    let input = CandidateQueryV1 {texts:vec!["passport".into(),"fee".into()]};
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
            payload:source_bytes,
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
    let _owner=ChildGuard {child:Command::new(&worker_bin)
        .env("ALEGRIA_ENABLE_KNOWLEDGE_VECTOR_OWNER_V1","true")
        .env("KNOWLEDGE_VECTOR_DATABASE_URL",&owner_dsn)
        // Non-secret unusable credential, and no reachable Qdrant.
        // The native Activity must stop at SQL admission, before networking.
        .env("KNOWLEDGE_VECTOR_VOYAGE_API_KEY","ci-not-a-valid-key")
        .env("KNOWLEDGE_VECTOR_QDRANT_URL","http://127.0.0.1:1")
        .env("KNOWLEDGE_VECTOR_COLLECTION","fixture-collection")
        .env("KNOWLEDGE_VECTOR_EMBEDDING_MODEL","fixture-embedding")
        .env("KNOWLEDGE_VECTOR_EMBEDDING_TOKEN_LIMIT","100")
        .env("KNOWLEDGE_VECTOR_EMBEDDING_RATE","100000")
        .env("KNOWLEDGE_VECTOR_RERANK_MODEL","fixture-rerank")
        .env("KNOWLEDGE_VECTOR_RERANK_TOKEN_LIMIT","200")
        .env("KNOWLEDGE_VECTOR_RERANK_RATE","200000")
        .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH",&files.catalog)
        .env("WORKER_BUILD_ID",&build)
        .env("TEMPORAL_URL",&temporal.temporal_url).env("TEMPORAL_NAMESPACE",&temporal.namespace)
        .env_remove("DATABASE_URL").spawn().unwrap()};
    let client=connect_client(&temporal.temporal_url,format!("ci-vector-search-{marker}"),&temporal.namespace)
        .await.unwrap();
    let parent=client.start_workflow(UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
        RawValue::from_value(&run,&PayloadConverter::serde_json()),
        WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2,
            operation_dag_parent_workflow_id_v2(&scope.run_id)).build())
        .await.unwrap();
    let failed=timeout(Duration::from_secs(90),parent.get_result(WorkflowGetResultOptions::default()))
        .await.expect("unadmitted vector operation did not terminate");
    assert!(failed.is_err(),"unadmitted vector operation must fail");
    let events=parent.fetch_history(WorkflowFetchHistoryOptions::builder().build())
        .into_events().await.unwrap();
    assert_eq!(events.iter().filter(|e| matches!(&e.attributes,
        Some(Attributes::ChildWorkflowExecutionCompletedEventAttributes(_)))).count(),1,
        "real owner ValidateOnly must succeed");
    assert_eq!(events.iter().filter(|e| matches!(&e.attributes,
        Some(Attributes::ChildWorkflowExecutionFailedEventAttributes(_)))).count(),1,
        "real operation Child must fail");
    let children=events.iter().filter_map(|e| {
        let Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(a))=&e.attributes
            else {return None;};
        a.workflow_execution.as_ref().map(|x| x.workflow_id.clone())
    }).collect::<Vec<_>>();
    assert_eq!(children.len(),2);
    let child=client.get_workflow_handle::<UntypedWorkflow>(children[1].clone());
    let history=child.fetch_history(WorkflowFetchHistoryOptions::builder().build())
        .to_json().await.unwrap();
    assert_eq!(scheduled_temporal_activities(&history),
        vec!["search_knowledge_vector_owner_v1".to_string()]);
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
    fs::write(&files.history,history).unwrap();
    let replay=Command::new(&worker_bin).arg("--replay-history").arg(&files.history)
        .env_remove("KNOWLEDGE_VECTOR_DATABASE_URL").env_remove("KNOWLEDGE_VECTOR_VOYAGE_API_KEY")
        .env("TEMPORAL_URL","http://127.0.0.1:1").output().unwrap();
    assert!(replay.status.success(),"native knowledge vector SDK replay failed: {}",
        String::from_utf8_lossy(&replay.stderr));
    assert!(String::from_utf8_lossy(&replay.stdout).contains("CI_TEMPORAL_KNOWLEDGE_VECTOR_OWNER_REPLAY=PASS"));
    gate_a_pg_evidence(&contract.reference, "unadmitted_no_effect_execution_replay");
    eprintln!("CI_TEMPORAL_KNOWLEDGE_VECTOR_NO_ADMISSION=PASS");
}
