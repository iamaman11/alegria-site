// Real Temporal Web owner denial and offline SDK replay. Both actions are
// independent one-node runs. No provider, DNS or public HTTP success is faked.
#[cfg(unix)]
#[tokio::test]
#[serial]
async fn pg_v3_native_web_owner_denies_both_unadmitted_starts_and_fences_sql_receipts() {
    pg_v3_native_web_registration_fixture(false).await;
}

// Explicit live acceptance: an actual bounded public HTTPS request is
// required. The mandatory offline CI denial/transaction proof is unchanged.
// Run this test by name with --ignored on the provisioned CI runner.
#[cfg(unix)]
#[tokio::test]
#[serial]
#[ignore = "requires direct public HTTPS egress to example.org, www.iana.org and www.w3.org"]
async fn live_native_web_owner_capture_and_raw_registration() {
    pg_v3_native_web_registration_fixture(true).await;
}

#[cfg(unix)]
async fn pg_v3_native_web_registration_fixture(live_capture: bool) {
    use operation_protocol::{
        operation_dag_parent_workflow_id_v2, AdmittedArtifactV1, ArtifactBinding,
        ContractCatalog, ExecutionPlan, ExternalArtifact, Operation, OperationContract,
        OperationDagReceiptV1, OperationDagRunV6,
        OperationNode, OwnerCommandWireV1, PinnedOwnerRouteV1, PlanHash, RunScope,
        OPERATION_DAG_PARENT_QUEUE_V2, OPERATION_DAG_PARENT_TYPE_V2,
        OPERATION_DAG_RUN_SCHEMA_REVISION_V6, PLAN_SCHEMA_REVISION,
    };
    use source_section_contracts::raw_source_registration::{
        RawSourceCaptureV1, RawSourceRecordV1, RegisterRawSourceV1,
    };
    use std::collections::{BTreeMap, BTreeSet};
    use temporalio_common::data_converters::{PayloadConverter, RawValue};
    use web_fetch_contracts::operation_owner_schema_json::web_owner_schemas;
    use web_fetch_contracts::availability::{AvailabilityObservationV1, AvailabilityRequestV1, AvailabilityStatusV1, ObserveAvailabilityV1};
    use web_fetch_contracts::site_crawl::{SiteCrawlRequestV1, SiteCrawlResultV1, WebSiteCrawlV1,WebSiteCrawlV2,SiteCrawlRequestV2,SiteCrawlInventoryResultV2};
    use temporalio_client::WorkflowDescribeOptions;
    use web_fetch_contracts::{WebFetchRequestV1, WebPageSnapshotV1, WebPdfSnapshotV1, WebPublicPageFetchV1, WebPublicPdfFetchV1};

    assert_eq!(env::var("GITHUB_ACTIONS").as_deref(), Ok("true"));
    assert_eq!(env::var("ALEGRIA_CI_ROOT_CATALOG_INSTALL_OK").as_deref(), Ok("true"));
    let build = env::var("GITHUB_SHA").expect("exact-source CI binary");
    let worker_bin = PathBuf::from(env::var_os("INTEGRATION_WEB_OWNER_BIN")
        .expect("exact-source Web owner binary"));
    let parent_bin = PathBuf::from(env::var_os("INTEGRATION_EFFECT_DAG_WORKER_BIN").unwrap());
    let export = Command::new(&worker_bin).arg("--export-trusted-catalog-v3")
        .env("WORKER_BUILD_ID",&build).output().unwrap();
    assert!(export.status.success(),"Web owner catalog export failed");
    let mut document:serde_json::Value=serde_json::from_slice(&export.stdout).unwrap();
    let entries=document["entries"].as_array().unwrap();
    assert_eq!(entries.len(),5);
    let schemas=web_owner_schemas().unwrap();
    let contracts=[WebPublicPageFetchV1::contract(),WebPublicPdfFetchV1::contract(),WebSiteCrawlV1::contract(),ObserveAvailabilityV1::contract(),WebSiteCrawlV2::contract()];
    let mut routes=BTreeMap::new();
    for contract in &contracts {
        let entry=entries.iter().find(|e|e["contract"]==serde_json::to_value(contract).unwrap()).unwrap();
        assert_eq!(entry["owner_schema"],serde_json::to_value(&schemas[&contract.reference]).unwrap());
        assert_eq!(entry["native_effect_admission"],"local_policy_v1");
        let route:PinnedOwnerRouteV1=serde_json::from_value(entry["route"].clone()).unwrap();
        assert_eq!(route.build_id,build);
        routes.insert(contract.reference.clone(),route);
    }

    let pg_worker_bin=pg_v3_effect_worker_binary();
    let raw_export=Command::new(&pg_worker_bin).arg("--export-raw-source-registration-catalog")
        .env("WORKER_BUILD_ID",&build).output().unwrap();
    assert!(raw_export.status.success(),"native raw registration catalog export failed");
    let raw_document:serde_json::Value=serde_json::from_slice(&raw_export.stdout).unwrap();
    let raw_entry=&raw_document["entries"][0];
    let raw_contract=RegisterRawSourceV1::contract();
    assert_eq!(raw_entry["native_effect_admission"],"local_policy_v1");
    assert_eq!(raw_entry["contract"],serde_json::to_value(&raw_contract).unwrap());
    let raw_route:PinnedOwnerRouteV1=serde_json::from_value(raw_entry["route"].clone()).unwrap();
    assert_eq!(raw_route.build_id,build);
    document["entries"].as_array_mut().unwrap().push(raw_entry.clone());

    // Only the opt-in live test needs the existing pure SEO owner. Read
    // its actual exported contract; do not introduce a second test registry
    // or a new dependency from the isolated PG harness into SEO steps.
    let live_projection=if live_capture {
        let seo_bin=parent_bin.with_file_name("temporal_seo_steps_pure");
        let export=Command::new(&seo_bin).arg("--export-trusted-catalog-v3")
            .env("WORKER_BUILD_ID",&build).output().unwrap();
        assert!(export.status.success(),"SEO owner catalog export failed");
        let seo:serde_json::Value=serde_json::from_slice(&export.stdout).unwrap();
        let entries=seo["entries"].as_array().unwrap();
        let entry=entries.iter().find(|e|
            e["contract"]["reference"]["id"]=="monitoring.projection.http_probe"
            && e["contract"]["reference"]["revision"]==2).unwrap();
        let contract:OperationContract=serde_json::from_value(entry["contract"].clone()).unwrap();
        let route:PinnedOwnerRouteV1=serde_json::from_value(entry["route"].clone()).unwrap();
        assert_eq!(route.build_id,build);
        assert!(contract.effects.is_empty());
        assert_eq!(contract.inputs[&"observation".into()],ObserveAvailabilityV1::contract().outputs[&"output".into()]);
        document["entries"].as_array_mut().unwrap().extend(entries.iter().cloned());
        Some((seo_bin,contract,route))
    } else {None};

    let pg=PostgresHarness::start().await.unwrap();
    for (index, migration) in [
        include_str!("../../../../../db/migrations/20261125_0017_qdrant_mixed_owner_v2.sql"),
        include_str!("../../../../../db/migrations/20261125_0018_pg_generic_owner_v1.sql"),
        include_str!("../../../../../db/migrations/20261125_0019_qdrant_generic_owner_v3.sql"),
        include_str!("../../../../../db/migrations/20261125_0020_operation_dag_run_governance_v1.sql"),
        include_str!("../../../../../db/migrations/20261125_0021_pg_vector_projection_v1.sql"),
        include_str!("../../../../../db/migrations/20261125_0022_pg_owner_v2_admission.sql"),
        include_str!("../../../../../db/migrations/20261127_0002_operation_dag_external_source_attestation_v1.sql"),
        include_str!("../../../../../db/migrations/20261127_0003_operation_dag_one_step_request_grants_v1.sql"),
        include_str!("../../../../../db/migrations/20261203_0011_web_owner_effect_fence.sql"),
        include_str!("../../../../../db/migrations/20261204_0003_raw_source_capture_read.sql"),
        include_str!("../../../../../db/migrations/20261207_0002_monitoring_web_availability.sql"),
        include_str!("../../../../../db/migrations/20261207_0009_authored_knowledge_schema.sql"),
        include_str!("../../../../../db/migrations/20261208_0001_installed_execution_policy.sql"),
        include_str!("../../../../../db/migrations/20261208_0004_authored_source_snapshots.sql"),
        include_str!("../../../../../db/migrations/20261208_0005_source_policy_revisions.sql"),
        include_str!("../../../../../db/migrations/20261210_0002_site_projects.sql"),
        include_str!("../../../../../db/migrations/20261210_0003_site_topics_workspace_policy.sql"),
        include_str!("../../../../../db/migrations/20261210_0006_workspace_raw_source_lineage.sql"),
        include_str!("../../../../../db/migrations/20261213_0010_web_installed_policy.sql"),
        include_str!("../../../../../db/migrations/20261217_0007_web_crawl_checkpoint_fence.sql"),
        include_str!("../../../../../db/migrations/20261217_0008_web_crawl_effect_v2.sql"),
        include_str!("../../../../../db/migrations/20261217_0011_crawl_inventory_registration.sql"),
    ].into_iter().enumerate() {
        sqlx::raw_sql(migration).execute(&pg.pool).await
            .unwrap_or_else(|error| panic!("Web prerequisite migration {index} failed: {error}"));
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
           pipeline.confirm_web_owner_effect_v1(text,uuid,bytea),
           pipeline.read_web_crawl_checkpoint_v2(uuid,text,text,text,bytea,bytea),
           pipeline.begin_web_crawl_effect_v2(uuid,text,text,text,text,text,bytea,bytea,boolean)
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
    fs::write(&files.source,serde_json::to_vec(&document).unwrap()).unwrap();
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
    let _seo_owner=live_projection.as_ref().map(|(bin,_,_)|ChildGuard {
        child:Command::new(bin)
            .env("ALEGRIA_ENABLE_SEO_STEPS_PURE_OWNER_V1","true")
            .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH",&files.catalog)
            .env("WORKER_BUILD_ID",&build)
            .env("TEMPORAL_URL",&temporal.temporal_url).env("TEMPORAL_NAMESPACE",&temporal.namespace)
            .env_remove("DATABASE_URL").spawn().unwrap()
    });
    let client=connect_client(&temporal.temporal_url,format!("ci-web-{marker}"),&temporal.namespace)
        .await.unwrap();

    let page=WebFetchRequestV1 {
        tenant_id:tenant.clone(),source_url:"https://example.org/".into(),
        allowed_hosts:BTreeSet::from(["example.org".into()]),
        max_response_bytes:1024,max_redirects:1,timeout_seconds:5,
    };
    let payloads=[
        serde_json::to_vec(&page).unwrap(),
        serde_json::to_vec(&page).unwrap(),
        serde_json::to_vec(&SiteCrawlRequestV1 {
            seed:page.clone(),max_pages:2,max_depth:1,max_total_bytes:2048,max_total_seconds:10,
        }).unwrap(),
        serde_json::to_vec(&AvailabilityRequestV1 {probe:page.clone()}).unwrap(),
        serde_json::to_vec(&SiteCrawlRequestV2 {crawl:SiteCrawlRequestV1{
            seed:page,max_pages:2,max_depth:1,max_total_bytes:2048,max_total_seconds:10,
        },resume_from:None}).unwrap(),
    ];
    let mut sql_fixtures = Vec::new();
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
        let parent_run=parent.describe(WorkflowDescribeOptions::builder().build())
            .await.unwrap().run_id().to_owned();
        let validation_history=gate_a_validation_history(&client,&run,&parent_run,&children[0]).await;
        let child=client.get_workflow_handle::<UntypedWorkflow>(children[1].clone());
        let history=child.fetch_history(WorkflowFetchHistoryOptions::builder().build())
            .to_json().await.unwrap();
        assert_eq!(scheduled_temporal_activities(&history),vec!["execute_web_owner_v1".to_string()]);
        let diagnostic=owner_failure_diagnostic(&history).expect("canonical Web owner refusal");
        assert!(matches!(diagnostic.code.as_str(),
            "web.owner.governance_or_read_pending"|"web.owner.admission_denied"),
            "expected missing independent PostgreSQL governance denial: {diagnostic:?}");
        assert_eq!(diagnostic.item_index,None);
        let history_text=std::str::from_utf8(&history).unwrap();
        assert!(!history_text.contains("web.owner.page_capture_failed"));
        assert!(!history_text.contains("web.owner.site_crawl_failed"));
        assert!(!history_text.contains("monitoring.availability.failed"));
        assert_eq!(fs::read_dir(&files.archive).unwrap().count(),0);
        for history in [validation_history,history] {
            fs::write(&files.history,history).unwrap();
            let replay=Command::new(&worker_bin).arg("--replay-history").arg(&files.history)
                .env_remove("WEB_OWNER_DATABASE_URL").env_remove("WEB_OWNER_ARCHIVE_ROOT")
                .env("TEMPORAL_URL","http://127.0.0.1:1").output().unwrap();
            assert!(replay.status.success(),"native Web SDK replay failed: {}",
                String::from_utf8_lossy(&replay.stderr));
            assert!(String::from_utf8_lossy(&replay.stdout).contains("CI_TEMPORAL_WEB_OWNER_REPLAY=PASS"));
        }
        gate_a_pg_evidence(&contract.reference,"validate_only_readback_and_replay");
        sql_fixtures.push(run);
    }
    for sql in [
        "SELECT count(*) FROM pipeline.web_owner_attempts_v1",
        "SELECT count(*) FROM pipeline.web_owner_receipts_v1",
    ] {
        let count:i64=sqlx::query_scalar(sql).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(count,0,"unadmitted Web runs cannot create effect state");
    }
    for run in &sql_fixtures {
        gate_a_pg_evidence(&run.plan.nodes[0].operation, "unadmitted_no_effect_execution_replay");
        gate_a_pg_evidence(&run.plan.nodes[0].operation,"typed_owner_diagnostic_readback");
    }
    eprintln!("CI_TEMPORAL_WEB_BOTH_OPERATIONS_NO_ADMISSION=PASS");

    // SQL-only capability proof. These fixture History identifiers are NOT
    // claimed to be genuine server executions; the worker is never called
    // and no successful network result is synthesized for Temporal.
    let business=format!("web_business_{marker}");
    let governance=format!("web_governance_{marker}");
    let start_role=format!("web_start_{marker}");
    let registration_reader=format!("raw_reader_{marker}");
    let context=format!("ci-web-context-{marker}");
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE ROLE {business} LOGIN NOINHERIT PASSWORD '{password}';
         CREATE ROLE {governance} LOGIN NOINHERIT PASSWORD '{password}';
         CREATE ROLE {registration_reader} LOGIN NOINHERIT PASSWORD '{password}';
         CREATE ROLE {start_role} LOGIN NOINHERIT PASSWORD '{password}';
         GRANT USAGE ON SCHEMA pipeline TO {business},{governance},{registration_reader},{start_role};
         GRANT EXECUTE ON FUNCTION pipeline.authorize_site_architect_local_run_v1(uuid,text,text,bytea)
            TO {start_role};
         GRANT EXECUTE ON FUNCTION pipeline.read_raw_source_capture_v1(uuid,text,text,text,bytea,bytea),
            pipeline.record_raw_source_registration_v1(uuid,text,text,text,text,text,bytea,bytea,bigint)
            TO {registration_reader};
         GRANT USAGE ON SCHEMA raw TO {registration_reader};
         GRANT INSERT,SELECT ON raw.pages,raw.sections TO {registration_reader};
         GRANT USAGE ON SEQUENCE raw.pages_id_seq,raw.sections_id_seq TO {registration_reader};
         GRANT INSERT ON pipeline.operation_dag_business_runs_v1 TO {business};
         GRANT INSERT ON pipeline.operation_dag_run_governance_v2 TO {governance};
         GRANT SELECT ON pipeline.operation_dag_business_runs_v1 TO {governance};"
    ))).execute(&pg.pool).await.unwrap();
    for issuer in [&business,&governance,&registration_reader,&start_role] {
        sqlx::query("INSERT INTO pipeline.tenant_role_ownership(role_name,tenant_id) VALUES ($1::name,$2)")
            .bind(issuer).bind(&tenant).execute(&pg.pool).await.unwrap();
    }
    sqlx::query("INSERT INTO kb.visa_contexts(context_key,country_code,visa_family,citizenship_code)
                 VALUES($1,$2,'tourist','BY')")
        .bind(&context).bind(format!("X{}",&marker[..8]))
        .execute(&pg.pool).await.unwrap();
    sqlx::query("INSERT INTO pipeline.tenant_context_ownership(context_key,tenant_id) VALUES($1,$2)")
        .bind(&context).bind(&tenant).execute(&pg.pool).await.unwrap();
    let dsn=|name:&str|pg.database_url.replacen("postgres://postgres:postgres_password@",
        &format!("postgres://{name}:{password}@"),1);
    sqlx::query("INSERT INTO pipeline.site_architect_execution_policies_v1
        (start_role,context_key,tenant_id,principal_id,revision,allowed_effects,max_source_bytes,max_effect_dispatches,max_run_seconds)
        VALUES($1::name,$2,$3,'ci-web',1,ARRAY['web.public_page.fetch_and_persist','web.site.crawl_and_persist',
            'monitoring.availability.probe','evidence.raw_source.register'],524288,4,600)")
        .bind(&start_role).bind(&context).bind(&tenant).execute(&pg.pool).await.unwrap();
    let start_pool=sqlx::PgPool::connect(&dsn(&start_role)).await.unwrap();
    let business_pool=sqlx::PgPool::connect(&dsn(&business)).await.unwrap();
    let governance_pool=sqlx::PgPool::connect(&dsn(&governance)).await.unwrap();
    let owner_pool=sqlx::PgPool::connect(&owner_dsn).await.unwrap();
    let reader_pool=sqlx::PgPool::connect(&dsn(&registration_reader)).await.unwrap();
    assert!(sqlx::query("SELECT * FROM pipeline.web_owner_receipts_v1")
        .fetch_all(&reader_pool).await.is_err());

    // The real PG worker uses a separately credentialed LOGIN and the
    // same root-owned catalog as the Web worker. No mock successful History.
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt,OpenOptionsExt};
    let private_dir=PathBuf::from(env::var_os("HOME").expect("runner home"))
        .join(format!(".ci-raw-registration-{marker}"));
    fs::DirBuilder::new().mode(0o700).create(&private_dir).unwrap();
    struct RawPrivateDir(PathBuf);
    impl Drop for RawPrivateDir {
        fn drop(&mut self) { let _=fs::remove_dir_all(&self.0); }
    }
    let private=RawPrivateDir(private_dir);
    let registration_dsn=private.0.join("owner.dsn");
    fs::OpenOptions::new().create_new(true).write(true).mode(0o600)
        .open(&registration_dsn).unwrap().write_all(dsn(&registration_reader).as_bytes()).unwrap();
    let (_effect_pool,effect_url)=pg_v3_unprivileged_effect_identity(&pg).await;
    let mut pg_owner=ChildGuard {child:Command::new(&pg_worker_bin)
        .env("ALEGRIA_ENABLE_PG_EFFECT_V3","true").env("ALEGRIA_ENABLE_PG_OWNER_V1","true")
        .env("PG_EFFECT_WORKER_DATABASE_URL",&effect_url)
        .env("PG_RAW_SOURCE_DATABASE_URL_FILE",&registration_dsn)
        .env("PG_RAW_SOURCE_ARCHIVE_ROOT",&files.archive)
        .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH",&files.catalog)
        .env("WORKER_BUILD_ID",&build).env("TEMPORAL_URL",&temporal.temporal_url)
        .env("TEMPORAL_NAMESPACE",&temporal.namespace).env_remove("DATABASE_URL").spawn().unwrap()};

    // Revision two has a separate durable claim and checkpoint case below.
    for run in sql_fixtures.into_iter().filter(|run|run.plan.nodes[0].operation!=WebSiteCrawlV2::contract().reference) {
        let run_id=Uuid::parse_str(&run.plan.scope.run_id).unwrap();
        let operation=run.plan.nodes[0].operation.id.as_str();
        let parent_run=Uuid::new_v4().to_string();
        let child_run=Uuid::new_v4().to_string();
        let dispatch=operation_protocol::owner_content_hash(child_run.as_bytes());
        let parent_bytes=serde_json::to_vec(&run).unwrap();
        let source=&run.admitted.values().next().unwrap().payload;
        let parent_hash:String=sqlx::query_scalar("SELECT encode(public.digest($1::bytea,'sha256'),'hex')")
            .bind(&parent_bytes).fetch_one(&pg.pool).await.unwrap();
        assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
            .bind(run_id).bind(&context).bind("ci-web").bind(&parent_bytes)
            .fetch_one(&start_pool).await.unwrap());

        type Decision=(String,Option<Uuid>,Option<Vec<u8>>,Option<String>);
        let begin=|source:&[u8], child:&str| {
            sqlx::query_as::<_,Decision>("SELECT state,send_permit,result,result_hash
                FROM pipeline.begin_web_owner_effect_v1($1,$2,$3,$4,$5,$6,$7,$8,$9)")
                .bind(run_id).bind("one_step").bind(tenant.clone()).bind(operation.to_owned())
                .bind(parent_run.clone()).bind(child.to_owned()).bind(dispatch.clone())
                .bind(parent_bytes.clone()).bind(source.to_vec())
        };
        // Installed Start alone is insufficient: exact site egress policy
        // is independently required before the one-time permit exists.
        assert!(begin(source,&child_run).fetch_one(&owner_pool).await.is_err());
        let is_pdf=operation=="web.public_pdf.fetch";
        let policy_operation=if is_pdf {"web.public_page.fetch"} else {operation};
        let pages:i16=if operation=="web.site.crawl" {2} else {1};
        let depth:i16=if pages==1 {0} else {1};
        sqlx::query("INSERT INTO pipeline.web_owner_policies_v1
            (role_name,tenant_id,context_key,operation_id,allowed_hosts,max_response_bytes,max_redirects,
             timeout_seconds,max_pages,max_depth,max_total_bytes,max_total_seconds,expires_at)
            VALUES($1::name,$2,$3,$4,ARRAY['example.org'],1024,1,5,$5,$6,2048,10,
                clock_timestamp()+interval '10 minutes')")
            .bind(&role).bind(&tenant).bind(&context).bind(policy_operation).bind(pages).bind(depth)
            .execute(&pg.pool).await.unwrap();
        assert!(begin(b"changed input",&child_run).fetch_one(&owner_pool).await.is_err());
        let first=begin(source,&child_run).fetch_one(&owner_pool).await.unwrap();
        assert_eq!(first.0,"started");
        let recorded_revision:Option<i32>=sqlx::query_scalar("SELECT operation_revision
            FROM pipeline.web_owner_attempts_v1 WHERE dispatch_key=$1")
            .bind(&dispatch).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(recorded_revision,Some(if operation=="monitoring.availability.observe" {2} else {1}));
        let nonce=first.1.expect("one permit");
        assert!(first.2.is_none() && first.3.is_none());
        let second=begin(source,&child_run).fetch_one(&owner_pool).await.unwrap();
        assert_eq!(second,("uncertain".into(),None,None,None));
        assert!(begin(source,&Uuid::new_v4().to_string()).fetch_one(&owner_pool).await.is_err());
        // A SQL-only fixture, NOT successful HTTPS or Temporal History.
        // Typed bytes allow us to test the downstream transaction boundary;
        // the production worker must still reject unverified History.
        let html="<h1>Fee</h1><p>Consular fee is 35 EUR</p>";
        let pdf_bytes=include_bytes!("../../../acquisition/tests/fixtures/two_text_pages.pdf");
        let body_bytes=if is_pdf {pdf_bytes.as_slice()} else {html.as_bytes()};
        let content_hash=operation_protocol::owner_content_hash(body_bytes);
        let archive_dir=format!("web-page-snapshots-v1/{}",operation_protocol::owner_content_hash(tenant.as_bytes()));
        let pdf_key=format!("{archive_dir}/{content_hash}.pdf");
        let pdf_evidence=format!("{archive_dir}/{}.evidence.json","d".repeat(64));
        let fixture_final_url=if is_pdf {
            "https://example.org/fees.pdf"
        } else if operation=="web.public_page.fetch" {
            "https://example.org/canonical"
        } else {
            "https://example.org/"
        };
        let page_fixture=serde_json::json!({
            "tenant_id":tenant,"source_url":"https://example.org/",
            "final_url":fixture_final_url,"content_hash":content_hash,
            "body_bytes":body_bytes.len(),
            "snapshot_key":if is_pdf {pdf_key.as_str()} else {"sql-fixture-not-archive"},
            "evidence_key":if is_pdf {pdf_evidence.as_str()} else {"sql-fixture-not-evidence"},
            "robots_evidence_hash":"b".repeat(64),"redirect_chain_hash":"c".repeat(64),
            "captured_at_utc":"2026-12-04T00:00:00Z",
        });
        let fixture=if is_pdf || operation=="web.public_page.fetch" {
            serde_json::to_vec(&page_fixture).unwrap()
        } else if operation=="monitoring.availability.observe" {
            let request:AvailabilityRequestV1=serde_json::from_slice(source).unwrap();
            let observation=AvailabilityObservationV1 {
                final_url:request.probe.source_url.clone(),request,
                observed_at_utc_millis:1000,http_status:Some(503),status:AvailabilityStatusV1::HttpNonSuccess,
                elapsed_ms:100,redirects:vec![],robots_proof_hashes:BTreeMap::from([
                    ("https://example.org/".into(),"a".repeat(64)),
                ]),
            };
            serde_json::to_vec(&observation).unwrap()
        } else {
            let crawl_page=serde_json::json!({
                "target":{"url":"https://example.org/","depth":0},
                "final_url":"https://example.org/","content_hash":content_hash,
                "body_bytes":html.len(),"snapshot_key":"sql-fixture-not-archive",
                "evidence_key":"sql-fixture-not-evidence",
                "robots_evidence_hash":"b".repeat(64),"redirect_chain_hash":"c".repeat(64),
                "captured_at_unix_millis":1,
            });
            serde_json::to_vec(&serde_json::json!({
                "tenant_id":tenant,"pages":[crawl_page],
                "progress":{"attempted_pages":1,"observed_body_bytes":html.len(),
                    "elapsed_millis":1,"queued_pages":0},
                "stop":"frontier_exhausted",
            })).unwrap()
        };
        let confirm=|nonce:Uuid,bytes:Vec<u8>| {
            sqlx::query_scalar::<_,String>("SELECT pipeline.confirm_web_owner_effect_v1($1,$2,$3)")
                .bind(dispatch.clone()).bind(nonce).bind(bytes)
        };
        assert!(confirm(Uuid::new_v4(),fixture.clone()).fetch_one(&owner_pool).await.is_err());
        let sha=confirm(nonce,fixture.clone()).fetch_one(&owner_pool).await.unwrap();
        assert_eq!(confirm(nonce,fixture.clone()).fetch_one(&owner_pool).await.unwrap(),sha);
        assert!(confirm(nonce,b"conflict".to_vec()).fetch_one(&owner_pool).await.is_err());
        // Revocation prevents new policy claims, but cannot change a
        // previously committed receipt or grant a second send permit.
        sqlx::query("DELETE FROM pipeline.web_owner_policies_v1 WHERE role_name=$1::name AND context_key=$2 AND operation_id=$3")
            .bind(&role).bind(&context).bind(policy_operation).execute(&pg.pool).await.unwrap();
        let confirmed=begin(source,&child_run).fetch_one(&owner_pool).await.unwrap();
        assert_eq!(confirmed,("confirmed".into(),None,Some(fixture.clone()),Some(sha.clone())));
        let policy_host:String=sqlx::query_scalar("SELECT policy_snapshot->'allowed_hosts'->>0
            FROM pipeline.web_owner_attempts_v1 WHERE dispatch_key=$1")
            .bind(&dispatch).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(policy_host,"example.org");
        if operation=="monitoring.availability.observe" {
            assert!(sqlx::query("DELETE FROM pipeline.web_owner_receipts_v1 WHERE dispatch_key=$1")
                .bind(&dispatch).execute(&pg.pool).await.is_err());
            eprintln!("CI_PG_MONITORING_AVAILABILITY_ONE_PERMIT_RECEIPT=PASS");
            gate_a_pg_evidence(&run.plan.nodes[0].operation,"sql_fixture_snapshot_receipt_idempotency_no_temporal");
            continue;
        }

        // Test the read capability with an independent registration run.
        // This is a SQL boundary proof only, not a successful native owner
        // execution or verification of a provider capture.
        let register_id=Uuid::new_v4();
        let register_scope=RunScope{tenant_id:tenant.clone(),run_id:register_id.to_string()};
        let register_parent=operation_dag_parent_workflow_id_v2(&register_scope.run_id);
        let register_parent_run=Uuid::new_v4().to_string();
        let register_contract=RegisterRawSourceV1::contract();
        let locator=RawSourceCaptureV1{
            context_key:context.clone(),capture_dispatch_key:dispatch.clone(),
            source_url:"https://example.org/".into(),content_hash:content_hash.clone(),
        };
        let locator_bytes=serde_json::to_vec(&locator).unwrap();
        let external=ExternalArtifact{
            schema:register_contract.inputs[&"source".into()].clone(),
            scope:register_scope.clone(),provenance:"ci:sql-only-capture-locator".into(),
        };
        let mut catalog=ContractCatalog::default();
        catalog.register_contract(register_contract.clone()).unwrap();
        let plan=ExecutionPlan{
            schema_revision:PLAN_SCHEMA_REVISION,scope:register_scope.clone(),
            allowed_effects:register_contract.effects.clone(),
            external_artifacts:BTreeMap::from([("capture".into(),external.clone())]),
            pinned_contracts:Vec::new(),
            nodes:vec![OperationNode{
                instance:"register".into(),operation:register_contract.reference.clone(),
                inputs:BTreeMap::from([("source".into(),ArtifactBinding::External{artifact:"capture".into()})]),
                outputs:BTreeMap::from([("record".into(),"stored".into())]),
                after:BTreeSet::new(),permitted_effects:register_contract.effects.clone(),
            }],hash:PlanHash(String::new()),
        }.seal(&catalog).unwrap();
        let register_run=OperationDagRunV6{
            schema_revision:OPERATION_DAG_RUN_SCHEMA_REVISION_V6,plan,
            admitted:BTreeMap::from([("capture".into(),AdmittedArtifactV1{
                schema:external.schema,scope:external.scope,provenance:external.provenance,
                payload:locator_bytes.clone(),
            })]),
            owner_commands:BTreeMap::from([("register".into(),OwnerCommandWireV1{
                operation:register_contract.reference.clone(),owner:register_contract.owner.clone(),
                contract_hash:register_contract.fingerprint().unwrap(),command_bytes:b"{}".to_vec(),
            })]),pinned_routes:Vec::new(),
        };
        // A fresh native run is independently governed and presents the
        // exact committed SQL fixture. The real owner MUST reject the
        // nonexistent successful Web History before opening the archive or
        // mutating raw tables. This is a mandatory end-to-end negative case.
        let mut native=register_run.clone();
        let native_id=Uuid::new_v4();
        let native_scope=RunScope{tenant_id:tenant.clone(),run_id:native_id.to_string()};
        native.plan.scope=native_scope.clone();
        for artifact in native.plan.external_artifacts.values_mut() {
            artifact.scope=native_scope.clone();
        }
        native.plan.hash=PlanHash(String::new());
        native.plan=native.plan.seal(&catalog).unwrap();
        for artifact in native.admitted.values_mut() {
            artifact.scope=native_scope.clone();
        }
        native.pinned_routes=vec![raw_route.clone()];
        let native_parent_id=operation_dag_parent_workflow_id_v2(&native_scope.run_id);
        // A genuine installed Start cannot turn a fixture receipt into
        // successful Web History. Only the owner may bind the exact Start.
        assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
            .bind(native_id).bind(&context).bind("ci-web").bind(serde_json::to_vec(&native).unwrap())
            .fetch_one(&start_pool).await.unwrap());
        assert!(pg_owner.child.try_wait().unwrap().is_none(),"native raw registration worker exited");
        let native_parent=client.start_workflow(UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
            RawValue::from_value(&native,&PayloadConverter::serde_json()),
            WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2,&native_parent_id).build())
            .await.unwrap();
        let native_parent_run=native_parent.describe(WorkflowDescribeOptions::builder().build())
            .await.unwrap().run_id().to_owned();
        let events=native_parent.fetch_history(WorkflowFetchHistoryOptions::builder().build())
            .into_events().await.unwrap();
        let actual=events.iter().find_map(|e|match &e.attributes {
            Some(Attributes::WorkflowExecutionStartedEventAttributes(a))=>Some(a),_=>None,
        }).unwrap().input.as_ref().unwrap().payloads[0].data.clone();
        assert_eq!(actual,serde_json::to_vec(&native).unwrap());
        let failed=timeout(Duration::from_secs(90),
            native_parent.get_result(WorkflowGetResultOptions::default()))
            .await.expect("native raw registration did not terminate");
        assert!(failed.is_err(),"SQL-only capture is not genuine successful Web History");
        let events=native_parent.fetch_history(WorkflowFetchHistoryOptions::builder().build())
            .into_events().await.unwrap();
        assert_eq!(events.iter().filter(|e|matches!(&e.attributes,
            Some(Attributes::ChildWorkflowExecutionCompletedEventAttributes(_)))).count(),1,
            "native raw ValidateOnly must succeed");
        let children=events.iter().filter_map(|e|match &e.attributes {
            Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(a))=>
                a.workflow_execution.as_ref().map(|x|x.workflow_id.clone()),
            _=>None,
        }).collect::<Vec<_>>();
        assert_eq!(children.len(),2);
        let child=client.get_workflow_handle::<UntypedWorkflow>(children[1].clone());
        let history=child.fetch_history(WorkflowFetchHistoryOptions::builder().build())
            .to_json().await.unwrap();
        assert_eq!(scheduled_temporal_activities(&history),
            vec!["execute_raw_source_registration_owner_v1".to_string()]);
        assert_owner_failure_code(&history,"raw_source.history_unverified");
        let validation=gate_a_validation_history(&client,&native,&native_parent_run,&children[0]).await;
        for bytes in [validation,history] {
            fs::write(&files.history,bytes).unwrap();
            let replay=Command::new(&pg_worker_bin).arg("--replay-owner-history").arg(&files.history)
                .env_remove("PG_RAW_SOURCE_DATABASE_URL_FILE").env_remove("PG_EFFECT_WORKER_DATABASE_URL")
                .env_remove("DATABASE_URL").env("TEMPORAL_URL","http://127.0.0.1:1").output().unwrap();
            assert!(replay.status.success(),"native raw owner SDK replay failed: {}",
                String::from_utf8_lossy(&replay.stderr));
            assert!(String::from_utf8_lossy(&replay.stdout).contains("CI_TEMPORAL_PG_OWNER_REPLAY=PASS"));
        }
        let receipts:i64=sqlx::query_scalar(
            "SELECT count(*) FROM pipeline.raw_source_registration_receipts_v1 WHERE run_id=$1")
            .bind(native_id).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(receipts,0);
        assert_eq!(fs::read_dir(&files.archive).unwrap().count(),0);
        gate_a_pg_evidence(
            &operation_protocol::OperationRef {
                id: "evidence.raw_source.register".into(), revision: 1,
            },
            "forged_capture_no_receipt_execution_replay",
        );
        gate_a_pg_evidence(&register_contract.reference,"validate_only_readback_and_replay");
        gate_a_pg_evidence(&register_contract.reference,"typed_owner_diagnostic_readback");
        eprintln!("CI_TEMPORAL_PG_RAW_SOURCE_FORGED_CAPTURE_DENIED=PASS");

        let register_bytes=serde_json::to_vec(&register_run).unwrap();
        let register_sha:String=sqlx::query_scalar("SELECT encode(public.digest($1::bytea,'sha256'),'hex')")
            .bind(&register_bytes).fetch_one(&pg.pool).await.unwrap();
        sqlx::query("INSERT INTO pipeline.operation_dag_business_runs_v1
            (run_id,tenant_id,context_key,plan_hash,parent_workflow_id,expires_at)
            VALUES($1,$2,$3,$4,$5,clock_timestamp()+interval '10 minutes')")
            .bind(register_id).bind(&tenant).bind(&context).bind(register_run.plan.hash.as_str())
            .bind(&register_parent).execute(&business_pool).await.unwrap();
        type Capture=(String,Uuid,String,String,String,Vec<u8>,String,String,String);
        let read=|bytes:Vec<u8>,claimed_tenant:&str|sqlx::query_as::<_,Capture>(
            "SELECT * FROM pipeline.read_raw_source_capture_v1($1,$2,$3,$4,$5,$6)")
            .bind(register_id).bind("register").bind(claimed_tenant.to_owned())
            .bind(register_parent_run.clone()).bind(register_bytes.clone()).bind(bytes);
        assert!(read(locator_bytes.clone(),&tenant).fetch_one(&reader_pool).await.is_err());
        sqlx::query("INSERT INTO pipeline.operation_dag_run_governance_v2
            (canonical_run_id,tenant_id,context_key,parent_workflow_id,parent_workflow_run_id,
             parent_workflow_type,parent_task_queue,plan_hash,parent_start_sha256,expires_at)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,clock_timestamp()+interval '10 minutes')")
            .bind(register_id).bind(&tenant).bind(&context).bind(&register_parent).bind(&register_parent_run)
            .bind(OPERATION_DAG_PARENT_TYPE_V2).bind(OPERATION_DAG_PARENT_QUEUE_V2)
            .bind(register_run.plan.hash.as_str()).bind(&register_sha)
            .execute(&governance_pool).await.unwrap();
        let captured=read(locator_bytes.clone(),&tenant).fetch_one(&reader_pool).await.unwrap();
        let source_sha:String=sqlx::query_scalar("SELECT encode(public.digest($1::bytea,'sha256'),'hex')")
            .bind(source).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(captured,(operation.to_owned(),run_id,parent_run.clone(),child_run.clone(),
            "one_step".into(),fixture,sha.clone(),parent_hash.clone(),source_sha));
        let mut changed=locator;
        changed.content_hash="b".repeat(64);
        assert!(read(serde_json::to_vec(&changed).unwrap(),&tenant)
            .fetch_one(&reader_pool).await.is_err());
        assert!(read(locator_bytes.clone(),"foreign-tenant").fetch_one(&reader_pool).await.is_err());
        assert!(read(locator_bytes.clone(),&tenant).fetch_one(&owner_pool).await.is_err());

        use postgres_store::raw_snapshot_write::{
            insert_raw_snapshot_in_tx,RawSnapshotWrite,RawSectionWrite,RawSnapshotTime,RawSnapshotBody,RawPdfArchiveRef,
        };
        let register_child_run=Uuid::new_v4().to_string();
        let register_dispatch=operation_protocol::owner_content_hash(register_child_run.as_bytes());
        type Registered=(Uuid,i64,Vec<i64>,String);
        let receipt=|page:Option<i64>,child:&str|sqlx::query_as::<_,Registered>(
            "SELECT * FROM pipeline.record_raw_source_registration_v1($1,$2,$3,$4,$5,$6,$7,$8,$9)")
            .bind(register_id).bind("register").bind(tenant.clone())
            .bind(register_parent_run.clone()).bind(child.to_owned()).bind(register_dispatch.clone())
            .bind(register_bytes.clone()).bind(locator_bytes.clone()).bind(page);
        let observation=serde_json::json!({
            "capture_dispatch_key":dispatch,
            "capture_sha256":sha,
            "registration_dispatch_key":register_dispatch,
        });
        let trace=serde_json::json!({"fixture":"SQL-only, not captured"});
        let redirect_chain=if fixture_final_url=="https://example.org/" {
            vec!["https://example.org/".to_owned()]
        } else {
            vec!["https://example.org/".to_owned(),fixture_final_url.to_owned()]
        };
        let quote="Consular fee is 35 EUR";
        let quote_hash=operation_protocol::owner_content_hash(quote.as_bytes());
        let sections=[RawSectionWrite{
            heading_path:"Fee",heading_level:1,section_order:0,section_type:"fees",
            content_md:quote,content_hash:&quote_hash,
        }];
        let mut write=RawSnapshotWrite{
            captured_at:if is_pdf || operation=="web.public_page.fetch" {
                RawSnapshotTime::CapturedUtc("2026-12-04T00:00:00Z")
            } else {
                RawSnapshotTime::CapturedUnixMillis(1)
            },
            source_url:"https://example.org/",domain:"example.org",dtype:"organic_competitor",
            status_code:200,content_type:if is_pdf {"application/pdf"} else {"text/html"},final_url:fixture_final_url,
            redirect_chain:&redirect_chain,robots_trace:&trace,source_observation:&observation,
            title:"Fee",meta_desc:"",canonical:"",word_count:5,content:&trace,
            body:if is_pdf {RawSnapshotBody::Pdf(RawPdfArchiveRef{
                snapshot_key:&pdf_key,evidence_key:&pdf_evidence,content_hash:&content_hash,
                body_bytes:body_bytes.len() as u32,
            })} else {RawSnapshotBody::Html(html)},sections:&sections,
        };
        // Correct bytes and source identity cannot authorize a fabricated
        // observation timestamp. Verify both capture formats independently.
        let original_capture_time=write.captured_at;
        write.captured_at=RawSnapshotTime::CapturedUtc("2020-01-01T00:00:00Z");
        let mut rejected_tx=reader_pool.begin().await.unwrap();
        assert!(receipt(None,&register_child_run).fetch_optional(&mut *rejected_tx).await.unwrap().is_none());
        let wrong_time=insert_raw_snapshot_in_tx(&mut rejected_tx,&write).await.unwrap();
        let error=receipt(Some(wrong_time.page_id),&register_child_run)
            .fetch_one(&mut *rejected_tx).await.expect_err("capture timestamp substitution must fail");
        assert_eq!(error.as_database_error().and_then(|e|e.code()).as_deref(),Some("AV001"));
        rejected_tx.rollback().await.unwrap();
        let persisted:i64=sqlx::query_scalar("SELECT count(*) FROM raw.pages WHERE id=$1")
            .bind(wrong_time.page_id).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(persisted,0);
        write.captured_at=original_capture_time;
        let wrong_evidence=format!("{archive_dir}/{}.evidence.json","e".repeat(64));
        if let RawSnapshotBody::Pdf(original)=write.body {
            write.body=RawSnapshotBody::Pdf(RawPdfArchiveRef{
                evidence_key:&wrong_evidence,..original
            });
            let mut denied=reader_pool.begin().await.unwrap();
            let wrong=insert_raw_snapshot_in_tx(&mut denied,&write).await.unwrap();
            let error=receipt(Some(wrong.page_id),&register_child_run)
                .fetch_one(&mut *denied).await.expect_err("PDF archive substitution must fail");
            assert_eq!(error.as_database_error().and_then(|e|e.code()).as_deref(),Some("AV001"));
            denied.rollback().await.unwrap();
            write.body=RawSnapshotBody::Pdf(original);
        }
        let mut tx=reader_pool.begin().await.unwrap();
        assert!(receipt(None,&register_child_run).fetch_optional(&mut *tx).await.unwrap().is_none());
        let inserted=insert_raw_snapshot_in_tx(&mut tx,&write).await.unwrap();
        let staged=receipt(Some(inserted.page_id),&register_child_run).fetch_one(&mut *tx).await.unwrap();
        assert_eq!(staged.1,inserted.page_id);
        assert_eq!(staged.2,inserted.section_ids);
        tx.rollback().await.unwrap();
        assert!(receipt(None,&register_child_run).fetch_optional(&reader_pool).await.unwrap().is_none());
        let rolled_back:i64=sqlx::query_scalar("SELECT count(*) FROM raw.pages WHERE id=$1")
            .bind(inserted.page_id).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(rolled_back,0);
        let mut tx=reader_pool.begin().await.unwrap();
        assert!(receipt(None,&register_child_run).fetch_optional(&mut *tx).await.unwrap().is_none());
        let inserted=insert_raw_snapshot_in_tx(&mut tx,&write).await.unwrap();
        let committed=receipt(Some(inserted.page_id),&register_child_run).fetch_one(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(committed.1,inserted.page_id);
        assert_eq!(committed.2,inserted.section_ids);
        assert_eq!(committed.3,fixture_final_url);
        // Verify the exact same resolver used by candidates, source fragment
        // decisions and supplementary citations. The fixture is SQL-only.
        let scope=serde_json::json!({"tenant_id":tenant,"site_key":"catalog","topic_key":"fees"});
        let identity=serde_json::json!({"source_key":fixture_final_url,
            "snapshot_ref":format!("pg-page:{}:{}",inserted.page_id,inserted.content_hash),
            "section_id":inserted.section_ids[0].to_string()});
        let resolve=|context:&str,tenant:&str,identity:serde_json::Value| {
            sqlx::query_scalar::<_,sqlx::types::Json<serde_json::Value>>(
                "SELECT pipeline.resolve_knowledge_source_section_v1($1,$2,$3,$4)")
                .bind(context.to_owned()).bind(tenant.to_owned())
                .bind(sqlx::types::Json(scope.clone())).bind(sqlx::types::Json(identity))
        };
        let resolved=resolve(&context,&tenant,identity.clone()).fetch_one(&pg.pool).await.unwrap().0;
        assert_eq!(resolved["captured"]["source"],identity);
        assert_eq!(resolved["captured"]["text"],quote);
        assert_eq!(resolved["captured_hash"],quote_hash);
        assert!(resolved["observed_at_utc_seconds"].as_u64().is_some());
        // The shared catalog uses the same registered evidence, including
        // original URL and distinct observation/registration timestamps.
        let catalog=|context:&str,tenant:&str| {
            sqlx::query_scalar::<_,sqlx::types::Json<serde_json::Value>>(
                "SELECT pipeline.source_catalog_rows_v1($1,$2,$3,$4,NULL,NULL,2)")
                .bind(context.to_owned()).bind(tenant.to_owned())
                .bind(fixture_final_url).bind(identity["snapshot_ref"].as_str().unwrap().to_owned())
        };
        let rows=catalog(&context,&tenant).fetch_one(&pg.pool).await.unwrap().0;
        assert_eq!(rows.as_array().unwrap().len(),1);
        assert_eq!(rows[0]["kind"],"captured");
        assert_eq!(rows[0]["source_key"],fixture_final_url);
        assert_eq!(rows[0]["requested_url"],"https://example.org/");
        if is_pdf {
            assert_eq!(rows[0]["content_type"],"application/pdf");
            let stored: (Option<String>,Option<i32>,serde_json::Value)=sqlx::query_as(
                "SELECT raw_html,raw_html_bytes,content FROM raw.pages WHERE id=$1")
                .bind(inserted.page_id).fetch_one(&pg.pool).await.unwrap();
            assert!(stored.0.is_none() && stored.1.is_none());
            assert_eq!(stored.2["archive"]["snapshot_key"],pdf_key);
            assert_eq!(stored.2["archive"]["evidence_key"],pdf_evidence);
            assert_eq!(stored.2["archive"]["content_hash"],content_hash);
            eprintln!("CI_PG_RAW_PDF_REGISTRATION_RECEIPT=PASS sql_fixture_no_live_capture");
        }
        assert_eq!(rows[0]["redirect_chain"],serde_json::json!(redirect_chain));
        assert_eq!(rows[0]["section_ids"],serde_json::json!(inserted.section_ids));
        assert_eq!(rows[0]["observed_at_utc_seconds"],resolved["observed_at_utc_seconds"]);
        assert!(rows[0]["recorded_at_utc_seconds"].as_u64().is_some());
        assert_eq!(catalog("foreign-context",&tenant).fetch_one(&pg.pool).await.unwrap().0,serde_json::json!([]));
        assert!(catalog(&context,&tenant).fetch_one(&reader_pool).await.is_err());
        let history=|context:&str,tenant:&str| {
            sqlx::query_scalar::<_,sqlx::types::Json<serde_json::Value>>(
                "SELECT pipeline.source_observations_v1($1,$2,$3,NULL,NULL,2)")
                .bind(context.to_owned()).bind(tenant.to_owned()).bind(fixture_final_url)
        };
        let observations=history(&context,&tenant).fetch_one(&pg.pool).await.unwrap().0;
        assert_eq!(observations.as_array().unwrap().len(),1);
        assert_eq!(observations[0]["reference"]["snapshot_ref"],identity["snapshot_ref"]);
        assert_eq!(observations[0]["observed_at_utc_seconds"],resolved["observed_at_utc_seconds"]);
        assert_eq!(history("foreign-context",&tenant).fetch_one(&pg.pool).await.unwrap().0,serde_json::json!([]));
        assert!(history(&context,&tenant).fetch_one(&reader_pool).await.is_err());
        let search=|context:&str,tenant:&str,filter:serde_json::Value| {
            sqlx::query_scalar::<_,sqlx::types::Json<serde_json::Value>>(
                "SELECT pipeline.source_catalog_rows_v1($1,$2,$3,$4,NULL,NULL,2,$5)")
                .bind(context.to_owned()).bind(tenant.to_owned())
                .bind(fixture_final_url).bind(identity["snapshot_ref"].as_str().unwrap().to_owned())
                .bind(sqlx::types::Json(filter))
        };
        let found=search(&context,&tenant,serde_json::json!({"origin":"captured","query":quote}))
            .fetch_one(&pg.pool).await.unwrap().0;
        assert_eq!(found,rows);
        let empty=search(&context,&tenant,serde_json::json!({"origin":"customer_question","query":quote}))
            .fetch_one(&pg.pool).await.unwrap().0;
        assert_eq!(empty,serde_json::json!([]));
        assert_eq!(search("foreign-context",&tenant,serde_json::json!({"query":quote}))
            .fetch_one(&pg.pool).await.unwrap().0,serde_json::json!([]));
        let mut wrong_snapshot=identity.clone();
        wrong_snapshot["snapshot_ref"]="pg-page:1:forged".into();
        assert!(resolve(&context,&tenant,wrong_snapshot).fetch_one(&pg.pool).await.unwrap().0["captured"].is_null());
        let mut wrong_section=identity.clone();
        wrong_section["section_id"]="9223372036854775807".into();
        assert!(resolve(&context,&tenant,wrong_section).fetch_one(&pg.pool).await.unwrap().0["captured"].is_null());
        assert!(resolve("foreign-context",&tenant,identity.clone()).fetch_one(&pg.pool).await.unwrap().0["captured"].is_null());
        assert!(resolve(&context,"foreign-tenant",identity.clone()).fetch_one(&pg.pool).await.unwrap().0["captured"].is_null());
        if fixture_final_url!="https://example.org/" {
            let mut alias=identity.clone();alias["source_key"]="https://example.org/".into();
            assert!(resolve(&context,&tenant,alias).fetch_one(&pg.pool).await.unwrap().0["captured"].is_null());
        }
        assert!(resolve(&context,&tenant,identity).fetch_one(&reader_pool).await.is_err());
        assert_eq!(receipt(None,&register_child_run).fetch_one(&reader_pool).await.unwrap(),committed);
        assert!(receipt(None,&Uuid::new_v4().to_string()).fetch_one(&reader_pool).await.is_err());
        assert!(receipt(None,&register_child_run).fetch_one(&owner_pool).await.is_err());
        assert!(sqlx::query("SELECT * FROM pipeline.raw_source_registration_receipts_v1")
            .fetch_all(&reader_pool).await.is_err());
        let raw_count:i64=sqlx::query_scalar("SELECT count(*) FROM raw.pages
            WHERE source_observation->>'registration_dispatch_key'=$1")
            .bind(&register_dispatch).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(raw_count,1);
        assert!(sqlx::query("UPDATE raw.pages SET raw_html='changed' WHERE id=$1")
            .bind(inserted.page_id).execute(&pg.pool).await.is_err());
        assert!(sqlx::query("UPDATE raw.sections SET content_md='changed' WHERE id=$1")
            .bind(inserted.section_ids[0]).execute(&pg.pool).await.is_err());
        assert!(sqlx::query("DELETE FROM raw.sections WHERE id=$1")
            .bind(inserted.section_ids[0]).execute(&pg.pool).await.is_err());
        assert!(sqlx::query("INSERT INTO raw.sections(page_id,content_md) VALUES($1,'late section')")
            .bind(inserted.page_id).execute(&pg.pool).await.is_err());
        sqlx::query("UPDATE raw.pages SET processed=true WHERE id=$1")
            .bind(inserted.page_id).execute(&pg.pool).await.unwrap();
    }
    eprintln!("CI_PG_RAW_SOURCE_CAPTURE_READ_FENCE=PASS");
    eprintln!("CI_PG_RAW_SOURCE_REGISTRATION_ATOMIC_RECEIPT=PASS");
    eprintln!("CI_PG_RAW_SOURCE_CAPTURE_TIME_FENCE=PASS");
    eprintln!("CI_KNOWLEDGE_CAPTURED_SOURCE_RESOLUTION=PASS direct redirect_final_identity exact_snapshot exact_section foreign_scope no_direct_execute sql_fixture");
    for table in ["web_owner_attempts_v1","web_owner_receipts_v1"] {
        let query=sqlx::AssertSqlSafe(format!("SELECT count(*) FROM pipeline.{table}"));
        let count:i64=sqlx::query_scalar(query).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(count,4);
    }
    eprintln!("CI_PG_WEB_BOTH_OPERATIONS_ONE_PERMIT_RECEIPT=PASS");

    // SQL-only checkpoint and one-use effect fixture. Live capture and
    // Temporal History are exercised separately in the public HTTPS path.
    {
        use web_fetch_contracts::site_crawl::{
            CrawlContinuationRefV2, SiteCrawlRequestV2, WebSiteCrawlV2,
        };
        let crawl=SiteCrawlRequestV1 {
            seed:WebFetchRequestV1 {
                tenant_id:tenant.clone(),source_url:"https://example.org/".into(),
                allowed_hosts:BTreeSet::from(["example.org".into()]),
                max_response_bytes:1024,max_redirects:1,timeout_seconds:5,
            },
            max_pages:2,max_depth:1,max_total_bytes:2048,max_total_seconds:10,
        };
        let make_run=|resume_from:Option<CrawlContinuationRefV2>| {
            let contract=WebSiteCrawlV2::contract();
            let scope=RunScope{tenant_id:tenant.clone(),run_id:Uuid::new_v4().to_string()};
            let input=contract.inputs.keys().next().unwrap().clone();
            let external=ExternalArtifact {
                schema:contract.inputs[&input].clone(),scope:scope.clone(),
                provenance:"ci:sql-only-checkpoint".into(),
            };
            let mut catalog=ContractCatalog::default();
            catalog.register_contract(contract.clone()).unwrap();
            let plan=ExecutionPlan {
                schema_revision:PLAN_SCHEMA_REVISION,scope:scope.clone(),
                allowed_effects:contract.effects.clone(),
                external_artifacts:BTreeMap::from([("source".into(),external.clone())]),
                pinned_contracts:Vec::new(),
                nodes:vec![OperationNode{
                    instance:"one_step".into(),operation:contract.reference.clone(),
                    inputs:BTreeMap::from([(input,ArtifactBinding::External{artifact:"source".into()})]),
                    outputs:BTreeMap::from([("sources".into(),"result".into())]),
                    after:BTreeSet::new(),permitted_effects:contract.effects.clone(),
                }],hash:PlanHash(String::new()),
            }.seal(&catalog).unwrap();
            OperationDagRunV6{
                schema_revision:OPERATION_DAG_RUN_SCHEMA_REVISION_V6,plan,
                admitted:BTreeMap::from([("source".into(),AdmittedArtifactV1{
                    schema:external.schema,scope:scope.clone(),provenance:external.provenance,
                    payload:serde_json::to_vec(&SiteCrawlRequestV2{
                        crawl:crawl.clone(),resume_from,
                    }).unwrap(),
                })]),
                owner_commands:BTreeMap::from([("one_step".into(),OwnerCommandWireV1{
                    operation:contract.reference.clone(),owner:contract.owner.clone(),
                    contract_hash:contract.fingerprint().unwrap(),command_bytes:b"{}".to_vec(),
                })]),pinned_routes:Vec::new(),
            }
        };
        let authorize=async |run:&OperationDagRunV6,scope_context:&str| {
            let run_id=Uuid::parse_str(&run.plan.scope.run_id).unwrap();
            let bytes=serde_json::to_vec(run).unwrap();
            assert!(sqlx::query_scalar::<_,bool>(
                "SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
                .bind(run_id).bind(scope_context).bind("ci-web").bind(&bytes)
                .fetch_one(&start_pool).await.unwrap());
            bytes
        };
        let other_context=format!("ci-web-crawl-other-{marker}");
        sqlx::query("INSERT INTO kb.visa_contexts(context_key,country_code,visa_family,citizenship_code)
            VALUES($1,$2,'tourist','BY')")
            .bind(&other_context).bind(format!("Y{}",&marker[..8]))
            .execute(&pg.pool).await.unwrap();
        sqlx::query("INSERT INTO pipeline.tenant_context_ownership(context_key,tenant_id) VALUES($1,$2)")
            .bind(&other_context).bind(&tenant).execute(&pg.pool).await.unwrap();
        sqlx::query("INSERT INTO pipeline.site_architect_execution_policies_v1
            (start_role,context_key,tenant_id,principal_id,revision,allowed_effects,max_source_bytes,max_effect_dispatches,max_run_seconds)
            VALUES($1::name,$2,$3,'ci-web',1,ARRAY['web.site.crawl_and_persist'],524288,4,600)")
            .bind(&start_role).bind(&other_context).bind(&tenant).execute(&pg.pool).await.unwrap();
        for scope_context in [&context,&other_context] {
            sqlx::query("INSERT INTO pipeline.web_owner_policies_v1
                (role_name,tenant_id,context_key,operation_id,allowed_hosts,max_response_bytes,max_redirects,
                 timeout_seconds,max_pages,max_depth,max_total_bytes,max_total_seconds,expires_at)
                VALUES($1::name,$2,$3,'web.site.crawl',ARRAY['example.org'],1024,1,5,2,1,2048,10,
                    clock_timestamp()+interval '10 minutes')")
                .bind(&role).bind(&tenant).bind(scope_context).execute(&pg.pool).await.unwrap();
        }

        let prior=make_run(None);
        let prior_bytes=authorize(&prior,&context).await;
        let prior_id=Uuid::parse_str(&prior.plan.scope.run_id).unwrap();
        let prior_parent=Uuid::new_v4().to_string();
        let prior_child=Uuid::new_v4().to_string();
        let prior_dispatch=operation_protocol::owner_content_hash(prior_child.as_bytes());
        let prior_source=&prior.admitted.values().next().unwrap().payload;
        let parent_sha:String=sqlx::query_scalar("SELECT encode(public.digest($1::bytea,'sha256'),'hex')")
            .bind(&prior_bytes).fetch_one(&pg.pool).await.unwrap();
        let source_sha:String=sqlx::query_scalar("SELECT encode(public.digest($1::bytea,'sha256'),'hex')")
            .bind(prior_source).fetch_one(&pg.pool).await.unwrap();
        type Effect=(String,Option<Uuid>,Option<Vec<u8>>,Option<String>);
        let effect=|run:Uuid,parent:&str,child:&str,dispatch:&str,bytes:&[u8],
                    source:&[u8],subject:&str,claim:bool| {
            sqlx::query_as::<_,Effect>("SELECT state,send_permit,result,result_hash
                FROM pipeline.begin_web_crawl_effect_v2($1,$2,$3,$4,$5,$6,$7,$8,$9)")
                .bind(run).bind("one_step").bind(subject.to_owned()).bind(parent.to_owned())
                .bind(child.to_owned()).bind(dispatch.to_owned()).bind(bytes.to_vec())
                .bind(source.to_vec()).bind(claim)
        };
        let empty=(String::from("unclaimed"),None,None,None);
        assert_eq!(effect(prior_id,&prior_parent,&prior_child,&prior_dispatch,&prior_bytes,
            prior_source,&tenant,false).fetch_one(&owner_pool).await.unwrap(),empty);
        assert!(effect(prior_id,&prior_parent,&prior_child,&prior_dispatch,&prior_bytes,
            prior_source,&tenant,true).fetch_one(&reader_pool).await.is_err());
        let count:i64=sqlx::query_scalar("SELECT count(*) FROM pipeline.operation_dag_run_governance_v2
            WHERE canonical_run_id=$1").bind(prior_id).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(count,0);
        // Preclaim rollback does not burn an attempt or commit governance.
        let mut tx=owner_pool.begin().await.unwrap();
        let aborted=effect(prior_id,&prior_parent,&prior_child,&prior_dispatch,&prior_bytes,
            prior_source,&tenant,true).fetch_one(&mut *tx).await.unwrap();
        assert_eq!(aborted.0,"started");
        assert!(aborted.1.is_some());
        tx.rollback().await.unwrap();
        let mut tx=owner_pool.begin().await.unwrap();
        assert_eq!(effect(prior_id,&prior_parent,&prior_child,&prior_dispatch,&prior_bytes,
            prior_source,&tenant,false).fetch_one(&mut *tx).await.unwrap(),empty);
        let started=effect(prior_id,&prior_parent,&prior_child,&prior_dispatch,&prior_bytes,
            prior_source,&tenant,true).fetch_one(&mut *tx).await.unwrap();
        assert_eq!(started.0,"started");
        let nonce=started.1.unwrap();
        assert_ne!(Some(nonce),aborted.1);
        assert_eq!((started.2,started.3),(None,None));
        tx.commit().await.unwrap();
        let uncertain=(String::from("uncertain"),None,None,None);
        for claim in [false,true] {
            assert_eq!(effect(prior_id,&prior_parent,&prior_child,&prior_dispatch,&prior_bytes,
                prior_source,&tenant,claim).fetch_one(&owner_pool).await.unwrap(),uncertain);
        }
        let revision:i32=sqlx::query_scalar("SELECT operation_revision FROM pipeline.web_owner_attempts_v1
            WHERE dispatch_key=$1").bind(&prior_dispatch).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(revision,2);
        let opaque=b"sql-only previous checkpoint; not a verified crawl".to_vec();
        let reference=CrawlContinuationRefV2{
            dispatch_key:prior_dispatch.clone(),
            result_content_hash:operation_protocol::owner_content_hash(&opaque),
        };
        let current=make_run(Some(reference.clone()));
        let current_bytes=authorize(&current,&context).await;
        let current_id=Uuid::parse_str(&current.plan.scope.run_id).unwrap();
        let current_parent=Uuid::new_v4().to_string();
        let current_child=Uuid::new_v4().to_string();
        let current_dispatch=operation_protocol::owner_content_hash(current_child.as_bytes());
        let current_source=&current.admitted.values().next().unwrap().payload;
        type Checkpoint=(Uuid,String,String,String,Vec<u8>,String,String,String);
        let read=|run:Uuid,parent:&str,bytes:&[u8],source:&[u8],subject:&str| {
            sqlx::query_as::<_,Checkpoint>("SELECT previous_run_id,previous_parent_run,
                previous_child_run,previous_instance,previous_result,previous_sha256,
                previous_parent_sha256,previous_source_sha256
                FROM pipeline.read_web_crawl_checkpoint_v2($1,$2,$3,$4,$5,$6)")
                .bind(run).bind("one_step").bind(subject.to_owned()).bind(parent.to_owned())
                .bind(bytes.to_vec()).bind(source.to_vec())
        };
        // An uncertain previous attempt never yields bytes or a fresh permit.
        assert!(read(current_id,&current_parent,&current_bytes,current_source,&tenant)
            .fetch_one(&owner_pool).await.is_err());
        assert!(effect(current_id,&current_parent,&current_child,&current_dispatch,&current_bytes,
            current_source,&tenant,true).fetch_one(&owner_pool).await.is_err());
        let sha:String=sqlx::query_scalar("SELECT pipeline.confirm_web_owner_effect_v1($1,$2,$3)")
            .bind(&prior_dispatch).bind(nonce).bind(&opaque).fetch_one(&owner_pool).await.unwrap();
        let expected=(prior_id,prior_parent.clone(),prior_child.clone(),"one_step".to_string(),
            opaque.clone(),sha.clone(),parent_sha.clone(),source_sha.clone());
        assert_eq!(read(current_id,&current_parent,&current_bytes,current_source,&tenant)
            .fetch_one(&owner_pool).await.unwrap(),expected);
        let changed_source=serde_json::to_vec(&SiteCrawlRequestV2{
            crawl:crawl.clone(),resume_from:Some(CrawlContinuationRefV2{
                dispatch_key:prior_dispatch.clone(),result_content_hash:"c".repeat(64),
            }),
        }).unwrap();
        assert!(read(current_id,&current_parent,&current_bytes,&changed_source,&tenant)
            .fetch_one(&owner_pool).await.is_err());
        assert!(read(current_id,&current_parent,&current_bytes,current_source,"foreign-tenant")
            .fetch_one(&owner_pool).await.is_err());
        assert!(read(current_id,&current_parent,&current_bytes,current_source,&tenant)
            .fetch_one(&reader_pool).await.is_err());
        assert!(read(current_id,&Uuid::new_v4().to_string(),&current_bytes,current_source,&tenant)
            .fetch_one(&owner_pool).await.is_err());

        // Valid installed Start and policy in another context are not enough
        // to expose the same tenant's earlier checkpoint.
        let other=make_run(Some(reference.clone()));
        let other_bytes=authorize(&other,&other_context).await;
        let other_source=&other.admitted.values().next().unwrap().payload;
        assert!(read(Uuid::parse_str(&other.plan.scope.run_id).unwrap(),&Uuid::new_v4().to_string(),
            &other_bytes,other_source,&tenant).fetch_one(&owner_pool).await.is_err());
        let legacy_dispatch:String=sqlx::query_scalar("SELECT dispatch_key
            FROM pipeline.web_owner_attempts_v1 WHERE operation_id='web.site.crawl' AND operation_revision=1")
            .fetch_one(&pg.pool).await.unwrap();
        let legacy=make_run(Some(CrawlContinuationRefV2{
            dispatch_key:legacy_dispatch,result_content_hash:"a".repeat(64),
        }));
        let legacy_bytes=authorize(&legacy,&context).await;
        assert!(read(Uuid::parse_str(&legacy.plan.scope.run_id).unwrap(),&Uuid::new_v4().to_string(),
            &legacy_bytes,&legacy.admitted.values().next().unwrap().payload,&tenant)
            .fetch_one(&owner_pool).await.is_err());
        // NULL remains explicitly unknown, not a way to infer @2 from the
        // operation ID or from caller-supplied result bytes.
        let unknown_dispatch=operation_protocol::owner_content_hash(b"sql-only legacy unknown revision");
        let unknown_nonce:Uuid=sqlx::query_scalar("INSERT INTO pipeline.web_owner_attempts_v1
            (run_id,instance_id,tenant_id,operation_id,parent_run,child_run,
             dispatch_key,source_sha256,policy_snapshot,started_by)
            VALUES($1,'legacy_unknown',$2,'web.site.crawl',$3,$4,$5,$6,'{}'::jsonb,$7::name)
            RETURNING send_nonce")
            .bind(prior_id).bind(&tenant).bind(&prior_parent).bind(Uuid::new_v4().to_string())
            .bind(&unknown_dispatch).bind(&source_sha).bind(&role).fetch_one(&pg.pool).await.unwrap();
        sqlx::query_scalar::<_,String>("SELECT pipeline.confirm_web_owner_effect_v1($1,$2,$3)")
            .bind(&unknown_dispatch).bind(unknown_nonce).bind(&opaque)
            .fetch_one(&owner_pool).await.unwrap();
        let unknown=make_run(Some(CrawlContinuationRefV2{
            dispatch_key:unknown_dispatch,result_content_hash:operation_protocol::owner_content_hash(&opaque),
        }));
        let unknown_bytes=authorize(&unknown,&context).await;
        assert!(read(Uuid::parse_str(&unknown.plan.scope.run_id).unwrap(),&Uuid::new_v4().to_string(),
            &unknown_bytes,&unknown.admitted.values().next().unwrap().payload,&tenant)
            .fetch_one(&owner_pool).await.is_err());
        // The older @1 entry point cannot issue an @2 permit.
        assert!(sqlx::query("SELECT * FROM pipeline.begin_web_owner_effect_v1($1,$2,$3,$4,$5,$6,$7,$8,$9)")
            .bind(current_id).bind("one_step").bind(&tenant).bind("web.site.crawl")
            .bind(&current_parent).bind(Uuid::new_v4().to_string()).bind("b".repeat(64))
            .bind(&current_bytes).bind(current_source).fetch_one(&owner_pool).await.is_err());
        let count:i64=sqlx::query_scalar("SELECT count(*) FROM pipeline.web_owner_attempts_v1 WHERE run_id=$1")
            .bind(current_id).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(count,0);
        // SQL checks exact scoped previous receipt even when called directly.
        assert!(effect(Uuid::parse_str(&other.plan.scope.run_id).unwrap(),&Uuid::new_v4().to_string(),
            &current_child,&current_dispatch,&other_bytes,other_source,&tenant,true)
            .fetch_one(&owner_pool).await.is_err());
        assert!(effect(current_id,&current_parent,&current_child,&current_dispatch,&current_bytes,
            &changed_source,&tenant,true).fetch_one(&owner_pool).await.is_err());
        let mut tx=owner_pool.begin().await.unwrap();
        assert_eq!(effect(current_id,&current_parent,&current_child,&current_dispatch,&current_bytes,
            current_source,&tenant,false).fetch_one(&mut *tx).await.unwrap(),empty);
        // The actual native caller must attest History/archive within this same
        // transaction before claim. This disposable fixture tests SQL only.
        let claimed=effect(current_id,&current_parent,&current_child,&current_dispatch,&current_bytes,
            current_source,&tenant,true).fetch_one(&mut *tx).await.unwrap();
        assert_eq!(claimed.0,"started");
        tx.commit().await.unwrap();
        let current_result=b"sql-only continuation receipt".to_vec();
        let current_sha:String=sqlx::query_scalar("SELECT pipeline.confirm_web_owner_effect_v1($1,$2,$3)")
            .bind(&current_dispatch).bind(claimed.1.unwrap()).bind(&current_result)
            .fetch_one(&owner_pool).await.unwrap();
        // Another independent admitted run stays uncertain after its permit.
        let lost=make_run(None);
        let lost_bytes=authorize(&lost,&context).await;
        let lost_id=Uuid::parse_str(&lost.plan.scope.run_id).unwrap();
        let lost_parent=Uuid::new_v4().to_string();
        let lost_child=Uuid::new_v4().to_string();
        let lost_dispatch=operation_protocol::owner_content_hash(lost_child.as_bytes());
        let lost_source=&lost.admitted.values().next().unwrap().payload;
        assert_eq!(effect(lost_id,&lost_parent,&lost_child,&lost_dispatch,&lost_bytes,
            lost_source,&tenant,true).fetch_one(&owner_pool).await.unwrap().0,"started");
        assert!(sqlx::query("UPDATE pipeline.web_owner_attempts_v1 SET operation_revision=1 WHERE dispatch_key=$1")
            .bind(&prior_dispatch).execute(&pg.pool).await.is_err());
        sqlx::query("DELETE FROM pipeline.web_owner_policies_v1 WHERE role_name=$1::name AND operation_id='web.site.crawl'")
            .bind(&role).execute(&pg.pool).await.unwrap();
        assert!(read(current_id,&current_parent,&current_bytes,current_source,&tenant)
            .fetch_one(&owner_pool).await.is_err());
        // No new egress policy or checkpoint read is needed to recover an
        // exact committed result. The uncertain attempt never gets a nonce.
        for claim in [false,true] {
            assert_eq!(effect(current_id,&current_parent,&current_child,&current_dispatch,&current_bytes,
                current_source,&tenant,claim).fetch_one(&owner_pool).await.unwrap(),
                ("confirmed".into(),None,Some(current_result.clone()),Some(current_sha.clone())));
            assert_eq!(effect(lost_id,&lost_parent,&lost_child,&lost_dispatch,&lost_bytes,
                lost_source,&tenant,claim).fetch_one(&owner_pool).await.unwrap(),uncertain);
        }
        assert!(effect(current_id,&current_parent,"wrong-child",&current_dispatch,&current_bytes,
            current_source,&tenant,false).fetch_one(&owner_pool).await.is_err());
        assert!(effect(current_id,&current_parent,&current_child,&current_dispatch,&current_bytes,
            current_source,"foreign-tenant",false).fetch_one(&owner_pool).await.is_err());
        let fresh=make_run(None);
        let fresh_bytes=authorize(&fresh,&context).await;
        let fresh_id=Uuid::parse_str(&fresh.plan.scope.run_id).unwrap();
        let fresh_parent=Uuid::new_v4().to_string();
        let fresh_source=&fresh.admitted.values().next().unwrap().payload;
        assert_eq!(effect(fresh_id,&fresh_parent,&lost_child,&"d".repeat(64),&fresh_bytes,
            fresh_source,&tenant,false).fetch_one(&owner_pool).await.unwrap(),empty);
        assert!(effect(fresh_id,&fresh_parent,&lost_child,&"d".repeat(64),&fresh_bytes,
            fresh_source,&tenant,true).fetch_one(&owner_pool).await.is_err());
        eprintln!("CI_PG_WEB_CRAWL_CHECKPOINT_V2_FENCE=PASS revision scope exact_start committed_only no_permit");
        eprintln!("CI_PG_WEB_CRAWL_EFFECT_V2_FENCE=PASS rollback one_permit exact_recovery revoked_egress uncertain_no_resend");
    }

    if !live_capture {
        return;
    }
    // Real public HTTPS positive acceptance. All five Web operations and
    // raw registration use separate one-node runs with independent authority.
    // No fabricated response, History, robots decision or archive.
    let web_contract=WebPublicPageFetchV1::contract();
    let pdf_contract=WebPublicPdfFetchV1::contract();
    let crawl_contract=WebSiteCrawlV1::contract();
    let availability_contract=ObserveAvailabilityV1::contract();
    // The SQL denial fixture revoked its policies. Explicitly provision
    // fresh context-bound policies for the real HTTPS acceptance.
    for contract in [&web_contract,&crawl_contract,&availability_contract] {
        let crawl=contract.reference==crawl_contract.reference;
        // PDF deliberately shares the page-fetch policy, not a second authority.
        let hosts=if contract.reference==web_contract.reference {
            vec!["example.org","www.w3.org"]
        } else if crawl {
            vec!["example.org","www.iana.org"]
        } else {vec!["example.org"]};
        sqlx::query("INSERT INTO pipeline.web_owner_policies_v1
            (role_name,tenant_id,context_key,operation_id,allowed_hosts,max_response_bytes,max_redirects,
             timeout_seconds,max_pages,max_depth,max_total_bytes,max_total_seconds,expires_at)
            VALUES($1::name,$2,$3,$4,$5::text[],65536,1,15,$6,$7,$8,30,
                clock_timestamp()+interval '10 minutes')")
            .bind(&role).bind(&tenant).bind(&context).bind(contract.reference.id.as_str())
            .bind(hosts).bind(if crawl {2_i16} else {1_i16}).bind(if crawl {1_i16} else {0_i16})
            .bind(if crawl {131072_i32} else {65536_i32}).execute(&pg.pool).await.unwrap();
    }

    let execute_admitted=async |contract:OperationContract,route:PinnedOwnerRouteV1,
        source_bytes:Vec<u8>| -> Result<(Uuid,OperationDagReceiptV1,String,Vec<u8>),String> {
        let run_id=Uuid::new_v4();
        let scope=RunScope{tenant_id:tenant.clone(),run_id:run_id.to_string()};
        let parent_id=operation_dag_parent_workflow_id_v2(&scope.run_id);
        let input=contract.inputs.keys().next().unwrap().clone();
        let output=contract.outputs.keys().next().unwrap().clone();
        let mut catalog=ContractCatalog::default();
        catalog.register_contract(contract.clone()).unwrap();
        let external=ExternalArtifact {
            schema:contract.inputs[&input].clone(),scope:scope.clone(),
            provenance:"live-ci:independent-typed-input".into(),
        };
        let plan=ExecutionPlan {
            schema_revision:PLAN_SCHEMA_REVISION,scope:scope.clone(),
            allowed_effects:contract.effects.clone(),
            external_artifacts:BTreeMap::from([("source".into(),external.clone())]),
            pinned_contracts:Vec::new(),
            nodes:vec![OperationNode{
                instance:"one_step".into(),operation:contract.reference.clone(),
                inputs:BTreeMap::from([(input,ArtifactBinding::External{artifact:"source".into()})]),
                outputs:BTreeMap::from([(output,"result".into())]),after:BTreeSet::new(),
                permitted_effects:contract.effects.clone(),
            }],hash:PlanHash(String::new()),
        }.seal(&catalog).unwrap();
        let run=OperationDagRunV6 {
            schema_revision:OPERATION_DAG_RUN_SCHEMA_REVISION_V6,plan,
            admitted:BTreeMap::from([("source".into(),AdmittedArtifactV1{
                schema:external.schema,scope:scope.clone(),provenance:external.provenance,
                payload:source_bytes,
            })]),owner_commands:BTreeMap::from([("one_step".into(),OwnerCommandWireV1{
                operation:contract.reference.clone(),owner:contract.owner.clone(),
                contract_hash:contract.fingerprint().unwrap(),command_bytes:b"{}".to_vec(),
            })]),pinned_routes:vec![route],
        };
        let registration=contract.reference==raw_contract.reference;
        // The same Start authority admits each independent Web and PG
        // run. Never insert an approval on behalf of the registration owner.
        assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
            .bind(run_id).bind(&context).bind("ci-web").bind(serde_json::to_vec(&run).unwrap())
            .fetch_one(&start_pool).await.unwrap());
        let parent=client.start_workflow(UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
            RawValue::from_value(&run,&PayloadConverter::serde_json()),
            WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2,&parent_id).build())
            .await.unwrap();
        let parent_run=parent.describe(WorkflowDescribeOptions::builder().build())
            .await.unwrap().run_id().to_owned();
        let events=parent.fetch_history(WorkflowFetchHistoryOptions::builder().build())
            .into_events().await.unwrap();
        let actual=events.iter().find_map(|e|match &e.attributes {
            Some(Attributes::WorkflowExecutionStartedEventAttributes(a))=>Some(a),_=>None,
        }).unwrap().input.as_ref().unwrap().payloads[0].data.clone();
        assert_eq!(actual,serde_json::to_vec(&run).unwrap());
        let result=timeout(Duration::from_secs(90),
            parent.get_result(WorkflowGetResultOptions::default()))
            .await.map_err(|_| "live native operation timeout".to_owned())?;
        let result = match result {
            Ok(result) => result,
            Err(error) => {
                let events = parent.fetch_history(WorkflowFetchHistoryOptions::builder().build())
                    .into_events().await.unwrap();
                for event in events {
                    if let Some(Attributes::ChildWorkflowExecutionFailedEventAttributes(failure)) = event.attributes {
                        if let Some(child) = failure.workflow_execution {
                            let child = client.get_workflow_handle::<UntypedWorkflow>(child.workflow_id);
                            let history = child.fetch_history(WorkflowFetchHistoryOptions::builder().build())
                                .to_json().await.unwrap();
                            if let Some(diagnostic) = owner_failure_diagnostic(&history) {
                                return Err(format!("{diagnostic:?}"));
                            }
                        }
                    }
                }
                return Err(error.to_string());
            }
        };
        let receipt:OperationDagReceiptV1=result.to_value(&PayloadConverter::serde_json());
        assert_eq!(receipt.order,vec!["one_step".into()]);
        let events=parent.fetch_history(WorkflowFetchHistoryOptions::builder().build())
            .into_events().await.unwrap();
        let children=events.iter().filter_map(|event|match &event.attributes {
            Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(a))=>
                a.workflow_execution.as_ref().map(|x|x.workflow_id.clone()),
            _=>None,
        }).collect::<Vec<_>>();
        assert_eq!(children.len(),2);
        let validation_history=gate_a_validation_history(&client,&run,&parent_run,&children[0]).await;
        fs::write(&files.history,validation_history).unwrap();
        let mut replay=Command::new(if registration {&pg_worker_bin} else {&worker_bin});
        replay.arg(if registration {"--replay-owner-history"} else {"--replay-history"});
        let result=replay.arg(&files.history)
            .env_remove("WEB_OWNER_DATABASE_URL").env_remove("WEB_OWNER_ARCHIVE_ROOT")
            .env_remove("PG_RAW_SOURCE_DATABASE_URL_FILE").env_remove("PG_EFFECT_WORKER_DATABASE_URL")
            .env_remove("DATABASE_URL").env("TEMPORAL_URL","http://127.0.0.1:1").output().unwrap();
        assert!(result.status.success(),"native ValidateOnly replay: {}",String::from_utf8_lossy(&result.stderr));
        assert!(String::from_utf8_lossy(&result.stdout).contains(if registration {
            "CI_TEMPORAL_PG_OWNER_REPLAY=PASS"
        } else {"CI_TEMPORAL_WEB_OWNER_REPLAY=PASS"}));
        gate_a_pg_child_readback(&client,&contract.reference,&receipt).await;
        gate_a_pg_evidence(&contract.reference,"validate_only_readback_and_replay");
        Ok((run_id,receipt,parent_run,actual))
    };

    let capture_request=WebFetchRequestV1{
        tenant_id:tenant.clone(),source_url:"https://example.org/".into(),
        allowed_hosts:BTreeSet::from(["example.org".into()]),
        max_response_bytes:65536,max_redirects:1,timeout_seconds:15,
    };
    let crawl_request=SiteCrawlRequestV1 {
        seed:capture_request.clone(),max_pages:2,max_depth:1,
        max_total_bytes:131072,max_total_seconds:30,
    };
    // Public W3C test document; exact host and the same bounded HTTPS policy.
    let pdf_request=WebFetchRequestV1 {
        source_url:"https://www.w3.org/WAI/ER/tests/xhtml/testfiles/resources/pdf/dummy.pdf".into(),
        allowed_hosts:BTreeSet::from(["www.w3.org".into()]),
        ..capture_request.clone()
    };
    let live_cases=[
        (web_contract.clone(),serde_json::to_vec(&capture_request).unwrap()),
        (pdf_contract.clone(),serde_json::to_vec(&pdf_request).unwrap()),
        (crawl_contract.clone(),serde_json::to_vec(&crawl_request).unwrap()),
        (WebSiteCrawlV2::contract(),serde_json::to_vec(&SiteCrawlRequestV2{crawl:crawl_request.clone(),resume_from:None}).unwrap()),
        (availability_contract.clone(),serde_json::to_vec(&AvailabilityRequestV1{probe:capture_request.clone()}).unwrap()),
    ];
    let mut capture_runs=BTreeSet::new();
    let mut registration_runs=BTreeSet::new();
    let mut capture_failures = Vec::new();
    for (contract,request_bytes) in live_cases {
        let operation=contract.reference.id.as_str().to_owned();
        let archive_before=fs::read_dir(&files.archive).unwrap().count();
        let (capture_run,captured,_,_)=match execute_admitted(
            contract.clone(),routes[&contract.reference].clone(),request_bytes.clone()).await {
                Ok(result) => result,
                Err(error) => {
                    let revision = contract.reference.revision;
                    eprintln!("LIVE_TEMPORAL_WEB_OPERATION=FAIL operation={operation}@{revision}: {error}");
                    capture_failures.push(format!("{operation}@{revision}"));
                    continue;
                }
            };
        assert!(capture_runs.insert(capture_run));
        let payload=&captured.artifacts[&"result".into()].payload;
        let capture_dispatch=captured.owner_results[&"one_step".into()].dispatch_execution_key.clone();
        let (receipt_operation,receipt_bytes,receipt_sha):(String,Vec<u8>,String)=sqlx::query_as(
            "SELECT a.operation_id,r.result_bytes,r.result_sha256
             FROM pipeline.web_owner_attempts_v1 a
             JOIN pipeline.web_owner_receipts_v1 r USING(dispatch_key)
             WHERE a.run_id=$1 AND a.dispatch_key=$2")
            .bind(capture_run).bind(&capture_dispatch).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(receipt_operation,operation);
        assert_eq!(&receipt_bytes,payload);
        // SQL receipt digest is SHA-256, whereas archive content identity
        // uses the operation protocol's BLAKE3 hash.
        let expected_sha:String=sqlx::query_scalar(
            "SELECT encode(public.digest($1::bytea,'sha256'),'hex')")
            .bind(payload.as_slice()).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(expected_sha,receipt_sha);
        let web_child=client.get_workflow_handle::<UntypedWorkflow>(
            captured.produced_evidence[&"result".into()].child_workflow_id.clone());
        let web_history=web_child.fetch_history(WorkflowFetchHistoryOptions::builder().build())
            .to_json().await.unwrap();
        assert_eq!(scheduled_temporal_activities(&web_history),
            vec!["execute_web_owner_v1".to_string()]);
        fs::write(&files.history,web_history).unwrap();
        let replay=Command::new(&worker_bin).arg("--replay-history").arg(&files.history)
            .env_remove("WEB_OWNER_DATABASE_URL").env_remove("WEB_OWNER_ARCHIVE_ROOT")
            .env("TEMPORAL_URL","http://127.0.0.1:1").output().unwrap();
        assert!(replay.status.success(),"successful {operation} SDK replay failed: {}",
            String::from_utf8_lossy(&replay.stderr));
        assert!(String::from_utf8_lossy(&replay.stdout).contains("CI_TEMPORAL_WEB_OWNER_REPLAY=PASS"));
        if operation=="monitoring.availability.observe" {
            let input:AvailabilityRequestV1=serde_json::from_slice(&request_bytes).unwrap();
            let observation:AvailabilityObservationV1=serde_json::from_slice(payload).unwrap();
            observation.validate(&input).unwrap();
            assert_eq!(observation.status,AvailabilityStatusV1::HttpSuccess);
            assert!(observation.http_status.is_some_and(|status|(200..=299).contains(&status)));
            assert_eq!(observation.final_url,"https://example.org/");
            assert_eq!(fs::read_dir(&files.archive).unwrap().count(),archive_before,
                "availability probe must not materialize an HTML archive");
            gate_a_pg_evidence(&contract.reference,"public_https_native_child_sql_receipt_both_replays");
            eprintln!("LIVE_TEMPORAL_WEB_OPERATION=PASS operation={operation}");
            continue;
        }
        let pdf_snapshot=if contract.reference==pdf_contract.reference {
            let snapshot:WebPdfSnapshotV1=serde_json::from_slice(payload).unwrap();
            assert_eq!(snapshot.tenant_id,tenant);
            assert_eq!(snapshot.source_url,pdf_request.source_url);
            assert_eq!(snapshot.final_url,pdf_request.source_url);
            let directory=format!("web-page-snapshots-v1/{}",blake3::hash(tenant.as_bytes()).to_hex());
            assert_eq!(snapshot.snapshot_key,format!("{directory}/{}.pdf",snapshot.content_hash));
            let original=fs::read(files.archive.join(&snapshot.snapshot_key)).unwrap();
            assert!(original.starts_with(b"%PDF-"));
            assert_eq!(original.len(),snapshot.body_bytes as usize);
            assert_eq!(operation_protocol::owner_content_hash(&original),snapshot.content_hash);
            assert!(snapshot.body_bytes<=pdf_request.max_response_bytes);
            Some(snapshot)
        } else {None};
        let (source_url,final_url,content_hash,body_bytes,captured_utc,captured_millis)=
            if let Some(snapshot)=&pdf_snapshot {
                (snapshot.source_url.clone(),snapshot.final_url.clone(),snapshot.content_hash.clone(),
                    snapshot.body_bytes,Some(snapshot.captured_at_utc.clone()),None)
            } else if operation=="web.public_page.fetch" {
                let snapshot:WebPageSnapshotV1=serde_json::from_slice(payload).unwrap();
                assert_eq!(snapshot.tenant_id,tenant);
                assert_eq!(snapshot.source_url,capture_request.source_url);
                (snapshot.source_url,snapshot.final_url,snapshot.content_hash,snapshot.body_bytes,
                    Some(snapshot.captured_at_utc),None)
            } else {
                let crawl:SiteCrawlResultV1=if contract.reference==WebSiteCrawlV2::contract().reference {
                    let inventory:SiteCrawlInventoryResultV2=serde_json::from_slice(payload).unwrap();
                    let input:SiteCrawlRequestV2=serde_json::from_slice(&request_bytes).unwrap();
                    inventory.validate_round(&input).unwrap();
                    assert_eq!(inventory.pages.len(),inventory.page_evidence.len());
                    assert!(inventory.page_evidence.iter().any(|e|e.target.depth==0 && e.status_code==200));
                    SiteCrawlResultV1{tenant_id:inventory.tenant_id,pages:inventory.pages,
                        progress:inventory.progress,stop:inventory.stop}
                } else {serde_json::from_slice(payload).unwrap()};
                assert_eq!(crawl.tenant_id,tenant);
                assert!(!crawl.pages.is_empty(),"live crawl must capture at least the seed");
                assert!(crawl.pages.len()<=usize::from(crawl_request.max_pages));
                assert!(crawl.progress.attempted_pages<=crawl_request.max_pages);
                assert!(crawl.progress.observed_body_bytes<=crawl_request.max_total_bytes);
                assert!(crawl.pages.iter().all(|page|page.target.depth<=crawl_request.max_depth
                    && page.body_bytes>0 && !page.snapshot_key.is_empty()
                    && !page.evidence_key.is_empty()));
                let seed=crawl.pages.into_iter().find(|page|page.target.depth==0
                    && page.target.url==crawl_request.seed.source_url).expect("live seed capture");
                (seed.target.url,seed.final_url,seed.content_hash,seed.body_bytes,None,
                    Some(i64::try_from(seed.captured_at_unix_millis).unwrap()))
            };
        assert!(body_bytes>0);
        gate_a_pg_evidence(&contract.reference,"public_https_native_child_sql_receipt_both_replays");
        eprintln!("LIVE_TEMPORAL_WEB_OPERATION=PASS operation={operation}");

        // Registration consumes a proven prior artifact in a distinct run.
        let locator=RawSourceCaptureV1{
            context_key:context.clone(),capture_dispatch_key:capture_dispatch,
            source_url,content_hash:content_hash.clone(),
        };
        let bytes=serde_json::to_vec(&locator).unwrap();
        let (run_id,registered,parent_run,parent_bytes)=match execute_admitted(
            raw_contract.clone(),raw_route.clone(),bytes.clone()).await {
                Ok(result) => result,
                Err(error) => {
                    eprintln!("LIVE_TEMPORAL_WEB_RAW_SOURCE_REGISTER=FAIL source={operation}: {error}");
                    capture_failures.push(format!("evidence.raw_source.register@1 from {operation}"));
                    continue;
                }
            };
        assert_ne!(run_id,capture_run);
        assert!(registration_runs.insert(run_id));
        let record:RawSourceRecordV1=serde_json::from_slice(&registered.artifacts[&"result".into()].payload).unwrap();
        assert!(record.matches_capture(&locator));
        assert_eq!(record.final_url,final_url);
        let (html,html_bytes,hash,stored_tenant,mime,content):
            (Option<String>,Option<i32>,String,String,String,serde_json::Value)=sqlx::query_as(
            "SELECT raw_html,raw_html_bytes,content_hash,tenant_id,content_type,content FROM raw.pages WHERE id=$1")
            .bind(record.page_id).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(stored_tenant,tenant);
        assert_eq!(hash,content_hash);
        if let Some(snapshot)=&pdf_snapshot {
            assert!(html.is_none() && html_bytes.is_none());
            assert_eq!(mime.split(';').next().unwrap().trim(),"application/pdf");
            assert_eq!(content["archive"],serde_json::json!({
                "snapshot_key":snapshot.snapshot_key,"evidence_key":snapshot.evidence_key,
                "content_hash":snapshot.content_hash,"body_bytes":snapshot.body_bytes
            }));
            assert!(!record.section_ids.is_empty());
        } else {
            let html=html.expect("HTML snapshot must retain its original text");
            assert_eq!(operation_protocol::owner_content_hash(html.as_bytes()),hash);
            assert_eq!(html.len(),body_bytes as usize);
            assert_eq!(html_bytes,Some(i32::try_from(body_bytes).unwrap()));
        }
        let mut resolved_text=String::new();
        for section_id in &record.section_ids {
            let identity=serde_json::json!({"source_key":record.final_url,
                "snapshot_ref":format!("pg-page:{}:{}",record.page_id,hash),
                "section_id":section_id.to_string()});
            let scope=serde_json::json!({"tenant_id":tenant,"site_key":"catalog","topic_key":"fees"});
            let resolved:sqlx::types::Json<serde_json::Value>=sqlx::query_scalar(
                "SELECT pipeline.resolve_knowledge_source_section_v1($1,$2,$3,$4)")
                .bind(&context).bind(&tenant).bind(sqlx::types::Json(scope))
                .bind(sqlx::types::Json(identity.clone())).fetch_one(&pg.pool).await.unwrap();
            assert_eq!(resolved.0["captured"]["source"],identity);
            let section_text=resolved.0["captured"]["text"].as_str().expect("registered section text");
            assert_eq!(resolved.0["captured_hash"],operation_protocol::owner_content_hash(section_text.as_bytes()));
            resolved_text.push_str(section_text);
            resolved_text.push(' ');
        }
        if pdf_snapshot.is_some() {
            let normalized=resolved_text.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(normalized.contains("Dummy PDF file"),"expected extracted W3C fixture text");
        }
        let exact_time:bool=sqlx::query_scalar(
            "SELECT snapshot_at=coalesce($2::text::timestamptz,
                 to_timestamp($3::bigint::double precision / 1000)) AND crawled_at=snapshot_at
             FROM raw.pages WHERE id=$1")
            .bind(record.page_id).bind(captured_utc).bind(captured_millis)
            .fetch_one(&pg.pool).await.unwrap();
        assert!(exact_time,"registration must preserve original capture time");
        let (receipt_id,page_id,sections,child_run,dispatch):(Uuid,i64,Vec<i64>,String,String)=sqlx::query_as(
            "SELECT receipt_id,page_id,section_ids,child_run,dispatch_key
             FROM pipeline.raw_source_registration_receipts_v1 WHERE run_id=$1")
            .bind(run_id).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(page_id,record.page_id);
        assert_eq!(sections,record.section_ids);
        assert_eq!(dispatch,registered.owner_results[&"one_step".into()].dispatch_execution_key);
        let replayed:(Uuid,i64,Vec<i64>,String)=sqlx::query_as(
            "SELECT * FROM pipeline.record_raw_source_registration_v1($1,$2,$3,$4,$5,$6,$7,$8,NULL)")
            .bind(run_id).bind("one_step").bind(&tenant).bind(&parent_run).bind(&child_run)
            .bind(&dispatch).bind(&parent_bytes).bind(&bytes).fetch_one(&reader_pool).await.unwrap();
        assert_eq!(replayed,(receipt_id,record.page_id,record.section_ids.clone(),record.final_url));
        let child=client.get_workflow_handle::<UntypedWorkflow>(
            registered.produced_evidence[&"result".into()].child_workflow_id.clone());
        let history=child.fetch_history(WorkflowFetchHistoryOptions::builder().build()).to_json().await.unwrap();
        assert_eq!(scheduled_temporal_activities(&history),
            vec!["execute_raw_source_registration_owner_v1".to_string()]);
        fs::write(&files.history,history).unwrap();
        let replay=Command::new(&pg_worker_bin).arg("--replay-owner-history").arg(&files.history)
            .env_remove("PG_RAW_SOURCE_DATABASE_URL_FILE").env_remove("PG_EFFECT_WORKER_DATABASE_URL")
            .env("TEMPORAL_URL","http://127.0.0.1:1").output().unwrap();
        assert!(replay.status.success(),"successful native raw owner SDK replay failed: {}",
            String::from_utf8_lossy(&replay.stderr));
        assert!(String::from_utf8_lossy(&replay.stdout).contains("CI_TEMPORAL_PG_OWNER_REPLAY=PASS"));
        gate_a_pg_evidence(&raw_contract.reference,"verified_archive_registration_sql_receipt_both_replays");
        eprintln!("LIVE_TEMPORAL_WEB_RAW_SOURCE_REGISTER=PASS source={operation}");
    }
    // The single-page example.org fixture cannot establish continuation.
    // Use a public, link-bearing seed with an independently authorized host.
    use web_fetch_contracts::site_crawl::{CrawlContinuationRefV2, CrawlStopV1};
    let contract = WebSiteCrawlV2::contract();
    let route = &routes[&contract.reference];
    let mut request = SiteCrawlRequestV2 {
        crawl: SiteCrawlRequestV1 {
            seed: WebFetchRequestV1 {
                source_url: "https://www.iana.org/domains/reserved".into(),
                allowed_hosts: BTreeSet::from(["www.iana.org".into()]),
                ..capture_request.clone()
            },
            max_pages: 1,
            ..crawl_request
        },
        resume_from: None,
    };
    let mut completed = BTreeSet::new();
    let mut next_target = None;
    for round in 1..=2 {
        let (run_id, receipt, _, _) = match execute_admitted(
            contract.clone(), route.clone(), serde_json::to_vec(&request).unwrap(),
        ).await {
            Ok(result) => result,
            Err(error) => {
                eprintln!("LIVE_TEMPORAL_WEB_CRAWL_CONTINUATION=FAIL round={round}: {error}");
                capture_failures.push(format!("web.site.crawl@2 round {round}"));
                break;
            }
        };
        let payload = &receipt.artifacts[&"result".into()].payload;
        let result: SiteCrawlInventoryResultV2 = serde_json::from_slice(payload).unwrap();
        result.validate_round(&request).unwrap();
        assert_eq!(result.progress.attempted_pages, 1);
        assert_eq!(result.pages.len(), 1, "round must archive a readable HTML page");
        let page = &result.pages[0];
        assert!(completed.insert(page.target.url.clone()), "round repeated a completed page");
        let bytes = fs::read(files.archive.join(&page.snapshot_key)).unwrap();
        assert_eq!(bytes.len(), page.body_bytes as usize);
        assert_eq!(blake3::hash(&bytes).to_hex().as_str(), page.content_hash);
        assert!(!std::str::from_utf8(&bytes).unwrap().trim().is_empty());
        let dispatch = &receipt.owner_results[&"one_step".into()].dispatch_execution_key;
        let (db_bytes, db_hash): (Vec<u8>, String) = sqlx::query_as(
            "SELECT r.result_bytes,r.result_sha256
             FROM pipeline.web_owner_attempts_v1 a
             JOIN pipeline.web_owner_receipts_v1 r USING(dispatch_key)
             WHERE a.run_id=$1 AND a.dispatch_key=$2",
        ).bind(run_id).bind(dispatch).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(&db_bytes, payload);
        let hash: String = sqlx::query_scalar("SELECT encode(public.digest($1::bytea,'sha256'),'hex')")
            .bind(payload.as_slice()).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(db_hash, hash);
        if round == 1 {
            assert_eq!(result.stop, CrawlStopV1::PageLimit);
            assert!(result.progress.queued_pages > 0);
            next_target = result.inventory.pending_order.first().cloned();
            request.resume_from = Some(CrawlContinuationRefV2 {
                dispatch_key: dispatch.clone(),
                result_content_hash: blake3::hash(payload).to_hex().to_string(),
            });
        } else {
            assert_eq!(Some(&page.target), next_target.as_ref());
            eprintln!("LIVE_TEMPORAL_WEB_CRAWL_CONTINUATION=PASS two_rounds distinct_archives exact_sql_receipts");
        }
    }
    assert!(capture_failures.is_empty(), "independent HTTPS cases failed: {capture_failures:?}");
    // One real HTTPS probe feeds both measurements in the same parent.
    // The SEO owner must independently attest the actual producer History.
    // This is a composition regression, not a one-node Gate A assertion.
    let (seo_bin,projection,projection_route)=live_projection.unwrap();
    let run_id=Uuid::new_v4();
    let scope=RunScope{tenant_id:tenant.clone(),run_id:run_id.to_string()};
    let probe=availability_contract;
    let mut catalog=ContractCatalog::default();
    catalog.register_contract(probe.clone()).unwrap();
    catalog.register_contract(projection.clone()).unwrap();
    let mut admitted=BTreeMap::new();
    let mut external_artifacts=BTreeMap::new();
    let mut nodes=Vec::new();
    let mut owner_commands=BTreeMap::new();
    for (instance,contract,selection) in [
        ("probe",&probe,serde_json::to_vec(&AvailabilityRequestV1{probe:capture_request}).unwrap()),
        ("availability",&projection,serde_json::to_vec(&serde_json::json!({
            "scope":{"tenant_id":tenant,"context_key":context},"metric":"availability"})).unwrap()),
        ("latency",&projection,serde_json::to_vec(&serde_json::json!({
            "scope":{"tenant_id":tenant,"context_key":context},"metric":"latency_ms"})).unwrap()),
    ] {
        let port=if instance=="probe" {"input"} else {"selection"};
        let artifact=format!("{instance}_request");
        let schema=contract.inputs[&port.into()].clone();
        external_artifacts.insert(artifact.as_str().into(),ExternalArtifact{
            schema:schema.clone(),scope:scope.clone(),provenance:"live-ci:monitoring-selection".into(),
        });
        admitted.insert(artifact.as_str().into(),AdmittedArtifactV1{
            schema,scope:scope.clone(),provenance:"live-ci:monitoring-selection".into(),payload:selection,
        });
        let mut inputs=BTreeMap::from([(port.into(),ArtifactBinding::External{artifact:artifact.as_str().into()})]);
        if instance!="probe" {
            inputs.insert("observation".into(),ArtifactBinding::Produced{
                producer:"probe".into(),port:"output".into(),artifact:"probe_result".into(),
            });
        }
        let output=format!("{instance}_result");
        nodes.push(OperationNode{
            instance:instance.into(),operation:contract.reference.clone(),inputs,
            outputs:BTreeMap::from([("output".into(),output.as_str().into())]),
            after:BTreeSet::new(),permitted_effects:contract.effects.clone(),
        });
        owner_commands.insert(instance.into(),OwnerCommandWireV1{
            operation:contract.reference.clone(),owner:contract.owner.clone(),
            contract_hash:contract.fingerprint().unwrap(),command_bytes:b"{}".to_vec(),
        });
    }
    let plan=ExecutionPlan{
        schema_revision:PLAN_SCHEMA_REVISION,scope:scope.clone(),
        allowed_effects:probe.effects.clone(),external_artifacts,pinned_contracts:Vec::new(),
        nodes,hash:PlanHash(String::new()),
    }.seal(&catalog).unwrap();
    let run=OperationDagRunV6{
        schema_revision:OPERATION_DAG_RUN_SCHEMA_REVISION_V6,plan,admitted,owner_commands,
        pinned_routes:vec![routes[&probe.reference].clone(),projection_route],
    };
    assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
        .bind(run_id).bind(&context).bind("ci-web").bind(serde_json::to_vec(&run).unwrap())
        .fetch_one(&start_pool).await.unwrap());
    let parent=client.start_workflow(UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
        RawValue::from_value(&run,&PayloadConverter::serde_json()),
        WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2,
            operation_dag_parent_workflow_id_v2(&scope.run_id)).build()).await.unwrap();
    let parent_run=parent.describe(WorkflowDescribeOptions::builder().build())
        .await.unwrap().run_id().to_owned();
    let result=timeout(Duration::from_secs(90),parent.get_result(WorkflowGetResultOptions::default()))
        .await.expect("live monitoring DAG timeout").expect("live monitoring DAG failed");
    let receipt:OperationDagReceiptV1=result.to_value(&PayloadConverter::serde_json());
    assert_eq!(receipt.order.len(),3);
    assert_eq!(receipt.order[0].as_str(),"probe");
    let upstream=&receipt.artifacts[&"probe_result".into()].payload;
    let observation:AvailabilityObservationV1=serde_json::from_slice(upstream).unwrap();
    let requested:AvailabilityRequestV1=serde_json::from_slice(&run.admitted[&"probe_request".into()].payload).unwrap();
    observation.validate(&requested).unwrap();
    assert_eq!(observation.status,AvailabilityStatusV1::HttpSuccess);
    let dispatch=&receipt.owner_results[&"probe".into()].dispatch_execution_key;
    let (sql_bytes,sql_sha):(Vec<u8>,String)=sqlx::query_as(
        "SELECT r.result_bytes,r.result_sha256 FROM pipeline.web_owner_attempts_v1 a
         JOIN pipeline.web_owner_receipts_v1 r USING(dispatch_key)
         WHERE a.run_id=$1 AND a.dispatch_key=$2")
        .bind(run_id).bind(dispatch).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(&sql_bytes,upstream);
    let expected_sha:String=sqlx::query_scalar("SELECT encode(public.digest($1::bytea,'sha256'),'hex')")
        .bind(upstream.as_slice()).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(sql_sha,expected_sha);
    use planning_contracts::monitoring::{MonitoringMetricV1,MonitoringPersistRequestV1,MonitoringProviderSourceV1};
    for (instance,metric,value) in [
        ("availability",MonitoringMetricV1::HttpProbeAvailability,1.0),
        ("latency",MonitoringMetricV1::HttpProbeLatencyMs,observation.elapsed_ms as f64),
    ] {
        let output=format!("{instance}_result");
        let payload=&receipt.artifacts[&output.as_str().into()].payload;
        let projected:MonitoringPersistRequestV1=serde_json::from_slice(payload).unwrap();
        projected.validate(&tenant).unwrap();
        assert_eq!(projected.scope.context_key,context);
        assert_eq!(projected.identity.subject,observation.final_url);
        assert_eq!(projected.identity.metric,metric);
        assert_eq!(projected.measurements.len(),1);
        assert_eq!(projected.measurements[0].sample.value,value);
        assert_eq!(projected.measurements[0].sample.observed_at_utc_seconds,
            observation.observed_at_utc_millis/1000);
        assert_eq!(projected.measurements[0].provider_source,Some(MonitoringProviderSourceV1::HttpProbe{
            run_id:scope.run_id.clone(),dispatch_key:dispatch.clone(),receipt_sha256:sql_sha.clone(),
        }));
        let owner=&receipt.owner_results[&instance.into()];
        let child=client.get_workflow_handle::<UntypedWorkflow>(
            operation_protocol::owner_child_workflow_id_v2(&owner.dispatch_execution_key));
        let actual:operation_protocol::OwnerResultV1=timeout(Duration::from_secs(90),child.get_result(WorkflowGetResultOptions::default()))
            .await.unwrap().unwrap().to_value(&PayloadConverter::serde_json());
        assert_eq!(operation_protocol::canonical_owner_result_hash(&actual).unwrap(),
            operation_protocol::canonical_owner_result_hash(owner).unwrap());
        let history=child.fetch_history(WorkflowFetchHistoryOptions::builder().build()).to_json().await.unwrap();
        assert_eq!(scheduled_temporal_activities(&history),
            vec!["attest_seo_steps_owner_history_v1".to_string()]);
        fs::write(&files.history,history).unwrap();
        let replay=Command::new(&seo_bin).arg("--replay-history").arg(&files.history)
            .env("WORKER_BUILD_ID",&build).env("TEMPORAL_OPERATION_DAG_CATALOG_PATH",&files.catalog)
            .env_remove("DATABASE_URL").env("TEMPORAL_URL","http://127.0.0.1:1").output().unwrap();
        assert!(replay.status.success(),"monitoring replay: {}",String::from_utf8_lossy(&replay.stderr));
        assert!(String::from_utf8_lossy(&replay.stdout).contains("CI_TEMPORAL_SEO_STEPS_PURE_OWNER_REPLAY=PASS"));
    }
    // ValidateOnly of both projections, with the exact Produced input binding.
    let events=parent.fetch_history(WorkflowFetchHistoryOptions::builder().build())
        .into_events().await.unwrap();
    let mut validated=BTreeSet::new();
    for event in events {
        let Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(start))=event.attributes else {continue};
        let child_id=start.workflow_execution.unwrap().workflow_id;
        if !child_id.starts_with("alegria-owner-validate-v1-") {continue}
        let child=client.get_workflow_handle::<UntypedWorkflow>(child_id);
        let history=child.fetch_history(WorkflowFetchHistoryOptions::builder().build()).to_json().await.unwrap();
        let decoded:History=serde_json::from_slice(&history).unwrap();
        let Some(Attributes::WorkflowExecutionStartedEventAttributes(start))=&decoded.events[0].attributes
            else {panic!("missing monitoring ValidateOnly start")};
        let request:operation_protocol::OwnerValidationRequestV1=
            serde_json::from_slice(&start.input.as_ref().unwrap().payloads[0].data).unwrap();
        if request.operation!=projection.reference {continue}
        request.verify_against_run(&run).unwrap();
        assert_eq!(request.parent.run_id,parent_run);
        assert_eq!(request.produced_input_ports,BTreeSet::from(["observation".into()]));
        assert!(validated.insert(request.instance.clone()));
        let result:operation_protocol::OwnerValidationResultV1=child.get_result(WorkflowGetResultOptions::default())
            .await.unwrap().to_value(&PayloadConverter::serde_json());
        result.verify_success(&request).unwrap();
        fs::write(&files.history,history).unwrap();
        let replay=Command::new(&seo_bin).arg("--replay-history").arg(&files.history)
            .env("WORKER_BUILD_ID",&build).env("TEMPORAL_OPERATION_DAG_CATALOG_PATH",&files.catalog)
            .env_remove("DATABASE_URL").env("TEMPORAL_URL","http://127.0.0.1:1").output().unwrap();
        assert!(replay.status.success(),"monitoring ValidateOnly replay: {}",String::from_utf8_lossy(&replay.stderr));
    }
    assert_eq!(validated,BTreeSet::from(["availability".into(),"latency".into()]));
    let attempts:i64=sqlx::query_scalar("SELECT count(*) FROM pipeline.web_owner_attempts_v1 WHERE run_id=$1")
        .bind(run_id).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(attempts,1);
    eprintln!("LIVE_TEMPORAL_WEB_MONITORING_PROJECTION=PASS one_probe two_metrics exact_sql_receipt independent_child_readback both_replays");

    assert_eq!(capture_runs.len(),5);
    assert_eq!(registration_runs.len(),4);
    assert!(capture_runs.is_disjoint(&registration_runs));
}
