// Real Temporal Web owner denial and offline SDK replay. Both actions are
// independent one-node runs. No provider, DNS or public HTTP success is faked.
#[tokio::test]
#[serial]
async fn pg_v3_native_web_owner_denies_both_unadmitted_starts() {
    use operation_protocol::{
        operation_dag_parent_workflow_id_v2, AdmittedArtifactV1, ArtifactBinding,
        ContractCatalog, ExecutionPlan, ExternalArtifact, Operation, OperationDagRunV6,
        OperationNode, OwnerCommandWireV1, PinnedOwnerRouteV1, PlanHash, RunScope,
        OPERATION_DAG_PARENT_QUEUE_V2, OPERATION_DAG_PARENT_TYPE_V2,
        OPERATION_DAG_RUN_SCHEMA_REVISION_V6, PLAN_SCHEMA_REVISION,
    };
    use std::collections::{BTreeMap, BTreeSet};
    use temporalio_common::data_converters::{PayloadConverter, RawValue};
    use web_fetch_contracts::operation_owner_schema_json::web_owner_schemas;
    use web_fetch_contracts::site_crawl::{SiteCrawlRequestV1, WebSiteCrawlV1};
    use web_fetch_contracts::{WebFetchRequestV1, WebPublicPageFetchV1};

    assert_eq!(env::var("GITHUB_ACTIONS").as_deref(), Ok("true"));
    assert_eq!(env::var("ALEGRIA_CI_ROOT_CATALOG_INSTALL_OK").as_deref(), Ok("true"));
    let build = env::var("GITHUB_SHA").expect("exact-source CI binary");
    let worker_bin = PathBuf::from(env::var_os("INTEGRATION_WEB_OWNER_BIN")
        .expect("exact-source Web owner binary"));
    let parent_bin = PathBuf::from(env::var_os("INTEGRATION_EFFECT_DAG_WORKER_BIN").unwrap());
    let export = Command::new(&worker_bin).arg("--export-trusted-catalog-v3")
        .env("WORKER_BUILD_ID",&build).output().unwrap();
    assert!(export.status.success(),"Web owner catalog export failed");
    let document:serde_json::Value=serde_json::from_slice(&export.stdout).unwrap();
    let entries=document["entries"].as_array().unwrap();
    assert_eq!(entries.len(),2);
    let schemas=web_owner_schemas().unwrap();
    let contracts=[WebPublicPageFetchV1::contract(),WebSiteCrawlV1::contract()];
    let mut routes=BTreeMap::new();
    for contract in &contracts {
        let entry=entries.iter().find(|e|e["contract"]==serde_json::to_value(contract).unwrap()).unwrap();
        assert_eq!(entry["owner_schema"],serde_json::to_value(&schemas[&contract.reference]).unwrap());
        let route:PinnedOwnerRouteV1=serde_json::from_value(entry["route"].clone()).unwrap();
        assert_eq!(route.build_id,build);
        routes.insert(contract.reference.clone(),route);
    }

    let pg=PostgresHarness::start().await.unwrap();
    for migration in [
        include_str!("../../../../../db/migrations/20261125_0017_qdrant_mixed_owner_v2.sql"),
        include_str!("../../../../../db/migrations/20261125_0018_pg_generic_owner_v1.sql"),
        include_str!("../../../../../db/migrations/20261125_0019_qdrant_generic_owner_v3.sql"),
        include_str!("../../../../../db/migrations/20261125_0020_operation_dag_run_governance_v1.sql"),
        include_str!("../../../../../db/migrations/20261125_0021_pg_vector_projection_v1.sql"),
        include_str!("../../../../../db/migrations/20261125_0022_pg_owner_v2_admission.sql"),
        include_str!("../../../../../db/migrations/20261127_0002_operation_dag_external_source_attestation_v1.sql"),
        include_str!("../../../../../db/migrations/20261127_0003_operation_dag_one_step_request_grants_v1.sql"),
        include_str!("../../../../../db/migrations/20261203_0011_web_owner_effect_fence.sql"),
    ] {
        sqlx::raw_sql(migration).execute(&pg.pool).await.unwrap();
    }
    let marker=Uuid::new_v4().simple().to_string();
    let tenant=format!("web-tenant-{marker}");
    let role=format!("web_owner_{marker}");
    let password="disposable_native_web_owner";
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE ROLE {role} LOGIN NOINHERIT PASSWORD '{password}';
         GRANT USAGE ON SCHEMA pipeline TO {role};
         GRANT EXECUTE ON FUNCTION
           pipeline.begin_web_owner_effect_v1(uuid,text,text,text,text,text,text,bytea,bytea),
           pipeline.confirm_web_owner_effect_v1(text,uuid,bytea)
         TO {role};"
    ))).execute(&pg.pool).await.unwrap();
    sqlx::query("INSERT INTO pipeline.tenant_role_ownership(role_name,tenant_id) VALUES ($1::name,$2)")
        .bind(&role).bind(&tenant).execute(&pg.pool).await.unwrap();
    let owner_dsn=pg.database_url.replacen("postgres://postgres:postgres_password@",
        &format!("postgres://{role}:{password}@"),1);

    struct WebFiles {catalog:PathBuf,source:PathBuf,history:PathBuf,archive:PathBuf}
    impl Drop for WebFiles {
        fn drop(&mut self) {
            let _=Command::new("sudo").args(["rm","-f","--"]).arg(&self.catalog).status();
            for path in [&self.source,&self.history] { let _=fs::remove_file(path); }
            let _=fs::remove_dir_all(&self.archive);
        }
    }
    let files=WebFiles {
        catalog:PathBuf::from(format!("/etc/alegria/ci-web-{marker}.json")),
        source:env::temp_dir().join(format!("ci-web-{marker}.json")),
        history:env::temp_dir().join(format!("ci-web-{marker}.history")),
        archive:env::temp_dir().join(format!("ci-web-{marker}.archive")),
    };
    let mut builder=fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(&files.archive).unwrap();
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
        .env("ALEGRIA_ENABLE_WEB_OWNER_V1","true")
        .env("WEB_OWNER_DATABASE_URL",&owner_dsn)
        .env("WEB_OWNER_ARCHIVE_ROOT",&files.archive)
        .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH",&files.catalog)
        .env("WORKER_BUILD_ID",&build)
        .env("TEMPORAL_URL",&temporal.temporal_url).env("TEMPORAL_NAMESPACE",&temporal.namespace)
        .env_remove("DATABASE_URL").spawn().unwrap()};
    let client=connect_client(&temporal.temporal_url,format!("ci-web-{marker}"),&temporal.namespace)
        .await.unwrap();

    let page=WebFetchRequestV1 {
        tenant_id:tenant.clone(),source_url:"https://example.org/".into(),
        allowed_hosts:BTreeSet::from(["example.org".into()]),
        max_response_bytes:1024,max_redirects:1,timeout_seconds:5,
    };
    let payloads=[
        serde_json::to_vec(&page).unwrap(),
        serde_json::to_vec(&SiteCrawlRequestV1 {
            seed:page,max_pages:2,max_depth:1,max_total_bytes:2048,max_total_seconds:10,
        }).unwrap(),
    ];
    for (contract,source_bytes) in contracts.into_iter().zip(payloads) {
        let scope=RunScope {tenant_id:tenant.clone(),run_id:Uuid::new_v4().to_string()};
        let input=contract.inputs.keys().next().unwrap().clone();
        let output=contract.outputs.keys().next().unwrap().clone();
        let mut catalog=ContractCatalog::default();
        catalog.register_contract(contract.clone()).unwrap();
        let source=ExternalArtifact {
            schema:contract.inputs[&input].clone(),scope:scope.clone(),
            provenance:"ci:unadmitted-web-request".into(),
        };
        let plan=ExecutionPlan {
            schema_revision:PLAN_SCHEMA_REVISION,scope:scope.clone(),
            allowed_effects:contract.effects.clone(),
            external_artifacts:BTreeMap::from([("source".into(),source.clone())]),
            pinned_contracts:Vec::new(),
            nodes:vec![OperationNode {
                instance:"one_step".into(),operation:contract.reference.clone(),
                inputs:BTreeMap::from([(input,ArtifactBinding::External{artifact:"source".into()})]),
                outputs:BTreeMap::from([(output,"result".into())]),
                after:BTreeSet::new(),permitted_effects:contract.effects.clone(),
            }],
            hash:PlanHash(String::new()),
        }.seal(&catalog).unwrap();
        let run=OperationDagRunV6 {
            schema_revision:OPERATION_DAG_RUN_SCHEMA_REVISION_V6,plan,
            admitted:BTreeMap::from([("source".into(),AdmittedArtifactV1{
                schema:source.schema,scope:scope.clone(),provenance:source.provenance,
                payload:source_bytes,
            })]),
            owner_commands:BTreeMap::from([("one_step".into(),OwnerCommandWireV1{
                operation:contract.reference.clone(),owner:contract.owner.clone(),
                contract_hash:contract.fingerprint().unwrap(),command_bytes:b"{}".to_vec(),
            })]),
            pinned_routes:vec![routes[&contract.reference].clone()],
        };
        let parent=client.start_workflow(UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
            RawValue::from_value(&run,&PayloadConverter::serde_json()),
            WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2,
                operation_dag_parent_workflow_id_v2(&scope.run_id)).build())
            .await.unwrap();
        let failed=timeout(Duration::from_secs(90),parent.get_result(WorkflowGetResultOptions::default()))
            .await.expect("unadmitted Web operation did not terminate");
        assert!(failed.is_err(),"unadmitted Web operation must fail");
        let events=parent.fetch_history(WorkflowFetchHistoryOptions::builder().build())
            .into_events().await.unwrap();
        assert_eq!(events.iter().filter(|e|matches!(&e.attributes,
            Some(Attributes::ChildWorkflowExecutionCompletedEventAttributes(_)))).count(),1,
            "real Web ValidateOnly must succeed");
        assert_eq!(events.iter().filter(|e|matches!(&e.attributes,
            Some(Attributes::ChildWorkflowExecutionFailedEventAttributes(_)))).count(),1,
            "real Web operation Child must fail");
        let children=events.iter().filter_map(|e|{
            let Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(a))=&e.attributes
                else {return None;};
            a.workflow_execution.as_ref().map(|x|x.workflow_id.clone())
        }).collect::<Vec<_>>();
        assert_eq!(children.len(),2);
        let child=client.get_workflow_handle::<UntypedWorkflow>(children[1].clone());
        let history=child.fetch_history(WorkflowFetchHistoryOptions::builder().build())
            .to_json().await.unwrap();
        assert_eq!(scheduled_temporal_activities(&history),vec!["execute_web_owner_v1".to_string()]);
        let history_text=std::str::from_utf8(&history).unwrap();
        assert!(history_text.contains("web.owner.governance_or_read_pending")
            || history_text.contains("web.owner.admission_denied"),
            "expected missing independent PostgreSQL governance denial");
        assert!(!history_text.contains("web.owner.capture_or_archive_failed"));
        assert_eq!(fs::read_dir(&files.archive).unwrap().count(),0);
        fs::write(&files.history,history).unwrap();
        let replay=Command::new(&worker_bin).arg("--replay-history").arg(&files.history)
            .env_remove("WEB_OWNER_DATABASE_URL").env_remove("WEB_OWNER_ARCHIVE_ROOT")
            .env("TEMPORAL_URL","http://127.0.0.1:1").output().unwrap();
        assert!(replay.status.success(),"native Web SDK replay failed: {}",
            String::from_utf8_lossy(&replay.stderr));
        assert!(String::from_utf8_lossy(&replay.stdout).contains("CI_TEMPORAL_WEB_OWNER_REPLAY=PASS"));
    }
    for sql in [
        "SELECT count(*) FROM pipeline.web_owner_attempts_v1",
        "SELECT count(*) FROM pipeline.web_owner_receipts_v1",
    ] {
        let count:i64=sqlx::query_scalar(sql).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(count,0,"unadmitted Web runs cannot create effect state");
    }
    eprintln!("CI_TEMPORAL_WEB_BOTH_OPERATIONS_NO_ADMISSION=PASS");
}
