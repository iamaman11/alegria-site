// SQL-only physical authority regression for the deliberately opt-in V2 paid
// DataForSEO owner. This supplies fixture identity/History attestations after
// their respective independent issuers; it is NOT a live Temporal or paid API
// test. No provider request, secret, or billing occurs in this suite.

#[tokio::test]
#[serial]
async fn dataforseo_paid_owner_v2_requires_one_use_budget_and_never_reposts_unknown() {
    let pg = PostgresHarness::start().await.expect("disposable PostgreSQL");
    for (label, migration) in [
        ("mixed owner", include_str!("../../../../../db/migrations/20261125_0017_qdrant_mixed_owner_v2.sql")),
        ("PG generic", include_str!("../../../../../db/migrations/20261125_0018_pg_generic_owner_v1.sql")),
        ("Qdrant generic", include_str!("../../../../../db/migrations/20261125_0019_qdrant_generic_owner_v3.sql")),
        ("V2 governance", include_str!("../../../../../db/migrations/20261125_0020_operation_dag_run_governance_v1.sql")),
        ("PG vector", include_str!("../../../../../db/migrations/20261125_0021_pg_vector_projection_v1.sql")),
        ("PG V2 admission", include_str!("../../../../../db/migrations/20261125_0022_pg_owner_v2_admission.sql")),
        ("Qdrant V2 admission", include_str!("../../../../../db/migrations/20261125_0023_qdrant_owner_v2_admission.sql")),
        ("DataForSEO stub V1", include_str!("../../../../../db/migrations/20261127_0001_dataforseo_owner_v1_admission.sql")),
        ("source attestations", include_str!("../../../../../db/migrations/20261127_0002_operation_dag_external_source_attestation_v1.sql")),
        ("user one-use grant", include_str!("../../../../../db/migrations/20261127_0003_operation_dag_one_step_request_grants_v1.sql")),
        ("DataForSEO paid V2", include_str!("../../../../../db/migrations/20261128_0001_dataforseo_paid_owner_v2.sql")),
        ("SERP snapshot persistence", include_str!("../../../../../db/migrations/20261204_0007_native_serp_snapshot_persist.sql")),
        ("paid evidence readback", include_str!("../../../../../db/migrations/20261204_0011_dataforseo_paid_evidence_readback.sql")),
        ("shared demand ledger", include_str!("../../../../../db/migrations/20261206_0001_dataforseo_demand_shared_ledger.sql")),
        ("monitoring rank receipt", include_str!("../../../../../db/migrations/20261213_0005_monitoring_dataforseo_receipt.sql")),
        ("monitoring paid receipt and demand projection", include_str!("../../../../../db/migrations/20261213_0008_monitoring_dataforseo_demand_receipt.sql")),
        ("monitoring receipt-derived request", include_str!("../../../../../db/migrations/20261213_0011_monitoring_dataforseo_projection.sql")),
        ("authored knowledge schema", include_str!("../../../../../db/migrations/20261207_0009_authored_knowledge_schema.sql")),
        ("installed execution policy", include_str!("../../../../../db/migrations/20261208_0001_installed_execution_policy.sql")),
        ("installed DataForSEO budget", include_str!("../../../../../db/migrations/20261213_0007_dataforseo_installed_budget.sql")),
        ("installed DataForSEO archive", include_str!("../../../../../db/migrations/20261213_0016_dataforseo_installed_archive_read.sql")),
        ("produced input History", include_str!("../../../../../db/migrations/20261208_0013_produced_input_history.sql")),
        ("monitoring projection owner", include_str!("../../../../../db/migrations/20261213_0012_monitoring_dataforseo_owner.sql")),
        ("fresh paid projection", include_str!("../../../../../db/migrations/20261213_0013_monitoring_dataforseo_fresh.sql")),
    ] {
        sqlx::raw_sql(migration).execute(&pg.pool).await
            .unwrap_or_else(|error| panic!("{label} migration failed: {error}"));
    }

    let suffix = Uuid::new_v4().simple().to_string();
    let tenant = format!("paid-tenant-{suffix}");
    let context = format!("paid-context-{suffix}");
    let approver = format!("paid_approver_{suffix}");
    let grant_issuer = format!("paid_grant_issuer_{suffix}");
    let starter = format!("paid_start_{suffix}");
    let business = format!("paid_business_{suffix}");
    let governance = format!("paid_governance_{suffix}");
    let paid_issuer = format!("paid_effect_issuer_{suffix}");
    let worker = format!("paid_effect_worker_{suffix}");
    let snapshot_writer = format!("serp_writer_{suffix}");
    let reader = format!("paid_projection_reader_{suffix}");
    let foreign = format!("paid_foreign_{suffix}");
    let history = format!("paid_history_{suffix}");
    const PASSWORD: &str = "disposable_paid_owner_test_password";

    let roles = [
        &approver, &grant_issuer, &starter, &business,
        &governance, &paid_issuer, &worker, &snapshot_writer, &reader, &history, &foreign,
    ];
    let create_roles = roles.iter().map(|r| format!(
        "CREATE ROLE {r} LOGIN NOINHERIT PASSWORD '{PASSWORD}';"
    )).collect::<Vec<_>>().join("\n");
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "{create_roles}\nGRANT CONNECT ON DATABASE alegria TO {};\nGRANT USAGE ON SCHEMA pipeline TO {};",
        roles.iter().map(|r| r.as_str()).collect::<Vec<_>>().join(","),
        roles.iter().map(|r| r.as_str()).collect::<Vec<_>>().join(","),
    )))
    .execute(&pg.pool).await.expect("independent paid-effect actors");
    for role in &roles[..10] {
        sqlx::query("INSERT INTO pipeline.tenant_role_ownership(role_name,tenant_id) VALUES ($1::name,$2)")
            .bind(role.as_str()).bind(&tenant).execute(&pg.pool).await.unwrap();
    }
    sqlx::query("INSERT INTO pipeline.tenant_role_ownership(role_name,tenant_id) VALUES ($1::name,$2)")
        .bind(&foreign).bind(format!("foreign-{suffix}"))
        .execute(&pg.pool).await.unwrap();
    const PREFIX: &str = "postgres://postgres:postgres_password@";
    assert!(pg.database_url.starts_with(PREFIX));
    let pool_for = |role: &str| sqlx::PgPool::connect_lazy(
        &pg.database_url.replacen(PREFIX, &format!("postgres://{role}:{PASSWORD}@"), 1)
    ).expect("role PostgreSQL URL");
    let approver_pg=pool_for(&approver);
    let grant_pg=pool_for(&grant_issuer);
    let start_pg=pool_for(&starter);
    let business_pg=pool_for(&business);
    let governance_pg=pool_for(&governance);
    let issuer_pg=pool_for(&paid_issuer);
    let worker_pg=pool_for(&worker);
    let snapshot_pg=pool_for(&snapshot_writer);
    let foreign_pg=pool_for(&foreign);
    let reader_pg=pool_for(&reader);
    let history_pg=pool_for(&history);

    let run_id=Uuid::new_v4();
    let request_id=Uuid::new_v4();
    let auth_id=Uuid::new_v4();
    let admission_id=Uuid::new_v4();
    let parent_workflow_id=format!("alegria-operation-dag-v2-{run_id}");
    let parent_run_id=format!("server-parent-paid-{run_id}");
    let parent_sha="a".repeat(64);
    let child_sha="b".repeat(64);
    let plan_hash="c".repeat(64);
    let command_hash="d".repeat(64);
    let input_hash="e".repeat(64);
    let dispatch_key="f".repeat(64);
    let instance="google_search";
    let child_workflow_id=format!("alegria-owner-operation-v2-{dispatch_key}");
    let child_run_id=format!("server-child-paid-{run_id}");
    // A concrete provider command and discovery are still fixture bytes:
    // this test exercises actual PostgreSQL, not a paid API or Temporal.
    let command=serde_json::to_vec(&serde_json::json!({
        "schema_revision":2,
        "scope":{"tenant_id":tenant,"run_id":run_id.to_string()},
        "keyword":"visa requirements","language_code":"en",
        "location_code":2840,"depth":10,"target":{"device":"desktop","os":"windows"},
        "max_cost_usd_micros":20000,
    })).unwrap();
    let expected=serde_json::json!({
        "schema_revision":1,
        "plan_hash":plan_hash,
        "command_hashes":{"google_search":command_hash},
        "source_payload_hashes":{},
    });
    let limits=serde_json::json!({
        "max_admitted_source_bytes":65536,
        "max_effect_dispatches":1,
        "max_provider_requests":1,
        "currency_code":"USD",
        "max_charge_minor_units":2,
    });
    let maxima=serde_json::json!({
        "max_admitted_source_bytes":524288,
        "max_effect_dispatches":1,
        "max_provider_requests":2,
        "currency_code":"USD",
        "max_charge_minor_units":10,
    });
    sqlx::query("INSERT INTO kb.visa_contexts(context_key,country_code,visa_family,citizenship_code) VALUES ($1,'ZZ','tourist','BY')")
        .bind(&context).execute(&pg.pool).await.unwrap();
    sqlx::query("INSERT INTO pipeline.tenant_context_ownership(context_key,tenant_id) VALUES ($1,$2)")
        .bind(&context).bind(&tenant).execute(&pg.pool).await.unwrap();

    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "GRANT INSERT ON pipeline.operation_dag_business_runs_v1 TO {business};
         GRANT INSERT ON pipeline.operation_dag_run_governance_v2 TO {governance};
         GRANT INSERT ON pipeline.operation_dag_one_step_request_approvals_v1 TO {approver};
         GRANT SELECT ON pipeline.operation_dag_one_step_request_approvals_v1,
             pipeline.operation_dag_one_step_principal_policies_v1 TO {grant_issuer};
         GRANT INSERT,SELECT ON pipeline.operation_dag_one_step_request_grants_v1 TO {grant_issuer};
         GRANT EXECUTE ON FUNCTION pipeline.one_step_limits_valid_v1(jsonb),
             pipeline.one_step_expected_valid_v1(jsonb,text) TO {approver},{grant_issuer};
         GRANT EXECUTE ON FUNCTION pipeline.reserve_operation_dag_one_step_request_v1(uuid,uuid,text,text,text,text,text,uuid),
             pipeline.mark_operation_dag_one_step_start_unknown_v1(uuid,uuid),
             pipeline.confirm_operation_dag_one_step_start_v1(uuid,uuid,text,text) TO {starter};
         GRANT INSERT ON pipeline.dataforseo_paid_owner_admissions_v2 TO {paid_issuer};
         GRANT EXECUTE ON FUNCTION pipeline.lookup_dataforseo_paid_owner_admission_v2(text,uuid,text,text,text,text,text,text,text,text,text,bigint),
             pipeline.begin_dataforseo_paid_owner_v2(uuid,bytea,text,bigint),
             pipeline.record_dataforseo_paid_task_v2(uuid,bytea,text,text,bytea,bigint),
             pipeline.read_dataforseo_paid_task_v2(uuid,bytea,text),
             pipeline.confirm_dataforseo_paid_owner_v2(uuid,bytea,text,text,bytea,bytea,bytea,bigint),
             pipeline.read_confirmed_dataforseo_paid_owner_receipt_v2(uuid,bytea,text) TO {worker};
         GRANT EXECUTE ON FUNCTION pipeline.lookup_dataforseo_paid_owner_admission_v2(text,uuid,text,text,text,text,text,text,text,text,text,bigint) TO {foreign};
         GRANT EXECUTE ON FUNCTION pipeline.read_dataforseo_paid_evidence_v2(uuid,bytea,text) TO {worker},{foreign};"
    )))
    .execute(&pg.pool).await.expect("explicit DBA capability grants");

    // The migration itself never grants a paid effect; even a tenant-bound
    // worker has no admission and no table write capability.
    let begin=|| sqlx::query_scalar::<_,String>(
        "SELECT pipeline.begin_dataforseo_paid_owner_v2($1,$2,$3,$4)"
    ).bind(admission_id).bind(&command).bind(&dispatch_key).bind(20000_i64);
    assert!(begin().fetch_one(&worker_pg).await.is_err());
    for table in [
        "pipeline.dataforseo_paid_owner_admissions_v2",
        "pipeline.dataforseo_paid_owner_attempts_v2",
        "pipeline.dataforseo_paid_owner_posted_tasks_v2",
        "pipeline.dataforseo_paid_owner_receipts_v2",
    ] {
        let can_write:bool=sqlx::query_scalar("SELECT has_table_privilege(session_user,$1,'INSERT')")
            .bind(table).fetch_one(&worker_pg).await.unwrap();
        assert!(!can_write,"worker cannot directly write {table}");
        let forced:bool=sqlx::query_scalar(
            "SELECT relforcerowsecurity FROM pg_class WHERE oid=$1::regclass"
        ).bind(table).fetch_one(&pg.pool).await.unwrap();
        assert!(forced,"paid owner {table} enforces FORCE RLS");
    }
    assert!(sqlx::query(
        "INSERT INTO pipeline.dataforseo_paid_owner_admissions_v2
         (admission_id,grant_request_id,run_id,tenant_id,context_key,
          operation_instance,plan_hash,dispatch_execution_key,
          parent_workflow_id,parent_workflow_run_id,child_workflow_id,
          child_workflow_run_id,child_started_event_id,parent_sha256,child_sha256,
          command_sha256,command_hash,input_hash,command_bytes,
          max_cost_usd_micros,expires_at)
         VALUES ($1,$2,$3,$4,$5,'google_search',$6,$7,$8,$9,$10,$11,
             17,$12,$13,encode(public.digest($14,'sha256'),'hex'),$15,$16,$14,
             20000,clock_timestamp()+interval '4 minutes')"
    ).bind(admission_id).bind(request_id).bind(run_id).bind(&tenant)
     .bind(&context).bind(&plan_hash).bind(&dispatch_key).bind(&parent_workflow_id)
     .bind(&parent_run_id).bind(&child_workflow_id).bind(&child_run_id)
     .bind(&parent_sha).bind(&child_sha).bind(&command).bind(&command_hash)
     .bind(&input_hash).execute(&issuer_pg).await.is_err(),
     "an issuer cannot fabricate paid authority before the exact user grant");

    sqlx::query(
        "INSERT INTO pipeline.operation_dag_business_runs_v1
         (run_id,tenant_id,context_key,plan_hash,parent_workflow_id,expires_at)
         VALUES ($1,$2,$3,$4,$5,clock_timestamp()+interval '15 minutes')"
    ).bind(run_id).bind(&tenant).bind(&context).bind(&plan_hash)
     .bind(&parent_workflow_id).execute(&business_pg).await.unwrap();
    sqlx::query(
        "INSERT INTO pipeline.operation_dag_one_step_principal_policies_v1
         (role_name,context_key,tenant_id,principal_id,policy_id,max_limits)
         VALUES ($1::name,$2,$3,'user-1','policy-paid',$4::jsonb)"
    ).bind(&approver).bind(&context).bind(&tenant).bind(maxima.to_string())
     .execute(&pg.pool).await.unwrap();
    sqlx::query(
        "INSERT INTO pipeline.operation_dag_one_step_start_principals_v1
         (role_name,context_key,tenant_id,principal_id,policy_id,max_limits)
         VALUES ($1::name,$2,$3,'user-1','policy-paid',$4::jsonb)"
    ).bind(&starter).bind(&context).bind(&tenant).bind(maxima.to_string())
     .execute(&pg.pool).await.unwrap();
    let auth_sql=
        "INSERT INTO pipeline.operation_dag_one_step_request_approvals_v1
           (authorization_event_id,request_id,run_id,tenant_id,principal_id,policy_id,
            context_key,operation_id,operation_revision,parent_workflow_id,
            plan_hash,expected_start,limits,expires_at)
         VALUES ($1,$2,$3,$4,'user-1','policy-paid',$5,
             $10,CASE WHEN $10='dataforseo.google_organic.search' THEN 2 ELSE 1 END,$6,$7,$8::jsonb,$9::jsonb,
             clock_timestamp()+interval '5 minutes')";
    sqlx::query(auth_sql)
        .bind(auth_id).bind(request_id).bind(run_id).bind(&tenant)
        .bind(&context).bind(&parent_workflow_id).bind(&plan_hash)
        .bind(expected.to_string()).bind(limits.to_string())
        .bind("dataforseo.google_organic.search")
        .execute(&approver_pg).await.unwrap();
    let grant_sql=
        "INSERT INTO pipeline.operation_dag_one_step_request_grants_v1
           (authorization_event_id,request_id,run_id,tenant_id,principal_id,policy_id,
            context_key,operation_id,operation_revision,parent_workflow_id,
            plan_hash,expected_start,limits,expires_at)
         VALUES ($1,$2,$3,$4,'user-1','policy-paid',$5,
             $10,CASE WHEN $10='dataforseo.google_organic.search' THEN 2 ELSE 1 END,$6,$7,$8::jsonb,$9::jsonb,
             clock_timestamp()+interval '4 minutes')";
    sqlx::query(grant_sql)
        .bind(auth_id).bind(request_id).bind(run_id).bind(&tenant)
        .bind(&context).bind(&parent_workflow_id).bind(&plan_hash)
        .bind(expected.to_string()).bind(limits.to_string())
        .bind("dataforseo.google_organic.search")
        .execute(&grant_pg).await.unwrap();
    let nonce=Uuid::new_v4();
    let reserved:bool=sqlx::query_scalar(
        "SELECT pipeline.reserve_operation_dag_one_step_request_v1($1,$2,$3,$4,$5,$6,$7,$8)"
    ).bind(request_id).bind(run_id).bind(&tenant).bind("user-1")
     .bind("policy-paid").bind(&context).bind(&plan_hash).bind(nonce)
     .fetch_one(&start_pg).await.unwrap();
    assert!(reserved);
    let unknown:bool=sqlx::query_scalar(
        "SELECT pipeline.mark_operation_dag_one_step_start_unknown_v1($1,$2)"
    ).bind(request_id).bind(nonce).fetch_one(&start_pg).await.unwrap();
    assert!(unknown);

    // SQL fixture for the independently verified SERVER parent History. The
    // test only exercises SQL grant reconciliation, not actual Temporal IO.
    sqlx::query(
        "INSERT INTO pipeline.operation_dag_run_governance_v2
           (parent_workflow_run_id,canonical_run_id,tenant_id,context_key,
            parent_workflow_id,parent_workflow_type,parent_task_queue,
            plan_hash,parent_start_sha256,expires_at)
         VALUES ($1,$2,$3,$4,$5,'AlegriaOperationDagV2Workflow',
             'alegria-operation-dag-v2',$6,$7,
             clock_timestamp()+interval '10 minutes')"
    ).bind(&parent_run_id).bind(run_id).bind(&tenant).bind(&context)
     .bind(&parent_workflow_id).bind(&plan_hash).bind(&parent_sha)
     .execute(&governance_pg).await.unwrap();
    let confirmed:bool=sqlx::query_scalar(
        "SELECT pipeline.confirm_operation_dag_one_step_start_v1($1,$2,$3,$4)"
    ).bind(request_id).bind(nonce).bind(&parent_run_id).bind(&parent_sha)
     .fetch_one(&start_pg).await.unwrap();
    assert!(confirmed,"only History-bound one-use Start may authorize paid issuer");

    let insert_paid=
        "INSERT INTO pipeline.dataforseo_paid_owner_admissions_v2
           (admission_id,grant_request_id,run_id,tenant_id,context_key,
            operation_instance,plan_hash,dispatch_execution_key,
            parent_workflow_id,parent_workflow_run_id,child_workflow_id,
            child_workflow_run_id,child_started_event_id,parent_sha256,child_sha256,
            command_sha256,command_hash,input_hash,command_bytes,
            max_cost_usd_micros,expires_at,operation_id)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,
             17,$13,$14,encode(public.digest($15,'sha256'),'hex'),$16,$17,$15,
             $18,clock_timestamp()+interval '3 minutes',$19)";
    assert!(sqlx::query(insert_paid)
        .bind(admission_id).bind(request_id).bind(run_id).bind(&tenant)
        .bind(&context).bind(instance).bind(&plan_hash).bind(&dispatch_key)
        .bind(&parent_workflow_id).bind(&parent_run_id).bind(&child_workflow_id)
        .bind(&child_run_id).bind(&parent_sha).bind(&child_sha).bind(&command)
        .bind(&command_hash).bind(&input_hash).bind(30000_i64)
        .bind("dataforseo.google_organic.search@2")
        .execute(&issuer_pg).await.is_err(),
        "one-step two-cent budget rejects a three-cent paid effect");
    // The SQL ledger now supports three actions but a SERP grant cannot be
    // relabeled as either demand operation. Test before the valid insertion.
    for operation in ["dataforseo.keyword_ideas.discover@1",
                      "dataforseo.keyword_metrics.query@1",
                      "dataforseo.google_organic.search@1"] {
        assert!(sqlx::query(insert_paid)
            .bind(admission_id).bind(request_id).bind(run_id).bind(&tenant)
            .bind(&context).bind(instance).bind(&plan_hash).bind(&dispatch_key)
            .bind(&parent_workflow_id).bind(&parent_run_id).bind(&child_workflow_id)
            .bind(&child_run_id).bind(&parent_sha).bind(&child_sha).bind(&command)
            .bind(&command_hash).bind(&input_hash).bind(20000_i64).bind(operation)
            .execute(&issuer_pg).await.is_err(),
            "a grant must bind the exact operation and revision");
    }
    sqlx::query(insert_paid)
        .bind(admission_id).bind(request_id).bind(run_id).bind(&tenant)
        .bind(&context).bind(instance).bind(&plan_hash).bind(&dispatch_key)
        .bind(&parent_workflow_id).bind(&parent_run_id).bind(&child_workflow_id)
        .bind(&child_run_id).bind(&parent_sha).bind(&child_sha).bind(&command)
        .bind(&command_hash).bind(&input_hash).bind(20000_i64)
        .bind("dataforseo.google_organic.search@2")
        .execute(&issuer_pg).await.expect("paid issuer requires exact user budget and History");
    let locate=||sqlx::query_scalar::<_,Option<Uuid>>(
        "SELECT pipeline.lookup_dataforseo_paid_owner_admission_v2(
          $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)"
    ).bind(&tenant).bind(run_id).bind(&plan_hash).bind(instance)
     .bind(&parent_workflow_id).bind(&parent_run_id).bind(&child_workflow_id)
     .bind(&child_run_id).bind(&dispatch_key).bind(&command_hash)
     .bind(&input_hash).bind(20000_i64);
    assert_eq!(locate().fetch_one(&worker_pg).await.unwrap(),Some(admission_id));
    assert!(locate().fetch_one(&foreign_pg).await.is_err(),
        "even if function is granted foreign login, cross-tenant access is denied");
    // SECURITY INVOKER insert triggers distinguish the table-owning definer
    // function from a direct worker SQL statement. Prove this still blocks
    // forged evidence after an operator ACCIDENTALLY grants table INSERT.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "GRANT INSERT ON pipeline.dataforseo_paid_owner_attempts_v2,
             pipeline.dataforseo_paid_owner_posted_tasks_v2 TO {worker};"
    )))
    .execute(&pg.pool).await.unwrap();
    assert!(sqlx::query(
        "INSERT INTO pipeline.dataforseo_paid_owner_attempts_v2(admission_id,tenant_id)
         VALUES ($1,$2)"
    ).bind(admission_id).bind(&tenant).execute(&worker_pg).await.is_err(),
        "accidental direct table INSERT must not bypass owner-only first-claim function");
    let direct_claim_count:i64=sqlx::query_scalar(
        "SELECT count(*) FROM pipeline.dataforseo_paid_owner_attempts_v2"
    ).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(direct_claim_count,0,
        "failed direct worker INSERT did not create an effect attempt");
    assert_eq!(begin().fetch_one(&worker_pg).await.unwrap(),"started");
    assert_eq!(begin().fetch_one(&worker_pg).await.unwrap(),"uncertain",
        "an interrupted paid POST never permits a second POST");
    assert!(sqlx::query(
        "INSERT INTO pipeline.dataforseo_paid_owner_posted_tasks_v2
         (admission_id,tenant_id,provider_task_id,provider_post_response_bytes,
          provider_post_sha256,post_reported_cost_usd_micros)
         VALUES($1,$2,'forged_paid_post',$3,encode(public.digest($3,'sha256'),'hex'),0)"
    ).bind(admission_id).bind(&tenant).bind(b"forged-provider-response".as_slice())
     .execute(&worker_pg).await.is_err(),
     "accidental direct table INSERT cannot fabricate a paid provider task");
    let oversized_post=vec![b'x';4*1024*1024+1];
    assert!(sqlx::query_scalar::<_,bool>(
        "SELECT pipeline.record_dataforseo_paid_task_v2($1,$2,$3,$4,$5,$6)"
    ).bind(admission_id).bind(&command).bind(&dispatch_key)
     .bind("paid_task_2").bind(&oversized_post).bind(10000_i64)
     .fetch_one(&worker_pg).await.is_err(),
     "Demand Live must not widen the original SERP POST bound");
    let post_raw=b"immutable-provider-http-response".to_vec();
    let posted:bool=sqlx::query_scalar(
        "SELECT pipeline.record_dataforseo_paid_task_v2($1,$2,$3,$4,$5,$6)"
    ).bind(admission_id).bind(&command).bind(&dispatch_key)
     .bind("paid_task_2").bind(&post_raw).bind(10000_i64)
     .fetch_one(&worker_pg).await.unwrap();
    assert!(posted);
    assert_eq!(begin().fetch_one(&worker_pg).await.unwrap(),"posted",
        "recorded provider task permits GET only");
    let task:String=sqlx::query_scalar(
        "SELECT pipeline.read_dataforseo_paid_task_v2($1,$2,$3)"
    ).bind(admission_id).bind(&command).bind(&dispatch_key)
     .fetch_one(&worker_pg).await.unwrap();
    assert_eq!(task,"paid_task_2");
    type PaidEvidence = (String,Vec<u8>,i64,Option<Vec<u8>>,Option<Vec<u8>>,Option<Vec<u8>>,Option<i64>);
    let read_evidence=||sqlx::query_as::<_,PaidEvidence>(
        "SELECT * FROM pipeline.read_dataforseo_paid_evidence_v2($1,$2,$3)"
    ).bind(admission_id).bind(&command).bind(&dispatch_key);
    assert!(read_evidence().fetch_one(&worker_pg).await.is_err(),
        "native readback rejects any accidentally granted ledger mutation");
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "REVOKE INSERT ON pipeline.dataforseo_paid_owner_attempts_v2,
             pipeline.dataforseo_paid_owner_posted_tasks_v2 FROM {worker};"
    ))).execute(&pg.pool).await.unwrap();
    let posted_evidence=read_evidence().fetch_one(&worker_pg).await.unwrap();
    assert_eq!(posted_evidence,("paid_task_2".into(),post_raw.clone(),10000,None,None,None,None));
    assert!(read_evidence().fetch_one(&foreign_pg).await.is_err());
    assert!(sqlx::query_as::<_,PaidEvidence>(
        "SELECT * FROM pipeline.read_dataforseo_paid_evidence_v2($1,$2,$3)"
    ).bind(admission_id).bind(b"modified-command".as_slice()).bind(&dispatch_key)
     .fetch_one(&worker_pg).await.is_err());
    assert!(sqlx::query_scalar::<_,bool>(
        "SELECT pipeline.record_dataforseo_paid_task_v2($1,$2,$3,$4,$5,$6)"
    ).bind(admission_id).bind(&command).bind(&dispatch_key)
     .bind("forged_other_task").bind(&post_raw).bind(10000_i64)
     .fetch_one(&worker_pg).await.is_err(),
     "posted provider task ID is immutable");
    let result_raw=br#"{"status_code":20000,"tasks":[{"status_code":20000,"id":"paid_task_2","cost":0.005,"data":{"keyword":"visa requirements","language_code":"en","location_code":2840,"depth":10,"device":"desktop","os":"windows"},"result":[{"items":[{"type":"organic","rank_group":1,"rank_absolute":3,"title":"Source fixture","url":"https://example.org/","description":"Discovery only"}]}]}]}"#.to_vec();
    let typed=serde_json::to_vec(&serde_json::json!({
        "schema_revision":2,"target":{"device":"desktop","os":"windows"},"source_status":"serp_discovery_only",
        "provider_task_id":"paid_task_2",
        "provider_response_hash":operation_protocol::owner_content_hash(&result_raw),
        "input_hash":operation_protocol::owner_content_hash(&command),
        "provider_reported_cost_usd_micros":15000,
        "organic_results":[{
            "rank":1,"title":"Source fixture","source_url":"https://example.org/",
            "domain_norm":"example.org","snippet":"Discovery only",
        }],
    })).unwrap();
    let receipt=serde_json::to_vec(&serde_json::json!({
        "dispatch_execution_key":dispatch_key,
        "outputs":{"organic_serp":{
            "schema":{"id":"dataforseo.google_organic.discovery","revision":2},
            "scope":{"tenant_id":tenant,"run_id":run_id.to_string()},
            "provenance":format!("dataforseo:paid-serp-discovery:{dispatch_key}"),
            "payload":typed
        }},
        "receipt_bytes":typed
    })).unwrap();
    let confirm=|cost:i64|sqlx::query_scalar::<_,bool>(
        "SELECT pipeline.confirm_dataforseo_paid_owner_v2($1,$2,$3,$4,$5,$6,$7,$8)"
    ).bind(admission_id).bind(&command).bind(&dispatch_key).bind("paid_task_2")
     .bind(&result_raw).bind(&typed).bind(&receipt).bind(cost);
    assert!(confirm(30000).fetch_one(&worker_pg).await.is_err(),
        "provider billing over admitted budget cannot be called confirmed");
    assert!(confirm(9999).fetch_one(&worker_pg).await.is_err(),
        "final charge cannot understate the immutable POST charge");
    let oversized_serp=vec![b'x';4*1024*1024+1];
    assert!(sqlx::query_scalar::<_,bool>(
        "SELECT pipeline.confirm_dataforseo_paid_owner_v2($1,$2,$3,$4,$5,$6,$7,$8)"
    ).bind(admission_id).bind(&command).bind(&dispatch_key).bind("paid_task_2")
     .bind(&oversized_serp).bind(&typed).bind(&receipt).bind(15000_i64)
     .fetch_one(&worker_pg).await.is_err(),
     "shared Demand storage must not widen SERP's original size limit");
    assert!(confirm(15000).fetch_one(&worker_pg).await.unwrap());
    assert!(confirm(15000).fetch_one(&worker_pg).await.unwrap(),
        "identical immutable owner receipt is idempotent");
    assert!(confirm(16000).fetch_one(&worker_pg).await.is_err(),
        "confirmed charge cannot be silently changed");
    assert_eq!(begin().fetch_one(&worker_pg).await.unwrap(),"confirmed");
    let saved:Vec<u8>=sqlx::query_scalar(
        "SELECT pipeline.read_confirmed_dataforseo_paid_owner_receipt_v2($1,$2,$3)"
    ).bind(admission_id).bind(&command).bind(&dispatch_key)
     .fetch_one(&worker_pg).await.unwrap();
    assert_eq!(saved,receipt);
    let complete=read_evidence().fetch_one(&worker_pg).await.unwrap();
    assert_eq!(complete,("paid_task_2".into(),post_raw,10000,
        Some(result_raw.clone()),Some(typed.clone()),Some(receipt.clone()),Some(15000)));
    eprintln!("CI_PG_DATAFORSEO_PAID_EVIDENCE_READBACK=PASS");

    // SQL-only upstream receipt. Verify rank-group against both the typed
    // output and raw result; no actual paid request or Temporal run claimed.
    let rank_time:i64=sqlx::query_scalar(
        "SELECT floor(extract(epoch FROM committed_at))::bigint FROM pipeline.dataforseo_paid_owner_receipts_v2 WHERE admission_id=$1"
    ).bind(admission_id).fetch_one(&pg.pool).await.unwrap();
    let rank_row=serde_json::json!({
        "sample":{"observed_at_utc_seconds":rank_time,"value":1},
        "declared_source_reference":null,
        "provider_source":{"kind":"data_for_seo_serp","run_id":run_id,"dispatch_key":dispatch_key,
            "provider_response_hash":operation_protocol::owner_content_hash(&result_raw)}
    });
    let segment="dataforseo:organic:desktop:windows:2840:en:depth=10:keyword=visa requirements";
    let rank_sql="SELECT pipeline.monitoring_dataforseo_serp_basis_v1($1,$2,$3,$4,$5,$6)";
    let rank=|tenant:&str,context:&str,subject:&str,segment:&str,row:serde_json::Value| {
        sqlx::query_scalar::<_,String>(rank_sql).bind(tenant.to_owned()).bind(context.to_owned())
            .bind(subject.to_owned()).bind(segment.to_owned()).bind("data_for_seo_organic_rank").bind(row)
    };
    assert_eq!(rank(&tenant,&context,"https://example.org/",segment,rank_row.clone())
        .fetch_one(&pg.pool).await.unwrap(),"confirmed_data_for_seo_serp");
    // Restricted owner cannot bypass the installed monitoring request gate.
    assert!(rank(&tenant,&context,"https://example.org/",segment,rank_row.clone())
        .fetch_one(&worker_pg).await.is_err());
    for (checked_tenant,checked_context,subject,checked_segment) in [
        ("other-tenant",context.as_str(),"https://example.org/",segment),
        (tenant.as_str(),"other-context","https://example.org/",segment),
        (tenant.as_str(),context.as_str(),"https://absent.example/",segment),
        (tenant.as_str(),context.as_str(),"https://example.org/","dataforseo:organic:desktop:windows:2840:en:depth=100:keyword=visa requirements"),
        (tenant.as_str(),context.as_str(),"https://example.org/","dataforseo:organic:desktop:windows:2840:en:depth=10:keyword=other"),
        (tenant.as_str(),context.as_str(),"https://example.org/","dataforseo:organic:mobile:android:2840:en:depth=10:keyword=visa requirements"),
        (tenant.as_str(),context.as_str(),"https://example.org/","dataforseo:organic:desktop:macos:2840:en:depth=10:keyword=visa requirements"),
        (tenant.as_str(),context.as_str(),"https://example.org/","dataforseo:organic:2840:en:depth=10:keyword=visa requirements"),
    ] {
        assert!(rank(checked_tenant,checked_context,subject,checked_segment,rank_row.clone())
            .fetch_one(&pg.pool).await.is_err());
    }
    for (field,wrong) in [
        ("value",serde_json::json!(3)),
        ("value",serde_json::json!(0)),
        ("observed_at_utc_seconds",serde_json::json!(rank_time+1)),
    ] {
        let mut bad=rank_row.clone();
        bad["sample"][field]=wrong;
        assert!(rank(&tenant,&context,"https://example.org/",segment,bad)
            .fetch_one(&pg.pool).await.is_err());
    }
    let mut bad=rank_row.clone();
    bad["provider_source"]["provider_response_hash"]=serde_json::json!("a".repeat(64));
    assert!(rank(&tenant,&context,"https://example.org/",segment,bad)
        .fetch_one(&pg.pool).await.is_err());
    let project_rank=|t:&str,c:&str,subject:&str|sqlx::query_scalar::<_,serde_json::Value>(
        "SELECT pipeline.monitoring_dataforseo_serp_project_v1($1,$2,$3,$4,$5)")
        .bind(t.to_owned()).bind(c.to_owned()).bind(subject.to_owned()).bind(run_id).bind(&dispatch_key);
    let derived=project_rank(&tenant,&context,"https://example.org/").fetch_one(&pg.pool).await.unwrap();
    assert_eq!(derived,serde_json::json!({"scope":{"tenant_id":tenant,"context_key":context},
        "identity":{"subject":"https://example.org/","segment":segment,"metric":"data_for_seo_organic_rank"},
        "measurements":[rank_row]}));
    assert!(project_rank(&tenant,&context,"https://absent.example/").fetch_one(&pg.pool).await.is_err());
    assert!(project_rank(&tenant,"foreign-context","https://example.org/").fetch_one(&pg.pool).await.is_err());
    assert!(project_rank(&tenant,&context,"https://example.org/").fetch_one(&worker_pg).await.is_err());
    // Exercise the new public owner function through the actual installed
    // policy gate, not through the private administrative projection helper.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "GRANT EXECUTE ON FUNCTION pipeline.authorize_site_architect_local_run_v1(uuid,text,text,bytea) TO {starter};
         GRANT EXECUTE ON FUNCTION pipeline.project_monitoring_dataforseo_v1(uuid,text,bytea,bytea,text) TO {reader};"
    ))).execute(&pg.pool).await.unwrap();
    sqlx::query("INSERT INTO pipeline.site_architect_execution_policies_v1
        (start_role,context_key,tenant_id,principal_id,revision,allowed_effects,max_source_bytes,max_effect_dispatches,max_run_seconds)
        VALUES($1::name,$2,$3,'ci-projection',1,ARRAY['postgres.monitoring.project_dataforseo'],524288,1,600)")
        .bind(&starter).bind(&context).bind(&tenant).execute(&pg.pool).await.unwrap();
    let projection_request=serde_json::json!({"scope":{"tenant_id":tenant,"context_key":context},
        "source_run_id":run_id,"source_dispatch_key":dispatch_key,
        "selection":{"kind":"organic_rank","url":"https://example.org/"}});
    let input=serde_json::to_vec(&projection_request).unwrap();
    let project_run=Uuid::new_v4();
    let parent_run=Uuid::new_v4().to_string();
    let scope=serde_json::json!({"tenant_id":tenant,"run_id":project_run});
    let operation=serde_json::json!({"id":"monitoring.projection.dataforseo_receipt","revision":1});
    let effect="postgres.monitoring.project_dataforseo";
    let parent=serde_json::to_vec(&serde_json::json!({
        "schema_revision":6,"plan":{"scope":scope,"hash":operation_protocol::owner_content_hash(project_run.as_bytes()),
            "allowed_effects":[effect],"nodes":[{"instance":"project","operation":operation,
                "inputs":{"input":{"source":"external","artifact":"selection"}},"permitted_effects":[effect]}]},
        "admitted":{"selection":{"schema":{"id":"monitoring.projection.dataforseo_request","revision":1},
            "scope":scope,"payload":input}},
        "owner_commands":{"project":{"owner":"postgres_store","operation":operation,"command_bytes":[123,125]}}
    })).unwrap();
    let invoke=|bytes:Vec<u8>|sqlx::query_scalar::<_,serde_json::Value>(
        "SELECT pipeline.project_monitoring_dataforseo_v1($1,$2,$3,$4,$5)")
        .bind(project_run).bind(&parent_run).bind(&parent).bind(bytes).bind("project");
    assert!(invoke(input.clone()).fetch_one(&reader_pg).await.is_err(),"missing installed Start");
    assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
        .bind(project_run).bind(&context).bind("ci-projection").bind(&parent)
        .fetch_one(&start_pg).await.unwrap());
    assert_eq!(invoke(input.clone()).fetch_one(&reader_pg).await.unwrap(),derived);
    assert_eq!(invoke(input.clone()).fetch_one(&reader_pg).await.unwrap(),derived);
    assert!(invoke(input.clone()).fetch_one(&worker_pg).await.is_err());
    assert!(invoke(input.clone()).fetch_one(&foreign_pg).await.is_err());
    let mut changed=projection_request;
    changed["selection"]["url"]=serde_json::json!("https://absent.example/");
    assert!(invoke(serde_json::to_vec(&changed).unwrap()).fetch_one(&reader_pg).await.is_err());
    assert!(sqlx::query("SELECT * FROM pipeline.dataforseo_paid_owner_receipts_v2")
        .fetch_all(&reader_pg).await.is_err());
    assert!(project_rank(&tenant,&context,"https://example.org/").fetch_one(&reader_pg).await.is_err());
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM pipeline.dataforseo_paid_owner_attempts_v2 a
        JOIN pipeline.dataforseo_paid_owner_admissions_v2 b USING(admission_id) WHERE b.run_id=$1")
        .bind(project_run).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(count,0);
    eprintln!("CI_PG_MONITORING_PAID_PROJECTION_INSTALLED=PASS exact_start repeated_read zero_new_paid_attempts");

    // Actual restricted installed-policy SQL route, using synthetic History
    // bytes and provider bytes. The native Temporal proof is tested separately.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "GRANT EXECUTE ON FUNCTION pipeline.record_site_architect_produced_input_v1(uuid,text,bytea,text,text,text,integer,bytea,jsonb) TO {history};
         GRANT EXECUTE ON FUNCTION pipeline.project_monitoring_dataforseo_fresh_v1(uuid,text,bytea,bytea,bytea,text) TO {reader},{history},{foreign};
         GRANT EXECUTE ON FUNCTION pipeline.admit_dataforseo_installed_v1(uuid,text,bytea,text,bytea,bigint,bytea,text) TO {worker},{foreign};
         GRANT EXECUTE ON FUNCTION pipeline.read_dataforseo_installed_archive_v1(uuid,text,text,bytea,text,text,bytea,text,uuid,bytea,text) TO {starter},{foreign};"
    ))).execute(&pg.pool).await.unwrap();
    let prior_reserved:i64=sqlx::query_scalar("SELECT coalesce(sum(a.max_cost_usd_micros),0)::bigint
        FROM pipeline.dataforseo_paid_owner_admissions_v2 a
        JOIN pipeline.dataforseo_paid_owner_attempts_v2 at USING(admission_id)
        WHERE a.tenant_id=$1 AND a.context_key=$2 AND at.tenant_id=$1
            AND at.started_at>=date_trunc('day',clock_timestamp() AT TIME ZONE 'UTC') AT TIME ZONE 'UTC'
            AND at.started_at<(date_trunc('day',clock_timestamp() AT TIME ZONE 'UTC') AT TIME ZONE 'UTC')+interval '24 hours'")
        .bind(&tenant).bind(&context).fetch_one(&pg.pool).await.unwrap();
    sqlx::query("UPDATE pipeline.site_architect_execution_policies_v1
        SET revision=revision+1,allowed_effects=ARRAY[
            'dataforseo.competitor_domains.paid_task_post',
            'dataforseo.backlinks_summary.paid_task_post',
            'dataforseo.google_organic.paid_task_post',
            'dataforseo.keyword_ideas.paid_task_post',
            'dataforseo.keyword_metrics.paid_task_post',
            'postgres.monitoring.project_dataforseo'],
            max_effect_dispatches=2,
            dataforseo_max_run_cost_usd_micros=20000,
            dataforseo_max_day_cost_usd_micros=$3
        WHERE start_role=$1::name AND context_key=$2")
        .bind(&starter).bind(&context).bind(prior_reserved+100000).execute(&pg.pool).await.unwrap();

    for (op_id,revision,schema,effect,port,cap,denied) in [
        ("dataforseo.competitor_domains.discover",1,"dataforseo.competitor_domains.request",
            "dataforseo.competitor_domains.paid_task_post","input",20001_i64,true),
        ("dataforseo.competitor_domains.discover",1,"dataforseo.competitor_domains.request",
            "dataforseo.competitor_domains.paid_task_post","input",20000_i64,false),
        ("dataforseo.backlinks_summary.read",1,"dataforseo.backlinks_summary.request",
            "dataforseo.backlinks_summary.paid_task_post","input",20000_i64,false),
        ("dataforseo.google_organic.search",2,"dataforseo.google_organic.query",
            "dataforseo.google_organic.paid_task_post","query",20000_i64,false),
        ("dataforseo.keyword_ideas.discover",1,"dataforseo.keyword_ideas.request",
            "dataforseo.keyword_ideas.paid_task_post","input",20000_i64,false),
        ("dataforseo.keyword_metrics.query",1,"dataforseo.keyword_metrics.request",
            "dataforseo.keyword_metrics.paid_task_post","input",20000_i64,false),
        ("dataforseo.backlinks_summary.read",1,"dataforseo.backlinks_summary.request",
            "dataforseo.backlinks_summary.paid_task_post","input",20000_i64,true),
    ] {
        let run=Uuid::new_v4();
        let parent_run=Uuid::new_v4().to_string();
        let child_run=Uuid::new_v4().to_string();
        let scope=serde_json::json!({"tenant_id":tenant,"run_id":run});
        let operation=serde_json::json!({"id":op_id,"revision":revision});
        let mut dto=serde_json::json!({"schema_revision":revision,"scope":scope,
            "max_cost_usd_micros":cap});
        match op_id {
            "dataforseo.competitor_domains.discover" => {
                dto["domain"]=serde_json::json!("example.com");
                dto["location_code"]=serde_json::json!(2840);
                dto["language_code"]=serde_json::json!("en");
                dto["item_types"]=serde_json::json!(["organic"]);
                dto["limit"]=serde_json::json!(10);
                dto["offset"]=serde_json::json!(0);
                dto["max_rank_group"]=serde_json::json!(100);
                dto["exclude_top_domains"]=serde_json::json!(false);
            }
            "dataforseo.backlinks_summary.read" => {
                dto["target"]=serde_json::json!({"kind":"domain","value":"example.com"});
                dto["include_subdomains"]=serde_json::json!(true);
                dto["include_indirect_links"]=serde_json::json!(true);
                dto["exclude_internal_backlinks"]=serde_json::json!(true);
                dto["status"]=serde_json::json!("live");
                dto["rank_scale"]=serde_json::json!("one_hundred");
            }
            "dataforseo.keyword_ideas.discover" | "dataforseo.keyword_metrics.query" => {
                let field=if op_id=="dataforseo.keyword_ideas.discover" {"seed_keywords"} else {"keywords"};
                dto=serde_json::json!({"schema_revision":1,"target":{
                    "scope":scope,"location_code":2840,"language_code":"en","search_partners":false,
                    "period":{"from":{"year":2025,"month":1},"through":{"year":2025,"month":3}},
                    "max_cost_usd_micros":cap},(field):["sql fixture"]});
            }
            _ => {
                dto["keyword"]=serde_json::json!("visa requirements");
                dto["location_code"]=serde_json::json!(2840);
                dto["language_code"]=serde_json::json!("en");
                dto["depth"]=serde_json::json!(10);
                dto["target"]=serde_json::json!({"device":"desktop","os":"windows"});
            }
        }
        let command=serde_json::to_vec(&dto).unwrap();
        let hash=operation_protocol::owner_content_hash(&command);
        let plan_hash=operation_protocol::owner_content_hash(run.as_bytes());
        let dispatch=operation_protocol::owner_content_hash(child_run.as_bytes());
        let binding=serde_json::json!({"source":"external","artifact":"request"});
        let artifact=serde_json::json!({"schema":{"id":schema,"revision":revision},
            "scope":scope,"payload":command});
        let projection=match op_id {
            "dataforseo.google_organic.search"=>Some(("monitoring.projection.dataforseo_rank",2,
                "organic_serp","dataforseo.google_organic.discovery",2,
                serde_json::json!({"kind":"organic_rank","url":"https://example.org/"}))),
            "dataforseo.keyword_ideas.discover"=>Some(("monitoring.projection.dataforseo_ideas",1,
                "output","dataforseo.keyword_ideas.evidence",1,
                serde_json::json!({"kind":"monthly_demand","keyword":"sql fixture","year":2025,"month":2}))),
            "dataforseo.keyword_metrics.query"=>Some(("monitoring.projection.dataforseo_metrics",1,
                "output","dataforseo.keyword_metrics.evidence",1,
                serde_json::json!({"kind":"monthly_demand","keyword":"sql fixture","year":2025,"month":2}))),
            _=>None,
        };
        let mut parent_dto=serde_json::json!({
            "schema_revision":6,"plan":{"scope":scope,"hash":plan_hash,
                "allowed_effects":[effect],"nodes":[{"instance":"research","operation":operation,
                    "inputs":{(port):binding},"permitted_effects":[effect]}]},
            "admitted":{"request":artifact},
            "owner_commands":{"research":{"owner":"dataforseo","operation":operation,
                "command_bytes":command}}
        });
        let mut selection_bytes=Vec::new();
        if let Some((id,rev,output_port,_,_,selection))=&projection {
            let projection_op=serde_json::json!({"id":id,"revision":rev});
            let projection_effect="postgres.monitoring.project_dataforseo";
            selection_bytes=serde_json::to_vec(&serde_json::json!({
                "scope":{"tenant_id":tenant,"context_key":context},"selection":selection})).unwrap();
            parent_dto["plan"]["allowed_effects"]=serde_json::json!([effect,projection_effect]);
            parent_dto["plan"]["nodes"][0]["outputs"]=serde_json::json!({(*output_port):"evidence"});
            parent_dto["plan"]["nodes"].as_array_mut().unwrap().push(serde_json::json!({
                "instance":"project","operation":projection_op,
                "inputs":{"selection":{"source":"external","artifact":"selection"},
                    "observation":{"source":"produced","producer":"research","port":output_port,"artifact":"evidence"}},
                "permitted_effects":[projection_effect]}));
            parent_dto["admitted"]["selection"]=serde_json::json!({
                "schema":{"id":"monitoring.projection.dataforseo_selection","revision":1},
                "scope":scope,"payload":selection_bytes});
            parent_dto["owner_commands"]["project"]=serde_json::json!({
                "owner":"postgres_store","operation":projection_op,"command_bytes":[123,125]});
        }
        let parent=serde_json::to_vec(&parent_dto).unwrap();
        let child=serde_json::to_vec(&serde_json::json!({
            "schema_revision":1,"checked_dispatch":{"operation":operation,"instance":"research",
                "execution_key":dispatch,"input_hash":hash,"scope":scope,"plan_hash":plan_hash,
                "owner":"dataforseo","effects":[effect]},
            "parent":{"run_id":parent_run,"workflow_id":format!("alegria-operation-dag-v2-{run}")},
            "command_bytes":command,"bound_inputs":{(port):{"artifact_id":"request",
                "source":binding,"artifact":artifact,"produced_evidence":null}}
        })).unwrap();
        let admit=|bytes:Vec<u8>|sqlx::query_scalar::<_,Uuid>(
            "SELECT pipeline.admit_dataforseo_installed_v1($1,$2,$3,$4,$5,$6,$7,$8)")
            .bind(run).bind(&parent_run).bind(&parent).bind(&child_run)
            .bind(bytes).bind(1_i64).bind(&command).bind(&hash);
        assert!(admit(child.clone()).fetch_one(&worker_pg).await.is_err(),"missing Start");
        assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
            .bind(run).bind(&context).bind("ci-projection").bind(&parent)
            .fetch_one(&start_pg).await.unwrap());
        assert!(admit(child.clone()).fetch_one(&foreign_pg).await.is_err(),"foreign tenant");
        let mut changed:serde_json::Value=serde_json::from_slice(&child).unwrap();
        changed["checked_dispatch"]["effects"]=serde_json::json!(["dataforseo.unknown.paid_task_post"]);
        assert!(admit(serde_json::to_vec(&changed).unwrap()).fetch_one(&worker_pg).await.is_err(),"wrong effect");
        if denied {
            let error=admit(child).fetch_one(&worker_pg).await.unwrap_err();
            assert_eq!(error.as_database_error().and_then(|db|db.code()).as_deref(),Some("AV006"));
            let count:i64=sqlx::query_scalar("SELECT count(*) FROM pipeline.dataforseo_paid_owner_admissions_v2 WHERE run_id=$1")
                .bind(run).fetch_one(&pg.pool).await.unwrap();
            assert_eq!(count,0);
            eprintln!("CI_PG_DATAFORSEO_INSTALLED_BUDGET_DENIAL=PASS {op_id} cap={cap}");
            continue;
        }
        let id=admit(child.clone()).fetch_one(&worker_pg).await.unwrap();
        assert_eq!(admit(child.clone()).fetch_one(&worker_pg).await.unwrap(),id);
        let stored_op:String=sqlx::query_scalar("SELECT operation_id FROM pipeline.dataforseo_paid_owner_admissions_v2 WHERE admission_id=$1")
            .bind(id).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(stored_op,format!("{op_id}@{revision}"));
        let begin=|amount:i64|sqlx::query_scalar::<_,String>(
            "SELECT pipeline.begin_dataforseo_paid_owner_v2($1,$2,$3,$4)")
            .bind(id).bind(&command).bind(&dispatch).bind(amount);
        assert!(begin(cap+1).fetch_one(&worker_pg).await.is_err(),"wrong cap");
        assert_eq!(begin(cap).fetch_one(&worker_pg).await.unwrap(),"started");
        assert_eq!(begin(cap).fetch_one(&worker_pg).await.unwrap(),"uncertain");
        let task=Uuid::new_v4().to_string();
        let raw=b"synthetic immutable provider bytes".to_vec();
        let record=||sqlx::query_scalar::<_,bool>(
            "SELECT pipeline.record_dataforseo_paid_task_v2($1,$2,$3,$4,$5,$6)")
            .bind(id).bind(&command).bind(&dispatch).bind(&task).bind(&raw).bind(10000_i64);
        assert!(record().fetch_one(&worker_pg).await.unwrap());
        assert_eq!(begin(cap).fetch_one(&worker_pg).await.unwrap(),"posted");
        // SQL fixture only: use a real installed-policy receipt and the exact
        // Produced-input fence, without billing or fabricated live acceptance.
        let (result_raw,output,receipt)=if let Some((_,_,output_port,output_schema,output_rev,_))=&projection {
            let (response,normalized)=if op_id=="dataforseo.google_organic.search" {
                let response=serde_json::to_vec(&serde_json::json!({"status_code":20000,"tasks":[{
                    "status_code":20000,"id":task,"cost":0.0,
                    "data":{"keyword":"visa requirements","language_code":"en","location_code":2840,
                        "depth":10,"device":"desktop","os":"windows"},
                    "result":[{"items":[{"type":"organic","rank_group":1,"rank_absolute":3,
                        "title":"Source fixture","url":"https://example.org/","description":"Discovery only"}]}]}]})).unwrap();
                let normalized=serde_json::to_vec(&serde_json::json!({
                    "schema_revision":2,"target":dto["target"],"source_status":"serp_discovery_only",
                    "provider_task_id":task,"provider_response_hash":operation_protocol::owner_content_hash(&response),
                    "input_hash":hash,"provider_reported_cost_usd_micros":10000,
                    "organic_results":[{"rank":1,"title":"Source fixture","source_url":"https://example.org/",
                        "domain_norm":"example.org","snippet":"Discovery only"}]})).unwrap();
                (response,normalized)
            } else {
                let response=serde_json::to_vec(&serde_json::json!({"status_code":20000,"tasks":[{
                    "id":task,"status_code":20000,"cost":0.0,"result_count":1,
                    "data":{"location_code":2840,"language_code":"en","search_partners":false,"tag":hash},
                    "result":[{"keyword":"sql fixture","location_code":2840,"language_code":"en",
                        "search_partners":false,"search_volume":999,"monthly_searches":[
                            {"year":2025,"month":2,"search_volume":120}]}]}]})).unwrap();
                let normalized=serde_json::to_vec(&serde_json::json!({
                    "evidence":{"schema_revision":1,"target":dto["target"],"provider_task_id":task,
                        "input_hash":hash,"provider_response_hash":operation_protocol::owner_content_hash(&response),
                        "provider_reported_cost_usd_micros":10000,"provider_result_count":1},
                    "archive":{"admission_id":id,"dispatch_execution_key":dispatch,
                        "raw_bytes":response.len(),"normalized_bytes":100,
                        "normalized_hash":operation_protocol::owner_content_hash(b"sql fixture normalized evidence")}})).unwrap();
                (response,normalized)
            };
            let receipt=serde_json::to_vec(&serde_json::json!({
                "dispatch_execution_key":dispatch,
                "outputs":{(*output_port):{"schema":{"id":output_schema,"revision":output_rev},
                    "scope":scope,"provenance":"ci:sql-only","payload":normalized}},
                "receipt_bytes":normalized})).unwrap();
            (response,normalized,receipt)
        } else {
            (raw.clone(),b"synthetic output".to_vec(),b"synthetic receipt".to_vec())
        };
        let confirm=||sqlx::query_scalar::<_,bool>(
            "SELECT pipeline.confirm_dataforseo_paid_owner_v2($1,$2,$3,$4,$5,$6,$7,$8)")
            .bind(id).bind(&command).bind(&dispatch).bind(&task).bind(&result_raw)
            .bind(&output).bind(&receipt).bind(10000_i64);
        assert!(confirm().fetch_one(&worker_pg).await.unwrap());
        assert!(confirm().fetch_one(&worker_pg).await.unwrap());
        assert_eq!(begin(cap).fetch_one(&worker_pg).await.unwrap(),"confirmed");
        let read=||sqlx::query_as::<_,PaidEvidence>(
            "SELECT * FROM pipeline.read_dataforseo_paid_evidence_v2($1,$2,$3)")
            .bind(id).bind(&command).bind(&dispatch);
        assert!(read().fetch_one(&foreign_pg).await.is_err());
        let expected=(task,raw.clone(),10000,Some(result_raw),Some(output.clone()),
                Some(receipt.clone()),Some(10000));
        assert_eq!(read().fetch_one(&worker_pg).await.unwrap(),expected);
        if let Some((projection_id,_,output_port,output_schema,output_rev,_))=&projection {
            let proof=serde_json::json!({"producer":"research","port":output_port,"artifact_id":"evidence",
                "dispatch_execution_key":dispatch,"child_workflow_id":format!("alegria-owner-operation-v2-{dispatch}"),
                "result_hash":operation_protocol::owner_content_hash(&receipt),
                "receipt_hash":operation_protocol::owner_content_hash(&output),
                "payload_hash":operation_protocol::owner_content_hash(&output)});
            let record_proof=||sqlx::query_scalar::<_,bool>(
                "SELECT pipeline.record_site_architect_produced_input_v1($1,$2,$3,$4,$5,$6,$7,$8,$9)")
                .bind(run).bind(&parent_run).bind(&parent).bind("project").bind("observation")
                .bind(*output_schema).bind(*output_rev).bind(&output).bind(proof.clone());
            let project=|bytes:Vec<u8>|sqlx::query_scalar::<_,serde_json::Value>(
                "SELECT pipeline.project_monitoring_dataforseo_fresh_v1($1,$2,$3,$4,$5,$6)")
                .bind(run).bind(&parent_run).bind(&parent).bind(&selection_bytes).bind(bytes).bind("project");
            let missing=project(output.clone()).fetch_one(&reader_pg).await.unwrap_err();
            assert_eq!(missing.as_database_error().and_then(|db|db.code()).as_deref(),Some("AV001"));
            assert!(record_proof().fetch_one(&reader_pg).await.is_err());
            assert!(record_proof().fetch_one(&history_pg).await.unwrap());
            assert!(record_proof().fetch_one(&history_pg).await.unwrap());
            let projected=project(output.clone()).fetch_one(&reader_pg).await.unwrap();
            let expected_value=if op_id=="dataforseo.google_organic.search" {1} else {120};
            assert_eq!(projected["measurements"][0]["sample"]["value"],expected_value);
            assert_eq!(projected["measurements"][0]["provider_source"]["run_id"],run.to_string());
            assert_eq!(projected["measurements"][0]["provider_source"]["dispatch_key"],dispatch);
            assert_eq!(project(output.clone()).fetch_one(&reader_pg).await.unwrap(),projected);
            assert!(project(output.clone()).fetch_one(&history_pg).await.is_err());
            assert!(project(output.clone()).fetch_one(&foreign_pg).await.is_err());
            let mut altered=output.clone();
            altered.push(b' ');
            assert!(project(altered).fetch_one(&reader_pg).await.is_err());
            eprintln!("CI_PG_MONITORING_FRESH_PROJECTION=PASS {projection_id} sql_fixture exact_produced_receipt no_new_paid_attempt");
        }
        if op_id=="dataforseo.competitor_domains.discover" {
            let archive=|principal:&str,child_id:&str,child_bytes:Vec<u8>|sqlx::query_as::<_,PaidEvidence>(
                "SELECT * FROM pipeline.read_dataforseo_installed_archive_v1($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)")
                .bind(run).bind(&context).bind(principal.to_owned()).bind(&parent)
                .bind(&parent_run).bind(child_id.to_owned()).bind(child_bytes)
                .bind("research").bind(id).bind(&command).bind(&dispatch);
            assert_eq!(archive("ci-projection",&child_run,child.clone()).fetch_one(&start_pg).await.unwrap(),expected);
            assert_eq!(archive("ci-projection",&child_run,child.clone()).fetch_one(&start_pg).await.unwrap(),expected);
            assert!(archive("wrong-principal",&child_run,child.clone()).fetch_one(&start_pg).await.is_err());
            assert!(archive("ci-projection","wrong-child",child.clone()).fetch_one(&start_pg).await.is_err());
            assert!(archive("ci-projection",&child_run,b"{}".to_vec()).fetch_one(&start_pg).await.is_err());
            assert!(archive("ci-projection",&child_run,child.clone()).fetch_one(&foreign_pg).await.is_err());
            assert!(archive("ci-projection",&child_run,child.clone()).fetch_one(&worker_pg).await.is_err());
            assert!(sqlx::query("SELECT * FROM pipeline.dataforseo_paid_evidence_rows_v1($1,$2,$3)")
                .bind(id).bind(&command).bind(&dispatch).fetch_all(&start_pg).await.is_err());
            eprintln!("CI_PG_DATAFORSEO_INSTALLED_ARCHIVE=PASS exact_start_child repeat_read foreign_tenant principal_and_tamper_denied private_helper_denied");
        }
        let attempts:i64=sqlx::query_scalar("SELECT count(*) FROM pipeline.dataforseo_paid_owner_attempts_v2 WHERE admission_id=$1")
            .bind(id).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(attempts,1);
        eprintln!("CI_PG_DATAFORSEO_INSTALLED_PAID=PASS {stored_op} exact_start scope cap uncertain confirmed readback");
    }

    eprintln!("CI_PG_DATAFORSEO_MONITORING_ORGANIC_RANK=PASS sql_fixture rank_group scope query depth timestamp hash no_absent_rank");

    // Independent second run with exactly one external discovery. No paid
    // grant or provider effect belongs to this new persistence operation.
    let persist_run=Uuid::new_v4();
    let persist_parent=format!("alegria-operation-dag-v2-{persist_run}");
    let persist_parent_run=format!("server-parent-serp-{persist_run}");
    let persist_hash="9".repeat(64);
    let persist_instance="save_serp";
    let persist_scope=serde_json::json!({"tenant_id":tenant,"run_id":persist_run.to_string()});
    let persist_operation=serde_json::json!({"id":"seo.serp_snapshot.persist","revision":2});
    let persist_bytes=serde_json::to_vec(&serde_json::json!({
        "schema_revision":6,
        "plan":{
            "hash":persist_hash,"scope":persist_scope,
            "allowed_effects":["postgres.serp_snapshot.persist"],
            "nodes":[{
                "instance":persist_instance,"operation":persist_operation,
                "inputs":{"discovery":{"source":"external","artifact":"search"}},
                "permitted_effects":["postgres.serp_snapshot.persist"],
            }],
        },
        "owner_commands":{
            "save_serp":{"owner":"postgres_store","operation":persist_operation,"command_bytes":[123,125]},
        },
        "admitted":{
            "search":{
                "schema":{"id":"dataforseo.google_organic.discovery","revision":2},
                "scope":persist_scope,"payload":typed,
            },
        },
    })).unwrap();
    sqlx::query(
        "INSERT INTO pipeline.operation_dag_business_runs_v1
         (run_id,tenant_id,context_key,plan_hash,parent_workflow_id,expires_at)
         VALUES ($1,$2,$3,$4,$5,clock_timestamp()+interval '10 minutes')"
    ).bind(persist_run).bind(&tenant).bind(&context).bind(&persist_hash)
        .bind(&persist_parent).execute(&business_pg).await.unwrap();
    sqlx::query(
        "INSERT INTO pipeline.operation_dag_run_governance_v2
         (parent_workflow_run_id,canonical_run_id,tenant_id,context_key,
          parent_workflow_id,parent_workflow_type,parent_task_queue,
          plan_hash,parent_start_sha256,expires_at)
         VALUES ($1,$2,$3,$4,$5,'AlegriaOperationDagV2Workflow',
             'alegria-operation-dag-v2',$6,encode(public.digest($7,'sha256'),'hex'),
             clock_timestamp()+interval '5 minutes')"
    ).bind(&persist_parent_run).bind(persist_run).bind(&tenant).bind(&context)
        .bind(&persist_parent).bind(&persist_hash).bind(&persist_bytes)
        .execute(&governance_pg).await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "GRANT EXECUTE ON FUNCTION pipeline.persist_serp_snapshot_v1(uuid,text,text,text,bytea,bytea),
             pipeline.read_serp_snapshot_source_v1(uuid) TO {snapshot_writer},{foreign};"
    ))).execute(&pg.pool).await.unwrap();
    type Snapshot=(Uuid,Uuid,String,Uuid,String,String,String,String,String,i32);
    let persist=|bytes:Vec<u8>|sqlx::query_as::<_,Snapshot>(
        "SELECT * FROM pipeline.persist_serp_snapshot_v1($1,$2,$3,$4,$5,$6)"
    ).bind(persist_run).bind(persist_instance).bind(&tenant)
        .bind(&persist_parent_run).bind(&persist_bytes).bind(bytes);
    assert!(persist(typed.clone()).fetch_one(&foreign_pg).await.is_err());
    let mut changed:serde_json::Value=serde_json::from_slice(&typed).unwrap();
    changed["organic_results"][0]["title"]="forged result".into();
    assert!(persist(serde_json::to_vec(&changed).unwrap())
        .fetch_one(&snapshot_pg).await.is_err());
    changed["source_status"]="stub_fixture_only".into();
    assert!(persist(serde_json::to_vec(&changed).unwrap())
        .fetch_one(&snapshot_pg).await.is_err());
    assert_eq!(sqlx::query_scalar::<_,i64>(
        "SELECT count(*) FROM serp.raw_snapshots WHERE run_id=$1"
    ).bind(persist_run.to_string()).fetch_one(&pg.pool).await.unwrap(),0);
    let first=persist(typed.clone()).fetch_one(&snapshot_pg).await.unwrap();
    assert_eq!(first.1,run_id);
    assert_eq!(first.2,dispatch_key);
    assert_eq!(first.3,admission_id);
    assert_eq!(first.4,"visa requirements");
    assert_eq!(first.5,"paid_task_2");
    assert_eq!(first.6,"desktop");
    assert_eq!(first.7,"windows");
    assert_eq!(first.9,1);
    assert_eq!(persist(typed.clone()).fetch_one(&snapshot_pg).await.unwrap(),first);
    type SourceProof=(String,String,String,String,String,String,Vec<u8>,Vec<u8>,Vec<u8>,String,Vec<u8>);
    let source=||sqlx::query_as::<_,SourceProof>(
        "SELECT * FROM pipeline.read_serp_snapshot_source_v1($1)"
    ).bind(first.0);
    assert!(source().fetch_optional(&foreign_pg).await.unwrap().is_none());
    let proof=source().fetch_one(&snapshot_pg).await.unwrap();
    assert_eq!(proof.0,parent_workflow_id);
    assert_eq!(proof.1,parent_run_id);
    assert_eq!(proof.2,child_workflow_id);
    assert_eq!(proof.3,child_run_id);
    assert_eq!(proof.4,instance);
    assert_eq!(proof.5,parent_sha);
    assert_eq!(proof.6,command);
    assert_eq!(proof.7,receipt);
    assert_eq!(proof.8,typed);
    assert_eq!(proof.9,input_hash);
    assert_eq!(proof.10,result_raw);
    eprintln!("CI_PG_SERP_EXACT_SOURCE_RECEIPT=PASS");
    let stored:(serde_json::Value,String,bool)=sqlx::query_as(
        "SELECT s.raw_result,s.query,s.recorded_at=r.committed_at
         FROM serp.raw_snapshots s JOIN pipeline.dataforseo_paid_owner_receipts_v2 r
           ON r.admission_id=$2 WHERE s.run_id=$1"
    ).bind(persist_run.to_string()).bind(admission_id).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(stored.0,serde_json::from_slice::<serde_json::Value>(&typed).unwrap());
    assert_eq!(stored.1,"visa requirements");
    assert!(stored.2);
    assert_eq!(sqlx::query_scalar::<_,i64>(
        "SELECT count(*) FROM serp.crawl_queue WHERE first_seen_run_id=$1"
    ).bind(persist_run.to_string()).fetch_one(&pg.pool).await.unwrap(),0);
    assert!(sqlx::query("UPDATE serp.raw_snapshots SET query='changed' WHERE run_id=$1")
        .bind(persist_run.to_string()).execute(&pg.pool).await.is_err());
    assert!(sqlx::query("DELETE FROM serp.raw_snapshots WHERE run_id=$1")
        .bind(persist_run.to_string()).execute(&pg.pool).await.is_err());
    eprintln!("CI_PG_SERP_SNAPSHOT_INDEPENDENT_PERSIST=PASS");
    assert!(sqlx::query("TRUNCATE pipeline.dataforseo_paid_owner_attempts_v2")
        .execute(&pg.pool).await.is_err(),
        "append-only claim ledger cannot be truncated even by DBA");
    assert!(sqlx::query("UPDATE pipeline.dataforseo_paid_owner_receipts_v2 SET actual_cost_usd_micros=0")
        .execute(&pg.pool).await.is_err(),
        "immutable raw provider receipt cannot be rewritten");
    eprintln!("CI_GATE_A_OPERATION=seo.serp_snapshot.persist@2 evidence=sql_fixture_snapshot_receipt_idempotency_no_temporal");

    // Positive Demand SQL-only lifecycle with the exact current reservation
    // function. All rows are disposable test data, not a provider receipt or
    // a completed Temporal execution. Reuse the same isolated logins.
    for (name, migration) in [
        ("editorial admission", include_str!("../../../../../db/migrations/20261203_0006_editorial_generation_at_most_once.sql")),
        ("vector admission", include_str!("../../../../../db/migrations/20261204_0010_knowledge_vector_at_most_once.sql")),
        ("exact Demand Start", include_str!("../../../../../db/migrations/20261206_0002_dataforseo_demand_exact_start.sql")),
    ] {
        sqlx::raw_sql(migration).execute(&pg.pool).await
            .unwrap_or_else(|error| panic!("{name} migration failed: {error:?}"));
    }
    for (operation, field, live, large) in [
        ("dataforseo.keyword_ideas.discover","seed_keywords",false,false),
        ("dataforseo.keyword_metrics.query","keywords",false,false),
        ("dataforseo.keyword_ideas.discover","seed_keywords",true,false),
        ("dataforseo.keyword_metrics.query","keywords",true,false),
        ("dataforseo.keyword_metrics.query","keywords",true,true),
    ] {
        let run_id=Uuid::new_v4();
        let request_id=Uuid::new_v4();
        let auth_id=Uuid::new_v4();
        let admission_id=Uuid::new_v4();
        let parent_workflow_id=format!("alegria-operation-dag-v2-{run_id}");
        let parent_run_id=format!("sql-fixture-parent-{run_id}");
        let instance="demand_query";
        let plan_hash=operation_protocol::owner_content_hash(run_id.as_bytes());
        let dispatch_key=operation_protocol::owner_content_hash(admission_id.as_bytes());
        let child_workflow_id=format!("alegria-owner-operation-v2-{dispatch_key}");
        let child_run_id=format!("sql-fixture-child-{run_id}");
        let mut dto=serde_json::json!({
            "schema_revision":1,
            "target":{
                "scope":{"tenant_id":tenant,"run_id":run_id.to_string()},
                "location_code":2840,"language_code":"en","search_partners":false,
                "period":{"from":{"year":2025,"month":1},"through":{"year":2025,"month":3}},
                "max_cost_usd_micros":100000
            }
        });
        dto[field]=serde_json::json!(["sql fixture"]);
        if live { dto["target"]["mode"]=serde_json::json!("live"); }
        let cost=if live {90000_i64} else {60000_i64};
        let command=serde_json::to_vec(&dto).unwrap();
        let command_hash=operation_protocol::owner_content_hash(&command);
        let expected=serde_json::json!({
            "schema_revision":1,"plan_hash":plan_hash,
            "command_hashes":{"demand_query":command_hash},
            "source_payload_hashes":{"query":command_hash}
        });
        let limits=serde_json::json!({
            "max_admitted_source_bytes":65536,
            "max_effect_dispatches":1,"max_provider_requests":1,
            "currency_code":"USD","max_charge_minor_units":10
        });
        sqlx::query(
            "INSERT INTO pipeline.operation_dag_business_runs_v1
             (run_id,tenant_id,context_key,plan_hash,parent_workflow_id,expires_at)
             VALUES ($1,$2,$3,$4,$5,clock_timestamp()+interval '15 minutes')"
        ).bind(run_id).bind(&tenant).bind(&context).bind(&plan_hash)
         .bind(&parent_workflow_id).execute(&business_pg).await.unwrap();
        sqlx::query(auth_sql)
            .bind(auth_id).bind(request_id).bind(run_id).bind(&tenant)
            .bind(&context).bind(&parent_workflow_id).bind(&plan_hash)
            .bind(expected.to_string()).bind(limits.to_string()).bind(operation)
            .execute(&approver_pg).await.unwrap();
        sqlx::query(grant_sql)
            .bind(auth_id).bind(request_id).bind(run_id).bind(&tenant)
            .bind(&context).bind(&parent_workflow_id).bind(&plan_hash)
            .bind(expected.to_string()).bind(limits.to_string()).bind(operation)
            .execute(&grant_pg).await.unwrap();
        let nonce=Uuid::new_v4();
        assert!(sqlx::query_scalar::<_,bool>(
            "SELECT pipeline.reserve_operation_dag_one_step_request_v1($1,$2,$3,$4,$5,$6,$7,$8)"
        ).bind(request_id).bind(run_id).bind(&tenant).bind("user-1")
         .bind("policy-paid").bind(&context).bind(&plan_hash).bind(nonce)
         .fetch_one(&start_pg).await.unwrap());
        assert!(sqlx::query_scalar::<_,bool>(
            "SELECT pipeline.mark_operation_dag_one_step_start_unknown_v1($1,$2)"
        ).bind(request_id).bind(nonce).fetch_one(&start_pg).await.unwrap());
        sqlx::query(
            "INSERT INTO pipeline.operation_dag_run_governance_v2
               (parent_workflow_run_id,canonical_run_id,tenant_id,context_key,
                parent_workflow_id,parent_workflow_type,parent_task_queue,
                plan_hash,parent_start_sha256,expires_at)
             VALUES ($1,$2,$3,$4,$5,'AlegriaOperationDagV2Workflow',
                 'alegria-operation-dag-v2',$6,$7,
                 clock_timestamp()+interval '10 minutes')"
        ).bind(&parent_run_id).bind(run_id).bind(&tenant).bind(&context)
         .bind(&parent_workflow_id).bind(&plan_hash).bind(&parent_sha)
         .execute(&governance_pg).await.unwrap();
        assert!(sqlx::query_scalar::<_,bool>(
            "SELECT pipeline.confirm_operation_dag_one_step_start_v1($1,$2,$3,$4)"
        ).bind(request_id).bind(nonce).bind(&parent_run_id).bind(&parent_sha)
         .fetch_one(&start_pg).await.unwrap());
        let operation_id=format!("{operation}@1");
        let admit=|id:String|sqlx::query(insert_paid)
            .bind(admission_id).bind(request_id).bind(run_id).bind(&tenant)
            .bind(&context).bind(instance).bind(&plan_hash).bind(&dispatch_key)
            .bind(&parent_workflow_id).bind(&parent_run_id).bind(&child_workflow_id)
            .bind(&child_run_id).bind(&parent_sha).bind(&child_sha).bind(&command)
            .bind(&command_hash).bind(&input_hash).bind(100000_i64).bind(id);
        assert!(admit("dataforseo.google_organic.search@2".into())
            .execute(&issuer_pg).await.is_err());
        admit(operation_id.clone()).execute(&issuer_pg).await.unwrap();
        let begin=||sqlx::query_scalar::<_,String>(
            "SELECT pipeline.begin_dataforseo_paid_owner_v2($1,$2,$3,$4)"
        ).bind(admission_id).bind(&command).bind(&dispatch_key).bind(100000_i64);
        assert_eq!(begin().fetch_one(&worker_pg).await.unwrap(),"started");
        assert_eq!(begin().fetch_one(&worker_pg).await.unwrap(),"uncertain");
        let task_id=Uuid::new_v4().to_string();
        // Controlled SQL fixture in the provider/compact owner wire shapes.
        // Keep a separate large-byte storage case; neither is a live receipt.
        let result_raw=if large {vec![b'd';4*1024*1024+1]} else {
            serde_json::to_vec(&serde_json::json!({"status_code":20000,"tasks":[{
                "id":task_id,"status_code":20000,"cost":if live {0.09} else {0.0},
                "result_count":1,"data":{"api":"keywords_data","se":"google_ads",
                    "function":if field=="keywords" {"search_volume"} else {"keywords_for_keywords"},
                    "keywords":["sql fixture"],"location_code":2840,"language_code":"en",
                    "search_partners":false,"date_from":"2025-01-01","date_to":"2025-03-31","tag":command_hash},
                "result":[{"keyword":"sql fixture","location_code":2840,"language_code":"en",
                    "search_partners":false,"search_volume":999,"monthly_searches":[
                        {"year":2025,"month":1,"search_volume":0},
                        {"year":2025,"month":2,"search_volume":120},
                        {"year":2025,"month":3,"search_volume":null}]}]
            }]})).unwrap()
        };
        let post_raw=if live { result_raw.clone() } else { b"disposable Demand POST fixture".to_vec() };
        assert!(sqlx::query_scalar::<_,bool>(
            "SELECT pipeline.record_dataforseo_paid_task_v2($1,$2,$3,$4,$5,$6)"
        ).bind(admission_id).bind(&command).bind(&dispatch_key).bind(&task_id)
         .bind(&post_raw).bind(cost).fetch_one(&worker_pg).await.unwrap());
        assert_eq!(begin().fetch_one(&worker_pg).await.unwrap(),"posted");
        // Exercise the new storage bound beyond the old SERP 4 MiB limit.
        // Typed provider bytes and page reconstruction are covered separately.
        let provider_hash=operation_protocol::owner_content_hash(&result_raw);
        let normalized_hash=operation_protocol::owner_content_hash(b"controlled normalized evidence fixture");
        let output=if large {b"disposable compact Demand output".to_vec()} else {
            serde_json::to_vec(&serde_json::json!({
                "evidence":{"schema_revision":1,"target":dto["target"],"provider_task_id":task_id,
                    "input_hash":command_hash,"provider_response_hash":provider_hash,
                    "provider_reported_cost_usd_micros":cost,"provider_result_count":1},
                "archive":{"admission_id":admission_id,"dispatch_execution_key":dispatch_key,
                    "raw_bytes":result_raw.len(),"normalized_bytes":100,"normalized_hash":normalized_hash}
            })).unwrap()
        };
        let receipt=if large {b"disposable Demand receipt".to_vec()} else {
            serde_json::to_vec(&serde_json::json!({"dispatch_execution_key":dispatch_key,
                "outputs":{"output":{"schema":{"id":if field=="keywords" {"dataforseo.keyword_metrics.evidence"} else {"dataforseo.keyword_ideas.evidence"},"revision":1},
                    "scope":dto["target"]["scope"],"provenance":format!("dataforseo:paid-demand:{dispatch_key}"),"payload":output}},
                "receipt_bytes":output})).unwrap()
        };
        let confirm=|cost:i64|sqlx::query_scalar::<_,bool>(
            "SELECT pipeline.confirm_dataforseo_paid_owner_v2($1,$2,$3,$4,$5,$6,$7,$8)"
        ).bind(admission_id).bind(&command).bind(&dispatch_key).bind(&task_id)
         .bind(&result_raw).bind(&output).bind(&receipt).bind(cost);
        assert!(confirm(cost-1).fetch_one(&worker_pg).await.is_err());
        assert!(confirm(100001).fetch_one(&worker_pg).await.is_err());
        assert!(confirm(cost).fetch_one(&worker_pg).await.unwrap());
        assert!(confirm(cost).fetch_one(&worker_pg).await.unwrap());
        assert!(confirm(cost+1).fetch_one(&worker_pg).await.is_err());
        assert_eq!(begin().fetch_one(&worker_pg).await.unwrap(),"confirmed");
        let read=||sqlx::query_as::<_,PaidEvidence>(
            "SELECT * FROM pipeline.read_dataforseo_paid_evidence_v2($1,$2,$3)"
        ).bind(admission_id).bind(&command).bind(&dispatch_key);
        assert!(read().fetch_one(&foreign_pg).await.is_err());
        assert_eq!(read().fetch_one(&worker_pg).await.unwrap(),
            (task_id,post_raw,cost,Some(result_raw),Some(output),Some(receipt),Some(cost)));
        if !large {
            let time:i64=sqlx::query_scalar("SELECT floor(extract(epoch FROM committed_at))::bigint
                FROM pipeline.dataforseo_paid_owner_receipts_v2 WHERE admission_id=$1")
                .bind(admission_id).fetch_one(&pg.pool).await.unwrap();
            let sql="SELECT pipeline.monitoring_dataforseo_demand_basis_v1($1,$2,$3,$4,$5,$6)";
            let row=|month:u8,value:u64| serde_json::json!({
                "sample":{"observed_at_utc_seconds":time,"value":value},
                "declared_source_reference":null,"provider_source":{"kind":"data_for_seo_demand",
                    "run_id":run_id,"dispatch_key":dispatch_key,"provider_response_hash":provider_hash,
                    "normalized_hash":normalized_hash,"year":2025,"month":month}
            });
            let projection=|checked_tenant:&str,checked_context:&str,keyword:&str,segment:&str,row:serde_json::Value| {
                sqlx::query_scalar::<_,String>(sql).bind(checked_tenant.to_owned()).bind(checked_context.to_owned())
                    .bind(keyword.to_owned()).bind(segment.to_owned()).bind("data_for_seo_monthly_searches").bind(row)
            };
            let project_month=|t:&str,c:&str,keyword:&str,month:i32|sqlx::query_scalar::<_,serde_json::Value>(
                "SELECT pipeline.monitoring_dataforseo_demand_project_v1($1,$2,$3,$4,$5,$6,$7)")
                .bind(t.to_owned()).bind(c.to_owned()).bind(keyword.to_owned()).bind(run_id)
                .bind(&dispatch_key).bind(2025_i32).bind(month);
            for (month,value) in [(1,0),(2,120)] {
                let segment=format!("dataforseo:demand:2840:en:partners=false:2025-{month:02}");
                assert_eq!(projection(&tenant,&context,"sql fixture",&segment,row(month,value))
                    .fetch_one(&pg.pool).await.unwrap(),"confirmed_data_for_seo_demand");
                let derived=project_month(&tenant,&context,"sql fixture",i32::from(month))
                    .fetch_one(&pg.pool).await.unwrap();
                assert_eq!(derived,serde_json::json!({"scope":{"tenant_id":tenant,"context_key":context},
                    "identity":{"subject":"sql fixture","segment":segment,"metric":"data_for_seo_monthly_searches"},
                    "measurements":[row(month,value)]}));
                assert!(projection(&tenant,&context,"sql fixture",&segment,row(month,999))
                    .fetch_one(&pg.pool).await.is_err(),"aggregate search_volume is not a monthly count");
            }
            for month in [3,4] {
                let segment=format!("dataforseo:demand:2840:en:partners=false:2025-{month:02}");
                assert!(projection(&tenant,&context,"sql fixture",&segment,row(month,0))
                    .fetch_one(&pg.pool).await.is_err(),"missing month is not zero");
            }
            for month in [3,4,13] {
                assert!(project_month(&tenant,&context,"sql fixture",month).fetch_one(&pg.pool).await.is_err());
            }
            assert!(project_month(&tenant,&context,"absent",1).fetch_one(&pg.pool).await.is_err());
            assert!(project_month(&tenant,"foreign-context","sql fixture",1).fetch_one(&pg.pool).await.is_err());
            assert!(project_month(&tenant,&context,"sql fixture",1).fetch_one(&worker_pg).await.is_err());
            let segment="dataforseo:demand:2840:en:partners=false:2025-01";
            for (t,c,k,seg) in [
                ("other-tenant",context.as_str(),"sql fixture",segment),
                (tenant.as_str(),"other-context","sql fixture",segment),
                (tenant.as_str(),context.as_str(),"absent",segment),
                (tenant.as_str(),context.as_str(),"sql fixture","dataforseo:demand:2840:en:partners=true:2025-01"),
            ] {
                assert!(projection(t,c,k,seg,row(1,0)).fetch_one(&pg.pool).await.is_err());
            }
            let mut bad=row(1,0);
            bad["provider_source"]["normalized_hash"]=serde_json::json!("f".repeat(64));
            assert!(projection(&tenant,&context,"sql fixture",segment,bad).fetch_one(&pg.pool).await.is_err());
            assert!(projection(&tenant,&context,"sql fixture",segment,row(1,0)).fetch_one(&worker_pg).await.is_err());
            eprintln!("CI_PG_DATAFORSEO_MONITORING_MONTHLY_DEMAND=PASS operation={operation_id} live={live} sql_fixture month zero null scope");
        }
        eprintln!("CI_PG_DEMAND_EXACT_RECEIPT_READBACK=PASS operation={operation_id} live={live} large={large}");
    }
}
