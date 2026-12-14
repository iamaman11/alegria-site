// Real native Temporal ED-02 owner, independent of manual submission.
// This test is intentionally a fail-closed proof, NOT a provider success
// fixture. No paid grant, no provider credential and no endpoint override.
#[tokio::test]
#[serial]
async fn pg_v3_automatic_editorial_native_owner_denies_unadmitted_start() {
    use editorial_core::editorial_effect_contracts::{
        EditorialEffectScopeV1, EditorialProviderV1, GenerateEditorialDraft,
        GenerateEditorialDraftInputV1,
    };
    use editorial_core::operation_owner_schema_json::editorial_effect_owner_schemas;
    use editorial_core::owner_pure_operations::{
        AssembleEditorialDraft, EditorialAssemblyBriefV1, EditorialAssemblyInputV1,
        EditorialAssemblySectionV1, EditorialQualityPolicyV1, OwnerPureOperation,
    };
    use operation_protocol::{
        operation_dag_parent_workflow_id_v2, AdmittedArtifactV1, ArtifactBinding,
        ContractCatalog, ExecutionPlan, ExternalArtifact, Operation, OperationDagRunV6,
        OperationNode, OwnerCommandWireV1, PinnedOwnerRouteV1, PlanHash, RunScope,
        OPERATION_DAG_PARENT_QUEUE_V2, OPERATION_DAG_PARENT_TYPE_V2,
        OPERATION_DAG_RUN_SCHEMA_REVISION_V6, PLAN_SCHEMA_REVISION,
    };
    use std::collections::{BTreeMap, BTreeSet};
    use temporalio_client::WorkflowDescribeOptions;
    use temporalio_common::data_converters::{PayloadConverter, RawValue};

    assert_eq!(env::var("GITHUB_ACTIONS").as_deref(), Ok("true"));
    assert_eq!(env::var("ALEGRIA_CI_ROOT_CATALOG_INSTALL_OK").as_deref(), Ok("true"));
    let build = env::var("GITHUB_SHA").expect("exact-source CI binary");
    let worker_bin = PathBuf::from(
        env::var_os("INTEGRATION_EDITORIAL_PROVIDER_OWNER_BIN")
            .expect("exact-source editorial provider owner binary"),
    );
    let parent_bin = PathBuf::from(env::var_os("INTEGRATION_EFFECT_DAG_WORKER_BIN").unwrap());
    let export = Command::new(&worker_bin)
        .arg("--export-trusted-catalog-v3")
        .env("WORKER_BUILD_ID", &build)
        .output().unwrap();
    assert!(export.status.success(), "automatic owner catalog export failed");
    let document: serde_json::Value = serde_json::from_slice(&export.stdout).unwrap();
    let contract = GenerateEditorialDraft::contract();
    let schemas = editorial_effect_owner_schemas().unwrap();
    assert_eq!(document["entries"].as_array().unwrap().len(), 1);
    let entry = &document["entries"][0];
    assert_eq!(entry["contract"], serde_json::to_value(&contract).unwrap());
    assert_eq!(entry["owner_schema"], serde_json::to_value(&schemas[&contract.reference]).unwrap());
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
    ] {
        sqlx::raw_sql(migration).execute(&pg.pool).await.unwrap();
    }
    let marker = Uuid::new_v4().simple().to_string();
    let tenant = format!("ed-auto-tenant-{marker}");
    let role = format!("ed_auto_owner_{marker}");
    let password = "disposable_native_editorial_owner";
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE ROLE {role} LOGIN NOINHERIT PASSWORD '{password}';
         GRANT USAGE ON SCHEMA pipeline TO {role};
         GRANT EXECUTE ON FUNCTION
           pipeline.begin_editorial_generation_v1(uuid,text,text,text,bytea,bytea,bytea,text,text,text),
           pipeline.confirm_editorial_generation_v1(uuid,uuid,text,bytea,bytea,bigint,integer,bigint),
           pipeline.read_editorial_generation_admission_v1(uuid,text,bytea,bytea),
           pipeline.read_editorial_generation_receipt_v1(uuid,text,text,text)
         TO {role};"
    ))).execute(&pg.pool).await.unwrap();
    sqlx::query("INSERT INTO pipeline.tenant_role_ownership(role_name,tenant_id) VALUES ($1::name,$2)")
        .bind(&role).bind(&tenant).execute(&pg.pool).await.unwrap();
    let owner_dsn = pg.database_url.replacen(
        "postgres://postgres:postgres_password@",
        &format!("postgres://{role}:{password}@"), 1,
    );

    // A caller can supply a perfectly valid independent typed request.
    // The fact-like content is only a disposable unadmitted fixture.
    let scope = RunScope {tenant_id:tenant,run_id:Uuid::new_v4().to_string()};
    let support = serde_json::from_value(serde_json::json!({
        "support_ref":"fixture-rule","role_type":"timeline_item",
        "freshness_class":"fresh","fragment_text":"The decision normally takes 15 days.",
        "source_url":"https://example.test/official"
    })).unwrap();
    let assembly = AssembleEditorialDraft::evaluate(&EditorialAssemblyInputV1 {
        policy:EditorialQualityPolicyV1::ExistingTypedEditorial,
        brief:EditorialAssemblyBriefV1 {
            page_node_key:"test-page".into(), title:"Processing time".into(), locale:"ru".into(),
            target_audience:"Applicants".into(), expertise_goal:"Explain official timing".into(),
            sections:vec![EditorialAssemblySectionV1 {
                role:"timing".into(),heading:"Timing".into(),required:true,
            }],
            required_link_targets:Vec::new(),
        },
        support:vec![support],
    }).unwrap();
    let input = GenerateEditorialDraftInputV1 {
        scope:EditorialEffectScopeV1 {tenant_id:scope.tenant_id.clone(),run_id:scope.run_id.clone()},
        request_id:Uuid::new_v4().to_string(),
        truth_snapshot_ref:format!("editorial-evidence-v1:{}","a".repeat(64)),
        assembly,provider:EditorialProviderV1::Openai,model:"unadmitted-fixture-model".into(),
        max_output_tokens:1000,max_cost_usd_micros:10_000,
    };
    // Verify domain preparation succeeds; failure must come from the owner
    // authority boundary, not from an invalid fixture or missing worker.
    editorial_core::generation::PreparedEditorialGeneration::prepare(input.clone(), &scope).unwrap();
    let source_bytes = serde_json::to_vec(&input).unwrap();
    let mut catalog = ContractCatalog::default();
    catalog.register_contract(contract.clone()).unwrap();
    let source = ExternalArtifact {
        schema:contract.inputs[&"input".into()].clone(),scope:scope.clone(),
        provenance:"ci:unadmitted-typed-editorial-request".into(),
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
        catalog:PathBuf::from(format!("/etc/alegria/ci-ed-auto-{marker}.json")),
        source:env::temp_dir().join(format!("ci-ed-auto-{marker}.json")),
        history:env::temp_dir().join(format!("ci-ed-auto-{marker}.history")),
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
        .env("ALEGRIA_ENABLE_EDITORIAL_PROVIDER_OWNER_V1","true")
        .env("EDITORIAL_PROVIDER_DATABASE_URL",&owner_dsn)
        // Even a regression in the SQL fence cannot prepare a POST with an
        // empty bearer. The expected History must prove the earlier SQL denial.
        .env("EDITORIAL_PROVIDER_OPENAI_API_KEY","")
        .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH",&files.catalog)
        .env("WORKER_BUILD_ID",&build)
        .env("TEMPORAL_URL",&temporal.temporal_url).env("TEMPORAL_NAMESPACE",&temporal.namespace)
        .env_remove("DATABASE_URL").spawn().unwrap()};
    let client=connect_client(&temporal.temporal_url,format!("ci-ed-auto-{marker}"),&temporal.namespace)
        .await.unwrap();
    let parent=client.start_workflow(UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
        RawValue::from_value(&run,&PayloadConverter::serde_json()),
        WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2,
            operation_dag_parent_workflow_id_v2(&scope.run_id)).build())
        .await.unwrap();
    let parent_run=parent.describe(WorkflowDescribeOptions::builder().build()).await.unwrap().run_id().to_owned();
    let failed=timeout(Duration::from_secs(90),parent.get_result(WorkflowGetResultOptions::default()))
        .await.expect("unadmitted editorial operation did not terminate");
    assert!(failed.is_err(),"unadmitted editorial operation must fail");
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
        vec!["generate_editorial_owner_v1".to_string()]);
    let history_text=std::str::from_utf8(&history).unwrap();
    let diagnostic=owner_failure_diagnostic(&history).expect("canonical editorial generation refusal");
    assert!(matches!(diagnostic.code.as_str(),
        "editorial.generation.admission_or_read_pending"|"editorial.generation.admission_denied"),
        "expected the restricted PostgreSQL admission boundary to deny the native Activity: {diagnostic:?}");
    assert_eq!(diagnostic.item_index,None);
    assert!(!history_text.contains("editorial.generation.transport_unavailable"),
        "denial must occur before transport preparation");
    for sql in [
        "SELECT count(*) FROM pipeline.editorial_generation_admissions_v1",
        "SELECT count(*) FROM pipeline.editorial_generation_attempts_v1",
        "SELECT count(*) FROM pipeline.editorial_generation_receipts_v1",
    ] {
        let count:i64=sqlx::query_scalar(sql).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(count,0,"unadmitted run cannot create paid-effect state");
    }
    let validation_history=gate_a_validation_history(&client,&run,&parent_run,&children[0]).await;
    for history in [validation_history,history] {
        fs::write(&files.history,history).unwrap();
        let replay=Command::new(&worker_bin).arg("--replay-history").arg(&files.history)
            .env_remove("EDITORIAL_PROVIDER_DATABASE_URL").env_remove("EDITORIAL_PROVIDER_OPENAI_API_KEY")
            .env("TEMPORAL_URL","http://127.0.0.1:1").output().unwrap();
        assert!(replay.status.success(),"native automatic editorial SDK replay failed: {}",
            String::from_utf8_lossy(&replay.stderr));
        assert!(String::from_utf8_lossy(&replay.stdout).contains("CI_TEMPORAL_EDITORIAL_PROVIDER_OWNER_REPLAY=PASS"));
    }
    gate_a_pg_evidence(&contract.reference,"validate_only_readback_and_replay");
    gate_a_pg_evidence(&contract.reference, "unadmitted_no_effect_execution_replay");
    gate_a_pg_evidence(&contract.reference,"typed_owner_diagnostic_readback");
    eprintln!("CI_TEMPORAL_EDITORIAL_PROVIDER_NO_ADMISSION=PASS");
}
