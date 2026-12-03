// Real PostgreSQL policy confirmation and evidence observation. The
// independently credentialed reader has no SQL writes or curation rights.
#[tokio::test]
#[serial]
async fn pg_v3_truth_source_observation_independent_policy_and_exact_bytes() {
    use operation_protocol::{operation_dag_parent_workflow_id_v2, owner_content_hash, PlanHash, RunScope};
    use postgres_store::truth_source_observation::{
        observe_truth_source, observe_truth_source_for_run, TruthSourceObservationError as Error,
        TruthSourceRunRequestV1,
    };
    use truth_domain::operations::{
        BuildFactAssertionsInputV1, BuildFactAssertionsV1, ExtractedFactV1,
        FactApplicabilityV1, FactFreshnessV1, PureTruthOperation,
    };
    use truth_domain::truth_candidates::TruthParamValue;

    let pg = PostgresHarness::start().await.unwrap();
    sqlx::raw_sql(include_str!(
        "../../../../../db/migrations/20261203_0001_truth_source_policy_confirmation.sql"
    ))
    .execute(&pg.pool)
    .await
    .expect("apply forward-only Truth policy migration");

    // The existing business-root owner migrations are applied to the
    // disposable schema exactly as in the external-source PG acceptance.
    for migration in [
        include_str!("../../../../../db/migrations/20261125_0017_qdrant_mixed_owner_v2.sql"),
        include_str!("../../../../../db/migrations/20261125_0018_pg_generic_owner_v1.sql"),
        include_str!("../../../../../db/migrations/20261125_0019_qdrant_generic_owner_v3.sql"),
        include_str!("../../../../../db/migrations/20261125_0020_operation_dag_run_governance_v1.sql"),
        include_str!("../../../../../db/migrations/20261125_0021_pg_vector_projection_v1.sql"),
        include_str!("../../../../../db/migrations/20261125_0022_pg_owner_v2_admission.sql"),
        include_str!("../../../../../db/migrations/20261203_0002_truth_run_context_observation.sql"),
    ] {
        sqlx::raw_sql(migration).execute(&pg.pool).await.unwrap();
    }

    // Generic kitchen project, with no manufactured visa business record.
    let nonce = Uuid::new_v4().simple().to_string();
    let context = format!("kitchen-research:{nonce}");
    let tenant = format!("ci-kitchen-tenant-{nonce}");
    sqlx::query(
        "INSERT INTO pipeline.tenant_context_ownership(context_key,tenant_id) VALUES ($1,$2)",
    )
    .bind(&context)
    .bind(&tenant)
    .execute(&pg.pool)
    .await
    .expect("generic context ownership must not depend on a visa row");
    let is_visa: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM kb.visa_contexts WHERE context_key=$1)",
    )
    .bind(&context)
    .fetch_one(&pg.pool)
    .await
    .unwrap();
    assert!(!is_visa);
    let scope = RunScope {
        tenant_id: tenant.clone(),
        run_id: Uuid::new_v4().to_string(),
    };
    let curator = format!("truth_curator_{nonce}");
    let reader = format!("truth_reader_{nonce}");
    let foreign = format!("truth_foreign_{nonce}");
    let issuer = format!("truth_business_{nonce}");
    let password = "disposable_truth_source_policy_test";
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE ROLE {curator} LOGIN NOINHERIT PASSWORD '{password}';
         CREATE ROLE {reader} LOGIN NOINHERIT PASSWORD '{password}';
         CREATE ROLE {foreign} LOGIN NOINHERIT PASSWORD '{password}';
         CREATE ROLE {issuer} LOGIN NOINHERIT PASSWORD '{password}';
         GRANT USAGE ON SCHEMA pipeline TO {curator},{reader},{foreign},{issuer};
         GRANT INSERT,SELECT,UPDATE(revoked_at)
             ON pipeline.operation_dag_business_runs_v1 TO {issuer};
         GRANT EXECUTE ON FUNCTION pipeline.confirm_truth_source_policy_v1(TEXT,TEXT,TEXT,TEXT),
             pipeline.revoke_truth_source_policy_v1(TEXT,TEXT,UUID) TO {curator};
         GRANT EXECUTE ON FUNCTION pipeline.observe_truth_source_v1(TEXT,TEXT,BIGINT),
             pipeline.observe_truth_source_for_run_v1(TEXT,TEXT,UUID,TEXT,BIGINT)
             TO {reader},{foreign};"
    )))
    .execute(&pg.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO pipeline.tenant_role_ownership(role_name,tenant_id)
         VALUES ($1::name,$3),($2::name,$3),($4::name,'foreign-tenant'),($5::name,$3)",
    )
    .bind(&curator)
    .bind(&reader)
    .bind(&tenant)
    .bind(&foreign)
    .bind(&issuer)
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
    let curator_pool = sqlx::PgPool::connect(&login(&curator)).await.unwrap();
    let reader_pool = sqlx::PgPool::connect(&login(&reader)).await.unwrap();
    let foreign_pool = sqlx::PgPool::connect(&login(&foreign)).await.unwrap();
    let issuer_pool = sqlx::PgPool::connect(&login(&issuer)).await.unwrap();

    let source_key = format!("https://example.test/{nonce}/warranty");
    let section_text = "Furniture warranty is 5 years.";
    let html = format!("<html><p>{section_text}</p></html>");
    let page_hash = owner_content_hash(html.as_bytes());
    let section_hash = owner_content_hash(section_text.as_bytes());
    sqlx::query(
        "INSERT INTO kb.sources(source_key,source_type,source_label,authority_class,
             trust_level,independence_group_key,freshness_ttl_days)
         VALUES ($1,'government','test manufacturer','primary_authority',5,'manufacturer',14)",
    )
    .bind(&source_key)
    .execute(&pg.pool)
    .await
    .unwrap();
    let page_id: i64 = sqlx::query_scalar(
        "INSERT INTO raw.pages(url,domain,dtype,status_code,raw_html,raw_html_bytes,
                               content_hash,tenant_id,final_url,content_type)
         VALUES ($1,'example.test','html',200,$2,$3,$4,$5,$1,'text/html') RETURNING id",
    )
    .bind(&source_key)
    .bind(&html)
    .bind(html.len() as i32)
    .bind(&page_hash)
    .bind(&tenant)
    .fetch_one(&pg.pool)
    .await
    .unwrap();
    let section_id: i64 = sqlx::query_scalar(
        "INSERT INTO raw.sections(page_id,content_md,content_hash,tenant_id,
                                  section_order,heading_path,heading_level,section_type)
         VALUES ($1,$2,$3,$4,0,'root',0,'other') RETURNING id",
    )
    .bind(page_id)
    .bind(section_text)
    .bind(&section_hash)
    .bind(&tenant)
    .fetch_one(&pg.pool)
    .await
    .unwrap();

    // A crawler's registry labels alone cannot attest authority.
    assert!(matches!(
        observe_truth_source(&reader_pool, &scope, &context, section_id).await,
        Err(Error::PolicyNotConfirmed)
    ));
    let policy_hash: String = sqlx::query_scalar(
        "SELECT pipeline.truth_source_policy_hash_v1(s) FROM kb.sources s
          WHERE s.source_key=$1",
    )
    .bind(&source_key)
    .fetch_one(&pg.pool)
    .await
    .unwrap();
    let confirm_sql = "SELECT pipeline.confirm_truth_source_policy_v1($1,$2,$3,$4)";
    for (pool, hash) in [(&reader_pool, policy_hash.as_str()), (&curator_pool, "wrong")] {
        assert!(sqlx::query_scalar::<_, Uuid>(confirm_sql)
            .bind(&tenant)
            .bind(&context)
            .bind(&source_key)
            .bind(hash)
            .fetch_one(pool)
            .await
            .is_err());
    }
    let confirmation_id: Uuid = sqlx::query_scalar(confirm_sql)
        .bind(&tenant)
        .bind(&context)
        .bind(&source_key)
        .bind(&policy_hash)
        .fetch_one(&curator_pool)
        .await
        .unwrap();
    let observation = observe_truth_source(&reader_pool, &scope, &context, section_id)
        .await
        .unwrap();
    assert_eq!(observation.confirmation_id(), confirmation_id);
    assert_eq!(observation.policy_hash(), policy_hash);
    assert_eq!(observation.freshness(), FactFreshnessV1::Fresh);
    assert_eq!(observation.source().snapshot_ref, format!("pg-page:{page_id}:{page_hash}"));
    assert_eq!(observation.section_hash(), section_hash);
    assert_eq!(observation.policy().trust_level, 5);
    assert!(matches!(
        observe_truth_source(&foreign_pool, &scope, &context, section_id).await,
        Err(Error::ReaderDenied)
    ));
    assert!(matches!(
        observe_truth_source(&pg.pool, &scope, &context, section_id).await,
        Err(Error::ReaderDenied)
    ));

    // The reader cannot mint its own business root. A separate native
    // issuer registers a generic immutable plan, once for the whole run.
    let request = TruthSourceRunRequestV1 {
        scope: scope.clone(),
        context_key: context.clone(),
        plan_hash: PlanHash("a".repeat(64)),
        section_id,
    };
    assert!(matches!(
        observe_truth_source_for_run(&reader_pool, &request).await,
        Err(Error::BusinessRunDenied)
    ));
    let run_id = request.validate().unwrap();
    let parent_id = operation_dag_parent_workflow_id_v2(&scope.run_id);
    let issue_sql = "INSERT INTO pipeline.operation_dag_business_runs_v1
        (run_id,tenant_id,context_key,plan_hash,parent_workflow_id,expires_at)
        VALUES ($1,$2,$3,$4,$5,clock_timestamp()+interval '10 minutes')";
    assert!(sqlx::query(issue_sql)
        .bind(run_id)
        .bind(&tenant)
        .bind(&context)
        .bind(request.plan_hash.as_str())
        .bind(&parent_id)
        .execute(&reader_pool)
        .await
        .is_err());
    sqlx::query(issue_sql)
        .bind(run_id)
        .bind(&tenant)
        .bind(&context)
        .bind(request.plan_hash.as_str())
        .bind(&parent_id)
        .execute(&issuer_pool)
        .await
        .unwrap();
    let bound = observe_truth_source_for_run(&reader_pool, &request)
        .await
        .unwrap();
    assert_eq!(bound.plan_hash(), &request.plan_hash);
    assert_eq!(bound.observation().scope(), &scope);
    assert_eq!(bound.observation().context_key(), context.as_str());
    assert_eq!(bound.observation().confirmation_id(), confirmation_id);
    pg_v3_truth_source_native_temporal(
        &pg,
        &issuer_pool,
        &login(&reader),
        &tenant,
        &context,
        section_id,
        section_text,
        confirmation_id,
    )
    .await;

    let mut wrong = request.clone();
    wrong.plan_hash = PlanHash("b".repeat(64));
    assert!(matches!(
        observe_truth_source_for_run(&reader_pool, &wrong).await,
        Err(Error::BusinessRunDenied)
    ));
    wrong = request.clone();
    wrong.scope.run_id = Uuid::new_v4().to_string();
    assert!(matches!(
        observe_truth_source_for_run(&reader_pool, &wrong).await,
        Err(Error::BusinessRunDenied)
    ));
    wrong = request.clone();
    wrong.scope.run_id = "noncanonical".into();
    assert!(matches!(
        observe_truth_source_for_run(&reader_pool, &wrong).await,
        Err(Error::InvalidRequest)
    ));
    assert!(matches!(
        observe_truth_source_for_run(&foreign_pool, &request).await,
        Err(Error::ReaderDenied)
    ));
    // Reader cannot observe another tenant by substituting its own scope
    // and still requesting the original context.
    wrong = request.clone();
    wrong.scope.tenant_id = "foreign-tenant".into();
    assert!(matches!(
        observe_truth_source_for_run(&foreign_pool, &wrong).await,
        Err(Error::ReaderDenied)
    ));
    let expired = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO pipeline.operation_dag_business_runs_v1
            (run_id,tenant_id,context_key,plan_hash,parent_workflow_id,issued_at,expires_at)
         VALUES ($1,$2,$3,$4,$5,now()-interval '2 hours',now()-interval '1 hour')",
    )
    .bind(expired)
    .bind(&tenant)
    .bind(&context)
    .bind(request.plan_hash.as_str())
    .bind(operation_dag_parent_workflow_id_v2(&expired.to_string()))
    .execute(&issuer_pool)
    .await
    .unwrap();
    wrong = request.clone();
    wrong.scope.run_id = expired.to_string();
    assert!(matches!(
        observe_truth_source_for_run(&reader_pool, &wrong).await,
        Err(Error::BusinessRunDenied)
    ));
    sqlx::query("UPDATE pipeline.operation_dag_business_runs_v1 SET revoked_at=now() WHERE run_id=$1")
        .bind(run_id)
        .execute(&issuer_pool)
        .await
        .unwrap();
    assert!(matches!(
        observe_truth_source_for_run(&reader_pool, &request).await,
        Err(Error::BusinessRunDenied)
    ));

    let input = BuildFactAssertionsInputV1 {
        source: observation.source().clone(),
        raw_text: observation.section_text().to_owned(),
        facts: vec![ExtractedFactV1 {
            candidate_id: "warranty".into(),
            subject_key: "kitchen".into(),
            predicate_key: "warranty".into(),
            object: TruthParamValue::Integer(5),
            applicability: FactApplicabilityV1::Global,
            evidence_quote: section_text.into(),
            span_start: 0,
            span_end: section_text.len(),
            uncertainty_flags: Vec::new(),
        }],
    };
    let mut assertions = BuildFactAssertionsV1::evaluate(&input);
    observation.match_assertions(&assertions).unwrap();
    assertions.raw_text.push('!');
    assert!(matches!(
        observation.match_assertions(&assertions),
        Err(Error::AssertionMismatch)
    ));
    let mut forged = BuildFactAssertionsV1::evaluate(&input);
    forged.assertions[0].evidence_quote = "forged quote".into();
    assert!(matches!(
        observation.match_assertions(&forged),
        Err(Error::AssertionMismatch)
    ));

    sqlx::query("UPDATE raw.pages SET final_url='https://unconfirmed.test/' WHERE id=$1")
        .bind(page_id)
        .execute(&pg.pool)
        .await
        .unwrap();
    assert!(matches!(
        observe_truth_source(&reader_pool, &scope, &context, section_id).await,
        Err(Error::SourceUnavailable)
    ));
    sqlx::query("UPDATE raw.pages SET final_url=url WHERE id=$1")
        .bind(page_id)
        .execute(&pg.pool)
        .await
        .unwrap();

    sqlx::query("UPDATE raw.sections SET content_md='tampered' WHERE id=$1")
        .bind(section_id)
        .execute(&pg.pool)
        .await
        .unwrap();
    assert!(matches!(
        observe_truth_source(&reader_pool, &scope, &context, section_id).await,
        Err(Error::SnapshotHashMismatch)
    ));
    sqlx::query("UPDATE raw.sections SET content_md=$2 WHERE id=$1")
        .bind(section_id)
        .bind(section_text)
        .execute(&pg.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE raw.pages SET snapshot_at=now()-interval '30 days' WHERE id=$1")
        .bind(page_id)
        .execute(&pg.pool)
        .await
        .unwrap();
    let stale = observe_truth_source(&reader_pool, &scope, &context, section_id)
        .await
        .unwrap();
    assert_eq!(stale.freshness(), FactFreshnessV1::Stale);

    // Registry changes revoke, not merely hide, the old confirmation.
    for level in [1i32, 5] {
        sqlx::query("UPDATE kb.sources SET trust_level=$2 WHERE source_key=$1")
            .bind(&source_key)
            .bind(level)
            .execute(&pg.pool)
            .await
            .unwrap();
        assert!(matches!(
            observe_truth_source(&reader_pool, &scope, &context, section_id).await,
            Err(Error::PolicyNotConfirmed)
        ));
    }
    let revoked: bool = sqlx::query_scalar(
        "SELECT revoked_at IS NOT NULL FROM pipeline.truth_source_policy_confirmations_v1
         WHERE confirmation_id=$1",
    )
    .bind(confirmation_id)
    .fetch_one(&pg.pool)
    .await
    .unwrap();
    assert!(revoked);

    // Curator cannot independently read, even if mistakenly granted the
    // reader function; a raw-table writer cannot issue policy confirmation.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "GRANT EXECUTE ON FUNCTION pipeline.observe_truth_source_v1(TEXT,TEXT,BIGINT) TO {curator};"
    )))
    .execute(&pg.pool)
    .await
    .unwrap();
    assert!(matches!(
        observe_truth_source(&curator_pool, &scope, &context, section_id).await,
        Err(Error::ReaderDenied)
    ));
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "GRANT UPDATE(content_md) ON raw.sections TO {curator};"
    )))
    .execute(&pg.pool)
    .await
    .unwrap();
    assert!(sqlx::query_scalar::<_, Uuid>(confirm_sql)
        .bind(&tenant)
        .bind(&context)
        .bind(&source_key)
        .bind(&policy_hash)
        .fetch_one(&curator_pool)
        .await
        .is_err());
}


// Reuse the same real PostgreSQL fixture and mandatory shard. This runs the
// generic V2 parent and existing PG owner, no fake Activity or new service.
#[cfg(unix)]
async fn pg_v3_truth_source_native_temporal(
    pg: &PostgresHarness,
    issuer_pool: &sqlx::PgPool,
    reader_url: &str,
    tenant: &str,
    context_key: &str,
    section_id: i64,
    section_text: &str,
    confirmation_id: Uuid,
) {
    use operation_protocol::{
        operation_dag_parent_workflow_id_v2, AdmittedArtifactV1, ArtifactBinding, ContractCatalog,
        ExecutionPlan, ExternalArtifact, Operation, OperationContract, OperationDagReceiptV1,
        OperationDagRunV6, OperationNode, OwnerCommandWireV1, PinnedOwnerRouteV1, PlanHash, RunScope,
        OPERATION_DAG_PARENT_QUEUE_V2, OPERATION_DAG_PARENT_TYPE_V2,
        OPERATION_DAG_RUN_SCHEMA_REVISION_V6, PLAN_SCHEMA_REVISION,
    };
    use std::{collections::{BTreeMap, BTreeSet}, io::Write, os::unix::fs::OpenOptionsExt};
    use temporalio_common::data_converters::{PayloadConverter, RawValue};
    use truth_domain::{
        operation_owner_schema_json::pg_truth_source_owner_schema,
        source_observation_contract::{ObserveTruthSourceV1, TruthSourceLookupV1, TruthSourceObservationV1},
    };

    assert_eq!(env::var("GITHUB_ACTIONS").as_deref(), Ok("true"));
    assert_eq!(env::var("ALEGRIA_CI_ROOT_CATALOG_INSTALL_OK").as_deref(), Ok("true"));
    let build_id = env::var("GITHUB_SHA").expect("exact-source CI build");
    let worker_bin = pg_v3_effect_worker_binary();
    let parent_bin = PathBuf::from(
        env::var_os("INTEGRATION_EFFECT_DAG_WORKER_BIN")
            .expect("exact-source V2 parent binary"),
    );
    let export = Command::new(&worker_bin)
        .arg("--export-truth-source-catalog")
        .env("WORKER_BUILD_ID", &build_id)
        .output()
        .unwrap();
    assert!(export.status.success(), "PG owner structural export failed");
    let mut document: serde_json::Value = serde_json::from_slice(&export.stdout).unwrap();
    let entry = &document["entries"][0];
    let contract = ObserveTruthSourceV1::contract();
    assert_eq!(entry["contract"], serde_json::to_value(&contract).unwrap());
    assert_eq!(entry["owner_schema"], serde_json::to_value(pg_truth_source_owner_schema().unwrap()).unwrap());
    let route: PinnedOwnerRouteV1 = serde_json::from_value(entry["route"].clone()).unwrap();
    assert_eq!(route.build_id, build_id);
    let acquisition_bin = PathBuf::from(
        env::var_os("INTEGRATION_ACQUISITION_PURE_OWNER_BIN")
            .expect("exact-source Acquisition owner binary"),
    );
    let acquisition_export = Command::new(&acquisition_bin)
        .arg("--export-trusted-catalog-v3")
        .env("WORKER_BUILD_ID", &build_id)
        .output()
        .unwrap();
    assert!(acquisition_export.status.success(), "Acquisition catalog export failed");
    let acquisition_document: serde_json::Value =
        serde_json::from_slice(&acquisition_export.stdout).unwrap();
    let section_entry = acquisition_document["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["contract"]["reference"]["id"] == "acquisition.html.section")
        .unwrap();
    let section_contract: OperationContract =
        serde_json::from_value(section_entry["contract"].clone()).unwrap();
    let section_route: PinnedOwnerRouteV1 =
        serde_json::from_value(section_entry["route"].clone()).unwrap();
    assert_eq!(section_route.build_id, build_id);
    assert_eq!(contract.outputs[&"html_snapshot".into()], section_contract.inputs[&"source".into()]);
    document["entries"].as_array_mut().unwrap().push(section_entry.clone());

    // Keep the production root-owned catalog fence. The disposable CI
    // runner alone provisions /etc/alegria; never bypass trust in a worker.
    struct Files {
        catalog: PathBuf,
        dsn: PathBuf,
        source: PathBuf,
        history: PathBuf,
    }
    impl Drop for Files {
        fn drop(&mut self) {
            let _ = Command::new("sudo").args(["rm", "-f", "--"]).arg(&self.catalog).status();
            for path in [&self.dsn, &self.source, &self.history] {
                let _ = fs::remove_file(path);
            }
        }
    }
    let marker = Uuid::new_v4().simple().to_string();
    let files = Files {
        catalog: PathBuf::from(format!("/etc/alegria/ci-pg-truth-{marker}.json")),
        dsn: env::temp_dir().join(format!("ci-pg-truth-{marker}.dsn")),
        source: env::temp_dir().join(format!("ci-pg-truth-{marker}.json")),
        history: env::temp_dir().join(format!("ci-pg-truth-{marker}.history")),
    };
    fs::write(&files.source, serde_json::to_vec(&document).unwrap()).unwrap();
    assert!(Command::new("sudo")
        .args(["install", "-o", "root", "-g", "root", "-m", "0644"])
        .arg(&files.source)
        .arg(&files.catalog)
        .status()
        .unwrap()
        .success());
    fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&files.dsn)
        .unwrap()
        .write_all(reader_url.as_bytes())
        .unwrap();

    let (_effect_pool, effect_url) = pg_v3_unprivileged_effect_identity(pg).await;
    let temporal = TemporalHarness::start().await.expect("actual native Temporal");
    let _parent = ChildGuard {
        child: Command::new(&parent_bin)
            .env("ALLOW_OPERATION_DAG_V2_WITH_OWNER_VALIDATION", "true")
            .env("TEMPORAL_ORCHESTRATOR_TASK_QUEUE", OPERATION_DAG_PARENT_QUEUE_V2)
            .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH", &files.catalog)
            .env("WORKER_BUILD_ID", &build_id)
            .env("TEMPORAL_URL", &temporal.temporal_url)
            .env("TEMPORAL_NAMESPACE", &temporal.namespace)
            .env_remove("DATABASE_URL")
            .spawn()
            .expect("native V2 parent"),
    };
    let _owner = ChildGuard {
        child: Command::new(&worker_bin)
            .env("ALEGRIA_ENABLE_PG_EFFECT_V3", "true")
            .env("ALEGRIA_ENABLE_PG_OWNER_V1", "true")
            .env("PG_EFFECT_WORKER_DATABASE_URL", &effect_url)
            .env("PG_TRUTH_SOURCE_READER_DATABASE_URL_FILE", &files.dsn)
            .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH", &files.catalog)
            .env("WORKER_BUILD_ID", &build_id)
            .env("TEMPORAL_URL", &temporal.temporal_url)
            .env("TEMPORAL_NAMESPACE", &temporal.namespace)
            .env_remove("DATABASE_URL")
            .spawn()
            .expect("existing PG owner with independently credentialed reader"),
    };
    let _acquisition = ChildGuard {
        child: Command::new(&acquisition_bin)
            .env("ALEGRIA_ENABLE_ACQUISITION_PURE_OWNER_V1", "true")
            .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH", &files.catalog)
            .env("WORKER_BUILD_ID", &build_id)
            .env("TEMPORAL_URL", &temporal.temporal_url)
            .env("TEMPORAL_NAMESPACE", &temporal.namespace)
            .env_remove("DATABASE_URL")
            .spawn()
            .expect("independent Acquisition owner with shared HTML schema"),
    };
    let client = connect_client(
        &temporal.temporal_url,
        format!("ci-pg-truth-{marker}"),
        &temporal.namespace,
    )
    .await
    .unwrap();

    let make_run = |run_id: Uuid, lookup: Vec<u8>, compose: bool| {
        let scope = RunScope {
            tenant_id: tenant.into(),
            run_id: run_id.to_string(),
        };
        let mut contracts = ContractCatalog::default();
        contracts.register_contract(contract.clone()).unwrap();
        let meta = ExternalArtifact {
            schema: contract.inputs[&operation_protocol::PortId::from("lookup")].clone(),
            scope: scope.clone(),
            provenance: "ci:lookup-only".into(),
        };
        let mut nodes = vec![OperationNode {
                instance: "observe".into(),
                operation: contract.reference.clone(),
                inputs: BTreeMap::from([("lookup".into(), ArtifactBinding::External {
                    artifact: "lookup".into(),
                })]),
                outputs: BTreeMap::from([
                    ("observation".into(), "result".into()),
                    ("html_snapshot".into(), "html".into()),
                ]),
                after: BTreeSet::new(),
                permitted_effects: contract.effects.clone(),
            }];
        let mut commands = BTreeMap::from([("observe".into(), OwnerCommandWireV1 {
            operation: contract.reference.clone(),
            owner: contract.owner.clone(),
            contract_hash: contract.fingerprint().unwrap(),
            command_bytes: b"{}".to_vec(),
        })]);
        let mut routes = vec![route.clone()];
        if compose {
            contracts.register_contract(section_contract.clone()).unwrap();
            nodes.push(OperationNode {
                instance: "section".into(),
                operation: section_contract.reference.clone(),
                inputs: BTreeMap::from([("source".into(), ArtifactBinding::Produced {
                    producer: "observe".into(),
                    port: "html_snapshot".into(),
                    artifact: "html".into(),
                })]),
                outputs: BTreeMap::from([("sections".into(), "derived".into())]),
                after: BTreeSet::new(),
                permitted_effects: section_contract.effects.clone(),
            });
            commands.insert("section".into(), OwnerCommandWireV1 {
                operation: section_contract.reference.clone(),
                owner: section_contract.owner.clone(),
                contract_hash: section_contract.fingerprint().unwrap(),
                command_bytes: b"{}".to_vec(),
            });
            routes.push(section_route.clone());
            routes.sort_by(|left, right| left.operation.cmp(&right.operation));
        }
        let plan = ExecutionPlan {
            schema_revision: PLAN_SCHEMA_REVISION,
            scope: scope.clone(),
            allowed_effects: contract.effects.clone(),
            external_artifacts: BTreeMap::from([("lookup".into(), meta.clone())]),
            pinned_contracts: Vec::new(),
            nodes,
            hash: PlanHash(String::new()),
        }
        .seal(&contracts)
        .unwrap();
        OperationDagRunV6 {
            schema_revision: OPERATION_DAG_RUN_SCHEMA_REVISION_V6,
            plan,
            admitted: BTreeMap::from([("lookup".into(), AdmittedArtifactV1 {
                schema: meta.schema,
                scope,
                provenance: meta.provenance,
                payload: lookup,
            })]),
            owner_commands: commands,
            pinned_routes: routes,
        }
    };
    let lookup = serde_json::to_vec(&TruthSourceLookupV1 {
        context_key: context_key.into(),
        section_id,
    })
    .unwrap();
    let missing_root = make_run(Uuid::new_v4(), lookup.clone(), false);
    let missing = client.start_workflow(
        UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
        RawValue::from_value(&missing_root, &PayloadConverter::serde_json()),
        WorkflowStartOptions::new(
            OPERATION_DAG_PARENT_QUEUE_V2,
            operation_dag_parent_workflow_id_v2(&missing_root.plan.scope.run_id),
        ).build(),
    ).await.unwrap();
    let failed = timeout(
        Duration::from_secs(90),
        missing.get_result(WorkflowGetResultOptions::default()),
    )
    .await
    .expect("missing-root run must terminate");
    assert!(failed.is_err(), "native History alone is not business-root authority");

    let run_id = Uuid::new_v4();
    let run = make_run(run_id, lookup.clone(), true);
    let parent_id = operation_dag_parent_workflow_id_v2(&run.plan.scope.run_id);
    sqlx::query(
        "INSERT INTO pipeline.operation_dag_business_runs_v1
            (run_id,tenant_id,context_key,plan_hash,parent_workflow_id,expires_at)
         VALUES ($1,$2,$3,$4,$5,clock_timestamp()+interval '10 minutes')",
    )
    .bind(run_id)
    .bind(tenant)
    .bind(context_key)
    .bind(run.plan.hash.as_str())
    .bind(&parent_id)
    .execute(issuer_pool)
    .await
    .unwrap();
    let parent = client.start_workflow(
        UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
        RawValue::from_value(&run, &PayloadConverter::serde_json()),
        WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2, parent_id).build(),
    ).await.unwrap();
    let completed = timeout(
        Duration::from_secs(90),
        parent.get_result(WorkflowGetResultOptions::default()),
    )
    .await
    .expect("native PG reader timeout")
    .expect("native PG reader failed");
    let result: OperationDagReceiptV1 = completed.to_value(&PayloadConverter::serde_json());
    assert_eq!(result.order, vec!["observe".into(), "section".into()]);
    assert_eq!(result.plan_hash, run.plan.hash);
    let output: TruthSourceObservationV1 =
        serde_json::from_slice(&result.artifacts[&"result".into()].payload).unwrap();
    assert_eq!(output.context_key, context_key);
    assert_eq!(output.section_text, section_text);
    assert_eq!(output.confirmation_id, confirmation_id.to_string());
    assert_eq!(output.policy.trust_level, 5);
    assert_eq!(output.section_order, 0);
    assert_eq!(output.heading_path, "root");
    assert_eq!(output.heading_level, 0);
    assert_eq!(output.section_type, source_section_contracts::DocumentSectionTypeV1::Other);
    let captured: truth_domain::source_observation_contract::HtmlSnapshotV1 =
        serde_json::from_slice(&result.artifacts[&"html".into()].payload).unwrap();
    assert_eq!(captured.url, output.source.source_key);
    assert_eq!(captured.html, format!("<html><p>{section_text}</p></html>"));
    let page_hash = operation_protocol::owner_content_hash(captured.html.as_bytes());
    assert!(output.source.snapshot_ref.ends_with(&format!(":{page_hash}")));
    assert_eq!(result.artifacts[&"html".into()].scope, run.plan.scope);
    assert_eq!(result.artifacts[&"result".into()].scope, run.plan.scope);
    let proof = &result.produced_evidence[&"result".into()];
    assert_eq!(proof.payload_hash, operation_protocol::owner_content_hash(&result.artifacts[&"result".into()].payload));
    let child = client.get_workflow_handle::<UntypedWorkflow>(proof.child_workflow_id.clone());
    let history = child
        .fetch_history(WorkflowFetchHistoryOptions::builder().build())
        .to_json()
        .await
        .expect("actual PG observation child History");
    assert_eq!(scheduled_temporal_activities(&history), vec!["observe_truth_source_owner_v1".to_string()]);
    fs::write(&files.history, history).unwrap();
    let replay = Command::new(&worker_bin)
        .arg("--replay-owner-history")
        .arg(&files.history)
        .env_remove("PG_TRUTH_SOURCE_READER_DATABASE_URL_FILE")
        .env_remove("PG_EFFECT_WORKER_DATABASE_URL")
        .env("TEMPORAL_URL", "http://127.0.0.1:1")
        .output()
        .unwrap();
    assert!(replay.status.success(), "native PG observation SDK replay failed: {}", String::from_utf8_lossy(&replay.stderr));
    assert!(String::from_utf8_lossy(&replay.stdout).contains("CI_TEMPORAL_PG_OWNER_REPLAY=PASS"));
    eprintln!("CI_TEMPORAL_PG_TRUTH_SOURCE_OBSERVATION=PASS");

    // The actual Acquisition Child consumed the independently observed PG
    // snapshot, not an external literal or a hand-authored section result.
    let derived: source_section_contracts::DocumentSectionsV1 =
        serde_json::from_slice(&result.artifacts[&"derived".into()].payload).unwrap();
    assert_eq!(derived.sections.len(), 1);
    let section = &derived.sections[0];
    assert_eq!(section.content_md, output.section_text);
    assert_eq!(section.content_hash, output.section_hash);
    assert_eq!(section.section_order, output.section_order);
    assert_eq!(section.heading_path, output.heading_path);
    assert_eq!(section.heading_level, output.heading_level);
    assert!(matches!(section.section_type, source_section_contracts::DocumentSectionTypeV1::Other));
    truth_domain::source_derivation::match_section_derivation(&output, &derived).unwrap();
    // Exercise the pure TR-06 input transform against actual PG/Acquisition
    // outputs. TR-01 is local in this fixture; this is not a third owner E2E.
    {
        use truth_domain::{
            operations::{
                BuildFactAssertionsInputV1, BuildFactAssertionsV1, ExtractedFactV1,
                FactApplicabilityV1, FactCompletenessV1, PureTruthOperation,
            },
            source_derivation::{prepare_observed_adjudication, SourceDerivationInput},
            truth_candidates::TruthParamValue,
        };
        let assertions = BuildFactAssertionsV1::evaluate(&BuildFactAssertionsInputV1 {
            source: output.source.clone(),
            raw_text: output.section_text.clone(),
            facts: vec![ExtractedFactV1 {
                candidate_id: "native-source-warranty".into(),
                subject_key: "kitchen".into(),
                predicate_key: "warranty".into(),
                object: TruthParamValue::Integer(5),
                applicability: FactApplicabilityV1::Global,
                evidence_quote: output.section_text.clone(),
                span_start: 0,
                span_end: output.section_text.len(),
                uncertainty_flags: Vec::new(),
            }],
        });
        let prepared = prepare_observed_adjudication(
            context_key,
            &[SourceDerivationInput {
                observation: &output,
                sections: &derived,
                assertions: &assertions,
            }],
        )
        .unwrap();
        assert_eq!(prepared.context.assertion_freshness, output.freshness);
        assert_eq!(
            prepared.context.assertion_completeness,
            FactCompletenessV1::Unknown
        );
        assert_eq!(prepared.context.source_policy.len(), 1);
    }
    let derived_proof = &result.produced_evidence[&"derived".into()];
    let derived_child =
        client.get_workflow_handle::<UntypedWorkflow>(derived_proof.child_workflow_id.clone());
    let derived_history = derived_child
        .fetch_history(WorkflowFetchHistoryOptions::builder().build())
        .to_json()
        .await
        .expect("actual Acquisition section Child History");
    assert_eq!(
        scheduled_temporal_activities(&derived_history),
        vec!["attest_acquisition_pg_html_history_v1".to_string()]
    );
    fs::write(&files.history, derived_history).unwrap();
    let acquisition_replay = Command::new(&acquisition_bin)
        .arg("--replay-history")
        .arg(&files.history)
        .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH", &files.catalog)
        .env("WORKER_BUILD_ID", &build_id)
        .env_remove("DATABASE_URL")
        .env("TEMPORAL_URL", "http://127.0.0.1:1")
        .output()
        .unwrap();
    assert!(acquisition_replay.status.success(),
        "native Acquisition Produced SDK replay failed: {}",
        String::from_utf8_lossy(&acquisition_replay.stderr));
    eprintln!("CI_TEMPORAL_PG_ACQUISITION_HTML_COMPOSITION=PASS");

    // A coherent forged row (new text AND matching hash) can pass the raw
    // observer's byte-integrity checks. Only the actual Acquisition output
    // from the same captured HTML can detect this mismatch.
    let forged_text = "Furniture warranty is 99 years.";
    sqlx::query("UPDATE raw.sections SET content_md=$2,content_hash=$3 WHERE id=$1")
        .bind(section_id)
        .bind(forged_text)
        .bind(operation_protocol::owner_content_hash(forged_text.as_bytes()))
        .execute(&pg.pool)
        .await
        .unwrap();
    let forged_id = Uuid::new_v4();
    let forged_run = make_run(forged_id, lookup, true);
    let forged_parent_id = operation_dag_parent_workflow_id_v2(&forged_run.plan.scope.run_id);
    sqlx::query(
        "INSERT INTO pipeline.operation_dag_business_runs_v1
            (run_id,tenant_id,context_key,plan_hash,parent_workflow_id,expires_at)
         VALUES ($1,$2,$3,$4,$5,clock_timestamp()+interval '10 minutes')",
    )
    .bind(forged_id)
    .bind(tenant)
    .bind(context_key)
    .bind(forged_run.plan.hash.as_str())
    .bind(&forged_parent_id)
    .execute(issuer_pool)
    .await
    .unwrap();
    let forged_parent = client.start_workflow(
        UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
        RawValue::from_value(&forged_run, &PayloadConverter::serde_json()),
        WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2, forged_parent_id).build(),
    ).await.unwrap();
    let forged_completed = timeout(
        Duration::from_secs(90),
        forged_parent.get_result(WorkflowGetResultOptions::default()),
    )
    .await
    .expect("coherent-forgery observation timeout")
    .expect("observation reads stored bytes without claiming derivation");
    // Restore only the disposable fixture, not runtime state or deployment.
    sqlx::query("UPDATE raw.sections SET content_md=$2,content_hash=$3 WHERE id=$1")
        .bind(section_id)
        .bind(section_text)
        .bind(operation_protocol::owner_content_hash(section_text.as_bytes()))
        .execute(&pg.pool)
        .await
        .unwrap();
    let forged_receipt: OperationDagReceiptV1 =
        forged_completed.to_value(&PayloadConverter::serde_json());
    let forged_observation: TruthSourceObservationV1 =
        serde_json::from_slice(&forged_receipt.artifacts[&"result".into()].payload).unwrap();
    let actual_derived: source_section_contracts::DocumentSectionsV1 =
        serde_json::from_slice(&forged_receipt.artifacts[&"derived".into()].payload).unwrap();
    assert_eq!(forged_observation.section_text, forged_text);
    assert_eq!(actual_derived.sections[0].content_md, section_text);
    assert_eq!(
        truth_domain::source_derivation::match_section_derivation(
            &forged_observation,
            &actual_derived,
        ),
        Err(truth_domain::source_derivation::SourceDerivationErrorV1::TextMismatch),
    );
    eprintln!("CI_TRUTH_COHERENT_SECTION_FORGERY_REJECTED=PASS");
}

#[cfg(not(unix))]
async fn pg_v3_truth_source_native_temporal(
    _pg: &PostgresHarness,
    _issuer_pool: &sqlx::PgPool,
    _reader_url: &str,
    _tenant: &str,
    _context_key: &str,
    _section_id: i64,
    _section_text: &str,
    _confirmation_id: Uuid,
) {
    panic!("native PG Truth observation requires the existing trusted-catalog Unix owner fence");
}
