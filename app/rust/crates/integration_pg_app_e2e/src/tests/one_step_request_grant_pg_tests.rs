// True disposable PostgreSQL proof of independently authenticated, one-use
// siteArchitect Start grants. The grant issuer, policy approver and Start
// operator are distinct tenant-bound login roles; no Temporal server, fake
// provider billing or user-supplied principal is treated as authority.

#[tokio::test]
#[serial]
async fn one_step_grant_pg_roles_and_atomic_one_use_lifecycle() {
    let pg = PostgresHarness::start().await.expect("disposable PostgreSQL");
    for (label, migration) in [
        ("Qdrant mixed owner", include_str!("../../../../../db/migrations/20261125_0017_qdrant_mixed_owner_v2.sql")),
        ("PG generic owner", include_str!("../../../../../db/migrations/20261125_0018_pg_generic_owner_v1.sql")),
        ("Qdrant generic owner", include_str!("../../../../../db/migrations/20261125_0019_qdrant_generic_owner_v3.sql")),
        ("DAG V1 governance", include_str!("../../../../../db/migrations/20261125_0020_operation_dag_run_governance_v1.sql")),
        ("PG vector projection", include_str!("../../../../../db/migrations/20261125_0021_pg_vector_projection_v1.sql")),
        ("independent V2 business root", include_str!("../../../../../db/migrations/20261125_0022_pg_owner_v2_admission.sql")),
        ("trusted raw source", include_str!("../../../../../db/migrations/20261127_0002_operation_dag_external_source_attestation_v1.sql")),
        ("one-use user Start grant", include_str!("../../../../../db/migrations/20261127_0003_operation_dag_one_step_request_grants_v1.sql")),
        ("EX-02 zero-budget pure input", include_str!("../../../../../db/migrations/20261130_0004_ex02_pure_one_step_grant_v1.sql")),
        ("Truth policy", include_str!("../../../../../db/migrations/20261203_0001_truth_source_policy_confirmation.sql")),
        ("generic context", include_str!("../../../../../db/migrations/20261203_0002_truth_run_context_observation.sql")),
        ("manual task ownership", include_str!("../../../../../db/migrations/20261203_0003_manual_editorial_native_task_ownership.sql")),
        ("manual completion", include_str!("../../../../../db/migrations/20261203_0004_manual_editorial_native_completion.sql")),
        ("manual completion input", include_str!("../../../../../db/migrations/20261203_0005_manual_editorial_native_read.sql")),
        ("generation one-send ledger", include_str!("../../../../../db/migrations/20261203_0006_editorial_generation_at_most_once.sql")),
        ("generation restricted read", include_str!("../../../../../db/migrations/20261203_0007_editorial_generation_native_read.sql")),
        ("editorial evidence observation", include_str!("../../../../../db/migrations/20261203_0008_editorial_evidence_observation.sql")),
        ("vector one-send reservation", include_str!("../../../../../db/migrations/20261204_0010_knowledge_vector_at_most_once.sql")),
        ("latest exact paid query reservation", include_str!("../../../../../db/migrations/20261204_0012_dataforseo_exact_query_start.sql")),
        ("native CMS transactions", include_str!("../../../../../db/migrations/20261204_0013_native_cms_review_transactions.sql")),
        ("native CMS exact reservation", include_str!("../../../../../db/migrations/20261204_0014_native_cms_exact_admission.sql")),
        ("native Demand exact reservation", include_str!("../../../../../db/migrations/20261206_0002_dataforseo_demand_exact_start.sql")),
    ] {
        sqlx::raw_sql(migration).execute(&pg.pool).await
            .unwrap_or_else(|error| panic!("{label} migration failed: {error}"));
    }

    let nonce = Uuid::new_v4().simple().to_string();
    let tenant = format!("one-step-{nonce}");
    let issuer = format!("grant_issuer_{nonce}");
    let approver = format!("grant_approver_{nonce}");
    let operator = format!("grant_operator_{nonce}");
    let business = format!("grant_business_{nonce}");
    let foreign = format!("grant_foreign_{nonce}");
    const PASSWORD: &str = "disposable_one_step_grant_pg_test_password";
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE ROLE {issuer} LOGIN NOINHERIT PASSWORD '{PASSWORD}';
         CREATE ROLE {approver} LOGIN NOINHERIT PASSWORD '{PASSWORD}';
         CREATE ROLE {operator} LOGIN NOINHERIT PASSWORD '{PASSWORD}';
         CREATE ROLE {business} LOGIN NOINHERIT PASSWORD '{PASSWORD}';
         CREATE ROLE {foreign} LOGIN NOINHERIT PASSWORD '{PASSWORD}';
         GRANT CONNECT ON DATABASE alegria TO {issuer},{approver},{operator},{business},{foreign};
         GRANT USAGE ON SCHEMA pipeline TO {issuer},{approver},{operator},{business},{foreign};
         GRANT INSERT ON pipeline.operation_dag_business_runs_v1 TO {business};"
    )))
    .execute(&pg.pool)
    .await
    .expect("create four physically independent PostgreSQL identities");
    for role in [&issuer, &approver, &operator, &business] {
        sqlx::query(
            "INSERT INTO pipeline.tenant_role_ownership(role_name,tenant_id) VALUES ($1::name,$2)",
        )
        .bind(role)
        .bind(&tenant)
        .execute(&pg.pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO pipeline.tenant_role_ownership(role_name,tenant_id) VALUES ($1::name,$2)",
    )
    .bind(&foreign)
    .bind(format!("foreign-{nonce}"))
    .execute(&pg.pool)
    .await
    .unwrap();
    let prefix = "postgres://postgres:postgres_password@";
    assert!(pg.database_url.starts_with(prefix));
    let as_role = |role: &str| {
        pg.database_url
            .replacen(prefix, &format!("postgres://{role}:{PASSWORD}@"), 1)
    };
    let issuer_pool = sqlx::PgPool::connect(&as_role(&issuer)).await.unwrap();
    let approver_pool = sqlx::PgPool::connect(&as_role(&approver)).await.unwrap();
    let operator_pool = sqlx::PgPool::connect(&as_role(&operator)).await.unwrap();
    let business_pool = sqlx::PgPool::connect(&as_role(&business)).await.unwrap();
    let foreign_pool = sqlx::PgPool::connect(&as_role(&foreign)).await.unwrap();

    let table = "pipeline.operation_dag_one_step_request_grants_v1";
    for (label, pool) in [
        ("issuer", &issuer_pool),
        ("approver", &approver_pool),
        ("operator", &operator_pool),
        ("foreign", &foreign_pool),
    ] {
        for privilege in ["INSERT", "UPDATE", "DELETE", "TRUNCATE"] {
            let allowed: bool = sqlx::query_scalar(
                "SELECT has_table_privilege(session_user,$1,$2)",
            )
            .bind(table)
            .bind(privilege)
            .fetch_one(pool)
            .await
            .unwrap();
            assert!(!allowed, "{label} must not get implicit {privilege} grant authority");
        }
    }

    // All later grants must be provisioned deliberately by an independent
    // DBA; the migration itself must neither authorize nor start anything.
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pipeline.operation_dag_one_step_request_grants_v1",
    )
    .fetch_one(&pg.pool)
    .await
    .unwrap();
    assert_eq!(count, 0);

    let context = format!("one-step-{nonce}");
    let run_id = Uuid::new_v4();
    let request_id = Uuid::new_v4();
    let authorization_event_id = Uuid::new_v4();
    let parent_id = format!("alegria-operation-dag-v2-{run_id}");
    let plan_hash = "a".repeat(64);
    let expected = serde_json::json!({
        "schema_revision": 1,
        "plan_hash": plan_hash,
        "command_hashes": {"one_step": "b".repeat(64)},
        "source_payload_hashes": {},
    });
    let limits = serde_json::json!({
        "max_admitted_source_bytes": 65536,
        "max_effect_dispatches": 0,
        "max_provider_requests": 0,
        "currency_code": "USD",
        "max_charge_minor_units": 0,
    });
    let maximum_limits = serde_json::json!({
        "max_admitted_source_bytes": 524288,
        "max_effect_dispatches": 1,
        "max_provider_requests": 1000,
        "currency_code": "USD",
        "max_charge_minor_units": 10000,
    });
    sqlx::query(
        "INSERT INTO kb.visa_contexts(context_key,country_code,visa_family,citizenship_code)
         VALUES ($1,'ZZ','tourist','BY')",
    )
    .bind(&context)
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
    sqlx::query(
        "INSERT INTO pipeline.operation_dag_business_runs_v1
           (run_id,tenant_id,context_key,plan_hash,parent_workflow_id,expires_at)
         VALUES ($1,$2,$3,$4,$5,clock_timestamp()+interval '15 minutes')",
    )
    .bind(run_id)
    .bind(&tenant)
    .bind(&context)
    .bind(&plan_hash)
    .bind(&parent_id)
    .execute(&business_pool)
    .await
    .expect("independent authenticated business root");

    // Only an administrator can bind the actual approving SQL LOGIN to one
    // principal/tenant/context and a finite budget ceiling. This is **not**
    // a public user-controlled ACL table.
    sqlx::query(
        "INSERT INTO pipeline.operation_dag_one_step_principal_policies_v1
           (role_name,context_key,tenant_id,principal_id,policy_id,max_limits)
         VALUES ($1::name,$2,$3,$4,$5,$6::jsonb)",
    )
    .bind(&approver)
    .bind(&context)
    .bind(&tenant)
    .bind("authenticated-ci-principal")
    .bind("ci-bounded-approval-v1")
    .bind(maximum_limits.to_string())
    .execute(&pg.pool)
    .await
    .expect("DBA installs independent approval policy");
    let grant_fields =
        "INSERT INTO pipeline.operation_dag_one_step_request_approvals_v1
           (authorization_event_id,request_id,run_id,tenant_id,principal_id,policy_id,
            context_key,operation_id,operation_revision,parent_workflow_id,plan_hash,
            expected_start,limits,expires_at)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12::jsonb,$13::jsonb,
                 clock_timestamp()+interval '5 minutes')";
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "GRANT INSERT ON pipeline.operation_dag_one_step_request_approvals_v1 TO {approver};
         GRANT SELECT ON pipeline.operation_dag_one_step_request_approvals_v1,
             pipeline.operation_dag_one_step_principal_policies_v1 TO {issuer};
         GRANT INSERT, SELECT ON pipeline.operation_dag_one_step_request_grants_v1 TO {issuer};
         GRANT SELECT ON pipeline.operation_dag_one_step_request_grants_v1 TO {operator},{foreign};
         GRANT EXECUTE ON FUNCTION pipeline.one_step_limits_valid_v1(jsonb)
             TO {approver},{issuer};
         GRANT EXECUTE ON FUNCTION pipeline.one_step_expected_valid_v1(jsonb,text)
             TO {approver},{issuer};
         GRANT EXECUTE ON FUNCTION pipeline.reserve_operation_dag_one_step_request_v1(uuid,uuid,text,text,text,text,text,uuid)
             TO {operator},{foreign};
         GRANT EXECUTE ON FUNCTION pipeline.mark_operation_dag_one_step_start_unknown_v1(uuid,uuid)
             TO {operator},{foreign};
         GRANT EXECUTE ON FUNCTION pipeline.confirm_operation_dag_one_step_start_v1(uuid,uuid,text,text)
             TO {operator},{foreign};"
    )))
    .execute(&pg.pool)
    .await
    .expect("DBA provisions independent approver, issuer and read/claim operator");

    let excessive_limits = serde_json::json!({
        "max_admitted_source_bytes": 65536,
        "max_effect_dispatches": 0,
        "max_provider_requests": 0,
        "currency_code": "USD",
        "max_charge_minor_units": 10001,
    });
    assert!(sqlx::query(grant_fields)
        .bind(authorization_event_id).bind(request_id).bind(run_id).bind(&tenant)
        .bind("authenticated-ci-principal").bind("ci-bounded-approval-v1")
        .bind(&context).bind("acquisition.classify_source_page").bind(1_i32)
        .bind(&parent_id).bind(&plan_hash)
        .bind(expected.to_string()).bind(excessive_limits.to_string())
        .execute(&approver_pool).await.is_err(),
        "approver cannot overrule DBA-authorized budget ceilings");
    assert!(sqlx::query(grant_fields)
        .bind(authorization_event_id).bind(request_id).bind(run_id).bind(&tenant)
        .bind("forged-other-principal").bind("ci-bounded-approval-v1")
        .bind(&context).bind("acquisition.classify_source_page").bind(1_i32)
        .bind(&parent_id).bind(&plan_hash)
        .bind(expected.to_string()).bind(limits.to_string())
        .execute(&approver_pool).await.is_err(),
        "approver may not sign a different user than independently DBA-mapped LOGIN");
    assert!(sqlx::query(grant_fields)
        .bind(authorization_event_id).bind(request_id).bind(run_id).bind(&tenant)
        .bind("authenticated-ci-principal").bind("ci-bounded-approval-v1")
        .bind(&context).bind("acquisition.classify_source_page").bind(1_i32)
        .bind(&parent_id).bind(&plan_hash)
        .bind(expected.to_string()).bind(limits.to_string())
        .execute(&issuer_pool).await.is_err(),
        "grant issuer cannot also sign an authorization event");

    let approval = sqlx::query(grant_fields)
        .bind(authorization_event_id)
        .bind(request_id)
        .bind(run_id)
        .bind(&tenant)
        .bind("authenticated-ci-principal")
        .bind("ci-bounded-approval-v1")
        .bind(&context)
        .bind("acquisition.classify_source_page")
        .bind(1_i32)
        .bind(&parent_id)
        .bind(&plan_hash)
        .bind(expected.to_string())
        .bind(limits.to_string())
        .execute(&approver_pool)
        .await;
    approval.expect("a separate authenticated approver signs a bounded exact request");

    let grant_insert =
        "INSERT INTO pipeline.operation_dag_one_step_request_grants_v1
           (authorization_event_id,request_id,run_id,tenant_id,principal_id,policy_id,
            context_key,operation_id,operation_revision,parent_workflow_id,plan_hash,
            expected_start,limits,expires_at)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12::jsonb,$13::jsonb,
                 clock_timestamp()+interval '4 minutes')";
    assert!(sqlx::query(grant_insert)
        .bind(authorization_event_id).bind(request_id).bind(run_id)
        .bind(&tenant).bind("authenticated-ci-principal").bind("ci-bounded-approval-v1")
        .bind(&context).bind("acquisition.classify_source_page").bind(1_i32)
        .bind(&parent_id).bind(&plan_hash)
        .bind(expected.to_string()).bind(limits.to_string())
        .execute(&approver_pool).await.is_err(),
        "authorization approver cannot mint executable reservation grants");
    // The issuer cannot invent a tenant/plan/ACL/charge. The original
    // independently signed approval must match every pinned field.
    assert!(sqlx::query(grant_insert)
        .bind(authorization_event_id).bind(request_id).bind(run_id)
        .bind(&tenant).bind("authenticated-ci-principal").bind("ci-bounded-approval-v1")
        .bind(&context).bind("acquisition.classify_source_page").bind(1_i32)
        .bind(&parent_id).bind("d".repeat(64))
        .bind(expected.to_string()).bind(limits.to_string())
        .execute(&issuer_pool).await.is_err(),
        "an issuer cannot substitute a new plan for the independently approved one");
    sqlx::query(grant_insert)
        .bind(authorization_event_id).bind(request_id).bind(run_id)
        .bind(&tenant).bind("authenticated-ci-principal").bind("ci-bounded-approval-v1")
        .bind(&context).bind("acquisition.classify_source_page").bind(1_i32)
        .bind(&parent_id).bind(&plan_hash)
        .bind(expected.to_string()).bind(limits.to_string())
        .execute(&issuer_pool).await
        .expect("only an exact approved request can be minted once");

    let reserved_nonce_a = Uuid::new_v4();
    let reserved_nonce_b = Uuid::new_v4();
    let reserve =
        "SELECT pipeline.reserve_operation_dag_one_step_request_v1($1,$2,$3,$4,$5,$6,$7,$8)";
    let unbound_start: bool = sqlx::query_scalar(reserve)
        .bind(request_id).bind(run_id).bind(&tenant)
        .bind("authenticated-ci-principal").bind("ci-bounded-approval-v1")
        .bind(&context).bind(&plan_hash).bind(Uuid::new_v4())
        .fetch_one(&operator_pool).await.unwrap();
    assert!(!unbound_start,
        "even a tenant-bound operator must be refused until DBA maps its LOGIN to this principal and policy");
    sqlx::query(
        "INSERT INTO pipeline.operation_dag_one_step_start_principals_v1
           (role_name,context_key,tenant_id,principal_id,policy_id,max_limits)
         VALUES ($1::name,$2,$3,$4,$5,$6::jsonb)",
    )
    .bind(&operator).bind(&context).bind(&tenant)
    .bind("authenticated-ci-principal").bind("ci-bounded-approval-v1")
    .bind(maximum_limits.to_string())
    .execute(&pg.pool).await
    .expect("DBA independently binds real Start LOGIN to principal, ACL and charge ceiling");
    let forged_principal: bool = sqlx::query_scalar(reserve)
        .bind(request_id).bind(run_id).bind(&tenant)
        .bind("forged-other-user").bind("ci-bounded-approval-v1")
        .bind(&context).bind(&plan_hash).bind(Uuid::new_v4())
        .fetch_one(&operator_pool).await.unwrap();
    assert!(!forged_principal,
        "the right SQL LOGIN may not substitute a forged principal after DBA policy installation");
    let forged_policy_before_reserve: bool = sqlx::query_scalar(reserve)
        .bind(request_id).bind(run_id).bind(&tenant)
        .bind("authenticated-ci-principal").bind("forged-policy")
        .bind(&context).bind(&plan_hash).bind(Uuid::new_v4())
        .fetch_one(&operator_pool).await.unwrap();
    assert!(!forged_policy_before_reserve,
        "the independently pinned SQL LOGIN policy cannot be changed before reservation");
    let (claim_a, claim_b) = tokio::join!(
        sqlx::query_scalar::<_, bool>(reserve)
            .bind(request_id).bind(run_id).bind(&tenant)
            .bind("authenticated-ci-principal").bind("ci-bounded-approval-v1")
            .bind(&context).bind(&plan_hash).bind(reserved_nonce_a)
            .fetch_one(&operator_pool),
        sqlx::query_scalar::<_, bool>(reserve)
            .bind(request_id).bind(run_id).bind(&tenant)
            .bind("authenticated-ci-principal").bind("ci-bounded-approval-v1")
            .bind(&context).bind(&plan_hash).bind(reserved_nonce_b)
            .fetch_one(&operator_pool),
    );
    let claim_a = claim_a.expect("first reserved transaction must return a definitive bool");
    let claim_b = claim_b.expect("racing reserved transaction must return a definitive bool");
    assert_ne!(claim_a, claim_b, "exactly ONE concurrent Start claimant may win");
    let winner = if claim_a { reserved_nonce_a } else { reserved_nonce_b };
    let loser = if claim_a { reserved_nonce_b } else { reserved_nonce_a };

    let foreign_claim: bool = sqlx::query_scalar(reserve)
        .bind(request_id).bind(run_id).bind(&tenant)
        .bind("authenticated-ci-principal").bind("ci-bounded-approval-v1")
        .bind(&context).bind(&plan_hash).bind(Uuid::new_v4())
        .fetch_one(&foreign_pool).await.unwrap();
    assert!(!foreign_claim, "a different tenant cannot claim another tenant's request");
    let forged_policy: bool = sqlx::query_scalar(reserve)
        .bind(request_id).bind(run_id).bind(&tenant)
        .bind("authenticated-ci-principal").bind("forged-policy")
        .bind(&context).bind(&plan_hash).bind(Uuid::new_v4())
        .fetch_one(&operator_pool).await.unwrap();
    assert!(!forged_policy, "Start policy is DBA-bound to SQL LOGIN; caller cannot choose another");
    let duplicate_claim: bool = sqlx::query_scalar(reserve)
        .bind(request_id).bind(run_id).bind(&tenant)
        .bind("authenticated-ci-principal").bind("ci-bounded-approval-v1")
        .bind(&context).bind(&plan_hash).bind(winner)
        .fetch_one(&operator_pool).await.unwrap();
    assert!(!duplicate_claim, "same reservation nonce must not re-open an exclusive claim");

    let mark_unknown: bool = sqlx::query_scalar(
        "SELECT pipeline.mark_operation_dag_one_step_start_unknown_v1($1,$2)",
    )
    .bind(request_id)
    .bind(winner)
    .fetch_one(&operator_pool)
    .await
    .unwrap();
    assert!(mark_unknown, "durably record uncertainty BEFORE external Start RPC");
    let loser_unknown: bool = sqlx::query_scalar(
        "SELECT pipeline.mark_operation_dag_one_step_start_unknown_v1($1,$2)",
    )
    .bind(request_id)
    .bind(loser)
    .fetch_one(&operator_pool)
    .await
    .unwrap();
    assert!(!loser_unknown, "loser cannot mutate winner's durable request state");
    let forbidden_retry: bool = sqlx::query_scalar(reserve)
        .bind(request_id).bind(run_id).bind(&tenant)
        .bind("authenticated-ci-principal").bind("ci-bounded-approval-v1")
        .bind(&context).bind(&plan_hash).bind(Uuid::new_v4())
        .fetch_one(&operator_pool).await.unwrap();
    assert!(!forbidden_retry, "after an unknown outcome, a Start retry is forbidden");

    let unverified_confirmation: bool = sqlx::query_scalar(
        "SELECT pipeline.confirm_operation_dag_one_step_start_v1($1,$2,$3,$4)",
    )
    .bind(request_id)
    .bind(winner)
    .bind("forged-temporal-run-id")
    .bind("d".repeat(64))
    .fetch_one(&operator_pool)
    .await
    .unwrap();
    assert!(!unverified_confirmation,
        "an operator's claimed Temporal run cannot confirm without independent server History governance");

    let persisted_state: String = sqlx::query_scalar(
        "SELECT state FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE request_id=$1",
    )
    .bind(request_id)
    .fetch_one(&pg.pool)
    .await
    .unwrap();
    assert_eq!(persisted_state, "start_outcome_unknown");
    assert!(sqlx::query(
        "UPDATE pipeline.operation_dag_one_step_request_grants_v1
         SET state='unclaimed' WHERE request_id=$1",
    )
    .bind(request_id)
    .execute(&issuer_pool)
    .await
    .is_err(), "issuer cannot rewrite an unknown outcome into a new chance");

    // User-approved pure DTO input is not authenticated crawler evidence.
    // The SQL exception requires an exact-hash single source, a recognized
    // revision-1 pure owner, and a zero-effect/provider/charge budget. Neither
    // a source-requiring Acquisition owner nor a paid-budget pure impersonator
    // may bypass the independent raw-snapshot attestation boundary.
    let source_expected = serde_json::json!({
        "schema_revision": 1,
        "plan_hash": "e".repeat(64),
        "command_hashes": {"one_step": "b".repeat(64)},
        "source_payload_hashes": {"source": "f".repeat(64)},
    });
    let nonzero_provider_limits = serde_json::json!({
        "max_admitted_source_bytes": 65536,
        "max_effect_dispatches": 0,
        "max_provider_requests": 1,
        "currency_code": "USD",
        "max_charge_minor_units": 0,
    });
    let nonzero_effect_limits = serde_json::json!({
        "max_admitted_source_bytes": 65536,
        "max_effect_dispatches": 1,
        "max_provider_requests": 0,
        "currency_code": "USD",
        "max_charge_minor_units": 0,
    });
    let nonzero_charge_limits = serde_json::json!({
        "max_admitted_source_bytes": 65536,
        "max_effect_dispatches": 0,
        "max_provider_requests": 0,
        "currency_code": "USD",
        "max_charge_minor_units": 1,
    });
    let multi_source_expected = serde_json::json!({
        "schema_revision": 1,
        "plan_hash": "e".repeat(64),
        "command_hashes": {"one_step": "b".repeat(64)},
        "source_payload_hashes": {
            "source": "f".repeat(64),
            "extra": "a".repeat(64),
        },
    });
    let mut exact_query = source_expected.clone();
    exact_query["source_payload_hashes"]["source"] = serde_json::json!("b".repeat(64));
    let mut empty_query = exact_query.clone();
    empty_query["source_payload_hashes"] = serde_json::json!({});
    let paid_query_limits = serde_json::json!({
        "max_admitted_source_bytes": 65536,
        "max_effect_dispatches": 1,
        "max_provider_requests": 1,
        "currency_code": "USD",
        "max_charge_minor_units": 1,
    });
    let mut excess_provider_limits = paid_query_limits.clone();
    excess_provider_limits["max_provider_requests"] = serde_json::json!(2);
    for (operation, revision, pinned_expected, input_limits, permitted) in [
        ("cms.review.request", 1, multi_source_expected.clone(), nonzero_effect_limits.clone(), true),
        ("cms.review.request", 1, source_expected.clone(), nonzero_effect_limits.clone(), false),
        ("cms.review.request", 1, multi_source_expected.clone(), nonzero_charge_limits.clone(), false),
        ("cms.review.decision.check", 1, multi_source_expected.clone(), limits.clone(), true),
        ("cms.review.decision.check", 1, multi_source_expected.clone(), nonzero_effect_limits.clone(), false),
        ("cms.review.decision.check", 2, multi_source_expected.clone(), limits.clone(), false),
        ("cms.review.decision.commit", 1, source_expected.clone(), nonzero_effect_limits.clone(), false),
        ("cms.approved_revision.select", 1, multi_source_expected.clone(), nonzero_effect_limits.clone(), true),
        ("cms.approved_revision.select", 1, multi_source_expected.clone(), nonzero_provider_limits.clone(), false),
        ("dataforseo.google_organic.search", 2, exact_query.clone(), paid_query_limits.clone(), true),
        ("dataforseo.google_organic.search", 2, source_expected.clone(), paid_query_limits.clone(), false),
        ("dataforseo.google_organic.search", 2, empty_query.clone(), paid_query_limits.clone(), false),
        ("dataforseo.google_organic.search", 1, exact_query.clone(), paid_query_limits.clone(), false),
        ("dataforseo.google_organic.search", 3, exact_query.clone(), paid_query_limits.clone(), false),
        ("dataforseo.google_organic.search", 2, exact_query.clone(), nonzero_effect_limits.clone(), false),
        ("dataforseo.google_organic.search", 2, exact_query.clone(), excess_provider_limits.clone(), false),
        ("dataforseo.keyword_ideas.discover", 1, exact_query.clone(), paid_query_limits.clone(), true),
        ("dataforseo.keyword_metrics.query", 1, exact_query.clone(), paid_query_limits.clone(), true),
        ("dataforseo.keyword_ideas.discover", 1, source_expected.clone(), paid_query_limits.clone(), false),
        ("dataforseo.keyword_metrics.query", 1, source_expected.clone(), paid_query_limits.clone(), false),
        ("dataforseo.keyword_ideas.discover", 1, empty_query.clone(), paid_query_limits.clone(), false),
        ("dataforseo.keyword_metrics.query", 1, empty_query, paid_query_limits.clone(), false),
        ("dataforseo.keyword_ideas.discover", 2, exact_query.clone(), paid_query_limits.clone(), false),
        ("dataforseo.keyword_metrics.query", 2, exact_query.clone(), paid_query_limits.clone(), false),
        ("dataforseo.keyword_ideas.discover", 1, exact_query.clone(), nonzero_effect_limits.clone(), false),
        ("dataforseo.keyword_metrics.query", 1, exact_query.clone(), nonzero_effect_limits.clone(), false),
        ("dataforseo.keyword_ideas.discover", 1, exact_query.clone(), excess_provider_limits.clone(), false),
        ("dataforseo.keyword_metrics.query", 1, exact_query, excess_provider_limits, false),
        (
            "acquisition.classify_source_page",
            1,
            source_expected.clone(),
            limits.clone(),
            false,
        ),
        (
            "seo_steps.extract_procedural_rules",
            1,
            source_expected.clone(),
            limits.clone(),
            true,
        ),
        (
            "seo_steps.normalize_serp_queries",
            1,
            source_expected.clone(),
            nonzero_provider_limits.clone(),
            false,
        ),
        (
            "semantic.entity_spans",
            1,
            source_expected.clone(),
            limits.clone(),
            true,
        ),
        (
            "semantic.entity_spans",
            1,
            source_expected.clone(),
            nonzero_provider_limits.clone(),
            false,
        ),
        (
            "semantic.entity_spans",
            1,
            source_expected.clone(),
            nonzero_effect_limits.clone(),
            false,
        ),
        (
            "semantic.entity_spans",
            1,
            source_expected.clone(),
            nonzero_charge_limits.clone(),
            false,
        ),
        (
            "semantic.entity_spans",
            2,
            source_expected.clone(),
            limits.clone(),
            false,
        ),
        (
            "semantic.entity_spans",
            1,
            multi_source_expected.clone(),
            limits.clone(),
            false,
        ),
        ("editorial.draft.submit_manual", 1, source_expected.clone(), nonzero_effect_limits.clone(), true),
        ("editorial.draft.submit_manual", 2, source_expected.clone(), nonzero_effect_limits.clone(), false),
        ("editorial.draft.submit_manual", 1, source_expected.clone(), limits.clone(), false),
        ("editorial.draft.submit_manual", 1, source_expected.clone(), nonzero_provider_limits.clone(), false),
        ("editorial.draft.submit_manual", 1, source_expected.clone(), nonzero_charge_limits.clone(), false),
        ("editorial.draft.submit_manual", 1, multi_source_expected, nonzero_effect_limits.clone(), false),
    ] {
        let next_run_id = Uuid::new_v4();
        let next_request_id = Uuid::new_v4();
        let next_approval_id = Uuid::new_v4();
        let next_parent_id = format!("alegria-operation-dag-v2-{next_run_id}");
        let next_plan_hash = "e".repeat(64);
        sqlx::query(
            "INSERT INTO pipeline.operation_dag_business_runs_v1
               (run_id,tenant_id,context_key,plan_hash,parent_workflow_id,expires_at)
             VALUES ($1,$2,$3,$4,$5,clock_timestamp()+interval '15 minutes')",
        )
        .bind(next_run_id).bind(&tenant).bind(&context)
        .bind(&next_plan_hash).bind(&next_parent_id)
        .execute(&business_pool).await.unwrap();
        sqlx::query(grant_fields)
            .bind(next_approval_id).bind(next_request_id).bind(next_run_id)
            .bind(&tenant).bind("authenticated-ci-principal")
            .bind("ci-bounded-approval-v1").bind(&context)
            .bind(operation).bind(revision)
            .bind(&next_parent_id).bind(&next_plan_hash)
            .bind(pinned_expected.to_string()).bind(input_limits.to_string())
            .execute(&approver_pool).await.unwrap();
        sqlx::query(grant_insert)
            .bind(next_approval_id).bind(next_request_id).bind(next_run_id)
            .bind(&tenant).bind("authenticated-ci-principal")
            .bind("ci-bounded-approval-v1").bind(&context)
            .bind(operation).bind(revision)
            .bind(&next_parent_id).bind(&next_plan_hash)
            .bind(pinned_expected.to_string()).bind(input_limits.to_string())
            .execute(&issuer_pool).await.unwrap();
        let reserved: bool = sqlx::query_scalar(reserve)
            .bind(next_request_id).bind(next_run_id).bind(&tenant)
            .bind("authenticated-ci-principal").bind("ci-bounded-approval-v1")
            .bind(&context).bind(&next_plan_hash).bind(Uuid::new_v4())
            .fetch_one(&operator_pool).await.unwrap();
        assert_eq!(reserved, permitted,
            "{operation}: latest reservation must preserve exact operation-specific authority");
    }


    // SQL transaction only: synthetic parent bytes are not a real Temporal
    // History and this fixture is not typed editorial renderer acceptance.
    let task_issuer = format!("manual_task_issuer_{nonce}");
    let governance = format!("manual_governance_{nonce}");
    let completion = format!("manual_completion_{nonce}");
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE ROLE {task_issuer} LOGIN NOINHERIT PASSWORD '{PASSWORD}';
         CREATE ROLE {governance} LOGIN NOINHERIT PASSWORD '{PASSWORD}';
         CREATE ROLE {completion} LOGIN NOINHERIT PASSWORD '{PASSWORD}';
         GRANT USAGE ON SCHEMA pipeline TO {task_issuer},{governance},{completion};
         GRANT EXECUTE ON FUNCTION pipeline.issue_manual_editorial_task_v1(uuid,text,text,jsonb) TO {task_issuer};
         GRANT INSERT ON pipeline.operation_dag_run_governance_v2 TO {governance};
         GRANT EXECUTE ON FUNCTION pipeline.complete_manual_editorial_task_v1(uuid,text,bytea,text,bytea,bytea)
             TO {completion},{foreign};
         GRANT EXECUTE ON FUNCTION pipeline.read_manual_editorial_completion_input_v1(uuid,text,bytea,bytea)
             TO {completion},{foreign};"
    ))).execute(&pg.pool).await.unwrap();
    for role in [&task_issuer, &governance, &completion] {
        sqlx::query("INSERT INTO pipeline.tenant_role_ownership(role_name,tenant_id) VALUES ($1::name,$2)")
            .bind(role).bind(&tenant).execute(&pg.pool).await.unwrap();
    }
    let task_pool = sqlx::PgPool::connect(&as_role(&task_issuer)).await.unwrap();
    let governance_pool = sqlx::PgPool::connect(&as_role(&governance)).await.unwrap();
    let completion_pool = sqlx::PgPool::connect(&as_role(&completion)).await.unwrap();
    let origin_run = Uuid::new_v4();
    let submission_run = Uuid::new_v4();
    let submission_parent = format!("alegria-operation-dag-v2-{submission_run}");
    let origin_plan = "1".repeat(64);
    let submission_plan = "2".repeat(64);
    for (run, plan) in [(origin_run, &origin_plan), (submission_run, &submission_plan)] {
        sqlx::query("INSERT INTO pipeline.operation_dag_business_runs_v1
             (run_id,tenant_id,context_key,plan_hash,parent_workflow_id,expires_at)
             VALUES ($1,$2,$3,$4,$5,clock_timestamp()+interval '15 minutes')")
            .bind(run).bind(&tenant).bind(&context).bind(plan)
            .bind(format!("alegria-operation-dag-v2-{run}"))
            .execute(&business_pool).await.unwrap();
    }
    let task_input = serde_json::json!({
        "run_id":origin_run.to_string(),
        "provider_policy":"chat_manual",
        "request":{"run_id":origin_run.to_string(),"request_key":"kitchen-request",
            "output_contract":"llm_draft_candidate@2","provider_policy":"chat_manual",
            "editorial_brief":{"page_node_key":"kitchen"}}
    });
    let task = sqlx::query("SELECT * FROM pipeline.issue_manual_editorial_task_v1($1,$2,$3,$4)")
        .bind(origin_run).bind(&context).bind(&origin_plan)
        .bind(sqlx::types::Json(task_input)).fetch_one(&task_pool).await.unwrap();
    let task_id: String = sqlx::Row::get(&task,"task_id");
    let input_hash: String = sqlx::Row::get(&task,"input_sha256");
    let scope = serde_json::json!({"tenant_id":tenant,"run_id":submission_run.to_string()});
    let submission = serde_json::json!({"scope":scope,"task_id":task_id,
        "input_sha256":input_hash,"model":"manual-model",
        "response":{"title":"Kitchen warranty","description":"Coverage",
            "claims":{"overview":[{"support_ref":"source-1","text":"Five years","question":"",
                "evidence_spans":[]}]}}});
    let submission_bytes = serde_json::to_vec(&submission).unwrap();
    let operation = serde_json::json!({"id":"editorial.draft.submit_manual","revision":1});
    let parent = serde_json::json!({
        "schema_revision":6,
        "plan":{"hash":submission_plan,"scope":scope,
            "allowed_effects":["pg.editorial.manual_submission"],
            "nodes":[{"instance":"one_step","operation":operation,
                "inputs":{"input":{"source":"external","artifact":"source"}},
                "permitted_effects":["pg.editorial.manual_submission"]}]},
        "admitted":{"source":{"schema":{"id":"editorial.manual_submission","revision":1},
            "scope":scope,"payload":submission_bytes}},
        "owner_commands":{"one_step":{"operation":operation,"owner":"postgres_store",
            "command_bytes":[123,125]}}
    });
    let parent_bytes = serde_json::to_vec(&parent).unwrap();
    let parent_sha: String = sqlx::query_scalar("SELECT encode(public.digest($1::bytea,'sha256'),'hex')")
        .bind(&parent_bytes).fetch_one(&pg.pool).await.unwrap();
    let expected = serde_json::json!({"schema_revision":1,"plan_hash":submission_plan,
        "command_hashes":{"one_step":operation_protocol::owner_content_hash(b"{}")},
        "source_payload_hashes":{"source":operation_protocol::owner_content_hash(&submission_bytes)}});
    let manual_request = Uuid::new_v4();
    let manual_approval = Uuid::new_v4();
    for (sql,pool) in [(grant_fields,&approver_pool),(grant_insert,&issuer_pool)] {
        sqlx::query(sql).bind(manual_approval).bind(manual_request).bind(submission_run)
            .bind(&tenant).bind("authenticated-ci-principal").bind("ci-bounded-approval-v1")
            .bind(&context).bind("editorial.draft.submit_manual").bind(1_i32)
            .bind(&submission_parent).bind(&submission_plan)
            .bind(expected.to_string()).bind(nonzero_effect_limits.to_string())
            .execute(pool).await.unwrap();
    }
    let claim_nonce = Uuid::new_v4();
    assert!(sqlx::query_scalar::<_,bool>(reserve)
        .bind(manual_request).bind(submission_run).bind(&tenant)
        .bind("authenticated-ci-principal").bind("ci-bounded-approval-v1")
        .bind(&context).bind(&submission_plan).bind(claim_nonce)
        .fetch_one(&operator_pool).await.unwrap());
    assert!(sqlx::query_scalar::<_,bool>(
        "SELECT pipeline.mark_operation_dag_one_step_start_unknown_v1($1,$2)")
        .bind(manual_request).bind(claim_nonce).fetch_one(&operator_pool).await.unwrap());
    let parent_run = format!("sql-fixture-{nonce}");
    sqlx::query("INSERT INTO pipeline.operation_dag_run_governance_v2
        (canonical_run_id,tenant_id,context_key,parent_workflow_id,parent_workflow_run_id,
         parent_workflow_type,parent_task_queue,plan_hash,parent_start_sha256,expires_at)
        VALUES ($1,$2,$3,$4,$5,'AlegriaOperationDagV2Workflow','alegria-operation-dag-v2',
                $6,$7,clock_timestamp()+interval '4 minutes')")
        .bind(submission_run).bind(&tenant).bind(&context).bind(&submission_parent)
        .bind(&parent_run).bind(&submission_plan).bind(&parent_sha)
        .execute(&governance_pool).await.unwrap();
    assert!(sqlx::query_scalar::<_,bool>(
        "SELECT pipeline.confirm_operation_dag_one_step_start_v1($1,$2,$3,$4)")
        .bind(manual_request).bind(claim_nonce).bind(&parent_run).bind(&parent_sha)
        .fetch_one(&operator_pool).await.unwrap());
    let result_bytes = serde_json::to_vec(&serde_json::json!({
        "page_node_key":"kitchen","draft_key":"sql-fixture-draft","draft":{"body_markdown":"fixture"}
    })).unwrap();
    let dispatch = "3".repeat(64);
    let complete = "SELECT result_bytes FROM pipeline.complete_manual_editorial_task_v1($1,$2,$3,$4,$5,$6)";
    let mut changed_submission = submission.clone();
    changed_submission["model"] = serde_json::json!("substituted-model");
    let changed_bytes = serde_json::to_vec(&changed_submission).unwrap();
    assert!(sqlx::query_scalar::<_,Vec<u8>>(complete)
        .bind(manual_request).bind(&parent_run).bind(&parent_bytes).bind(&dispatch)
        .bind(&changed_bytes).bind(&result_bytes).fetch_one(&completion_pool).await.is_err());
    assert!(sqlx::query_scalar::<_,Vec<u8>>(complete)
        .bind(manual_request).bind(&parent_run).bind(&parent_bytes).bind(&dispatch)
        .bind(&submission_bytes).bind(&result_bytes).fetch_one(&foreign_pool).await.is_err());
    let read = "SELECT * FROM pipeline.read_manual_editorial_completion_input_v1($1,$2,$3,$4)";
    let loaded: (Uuid, Vec<u8>, String, String) = sqlx::query_as(read)
        .bind(submission_run).bind(&parent_run).bind(&parent_bytes).bind(&submission_bytes)
        .fetch_one(&completion_pool).await.unwrap();
    assert_eq!(loaded.0,manual_request);
    assert_eq!(loaded.2,operation_protocol::owner_content_hash(&submission_bytes));
    assert_eq!(loaded.3,operation_protocol::owner_content_hash(b"{}"));
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&loaded.1).unwrap()["run_id"],origin_run.to_string());
    for (pool, bytes) in [(&foreign_pool,&submission_bytes),(&completion_pool,&changed_bytes)] {
        assert!(sqlx::query(read).bind(submission_run).bind(&parent_run).bind(&parent_bytes)
            .bind(bytes).fetch_one(pool).await.is_err());
    }
    assert!(sqlx::query(read).bind(submission_run).bind("wrong-parent-run").bind(&parent_bytes)
        .bind(&submission_bytes).fetch_one(&completion_pool).await.is_err());
    let result: Vec<u8> = sqlx::query_scalar(complete)
        .bind(manual_request).bind(&parent_run).bind(&parent_bytes).bind(&dispatch)
        .bind(&submission_bytes).bind(&result_bytes).fetch_one(&completion_pool).await.unwrap();
    assert_eq!(result,result_bytes);
    completion_pool.close().await;
    let restarted = sqlx::PgPool::connect(&as_role(&completion)).await.unwrap();
    let retry: Vec<u8> = sqlx::query_scalar(complete)
        .bind(manual_request).bind(&parent_run).bind(&parent_bytes).bind(&dispatch)
        .bind(&submission_bytes).bind(&result_bytes).fetch_one(&restarted).await.unwrap();
    assert_eq!(retry,result_bytes);
    let retry_input: (Uuid, Vec<u8>, String, String) = sqlx::query_as(read)
        .bind(submission_run).bind(&parent_run).bind(&parent_bytes).bind(&submission_bytes)
        .fetch_one(&restarted).await.unwrap();
    assert_eq!(retry_input,loaded);
    let changed_result = serde_json::to_vec(&serde_json::json!({
        "page_node_key":"kitchen","draft_key":"changed-draft","draft":{"body_markdown":"other"}
    })).unwrap();
    assert!(sqlx::query_scalar::<_,Vec<u8>>(complete)
        .bind(manual_request).bind(&parent_run).bind(&parent_bytes).bind(&dispatch)
        .bind(&submission_bytes).bind(&changed_result).fetch_one(&restarted).await.is_err());
    let state: String = sqlx::query_scalar("SELECT job_status FROM pipeline.manual_llm_jobs WHERE task_id=$1")
        .bind(&task_id).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(state,"completed");

    // SQL-only proof of the generation send fence; these synthetic bytes
    // are not actual server History, verified evidence or a provider call.
    let quote_issuer = format!("editorial_quote_{nonce}");
    let generator = format!("editorial_generator_{nonce}");
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE ROLE {quote_issuer} LOGIN NOINHERIT PASSWORD '{PASSWORD}';
         CREATE ROLE {generator} LOGIN NOINHERIT PASSWORD '{PASSWORD}';
         GRANT USAGE ON SCHEMA pipeline TO {quote_issuer},{generator};
         GRANT INSERT ON pipeline.editorial_generation_admissions_v1 TO {quote_issuer};
         GRANT EXECUTE ON FUNCTION pipeline.begin_editorial_generation_v1(uuid,text,text,text,bytea,bytea,bytea,text,text,text),
           pipeline.confirm_editorial_generation_v1(uuid,uuid,text,bytea,bytea,bigint,integer,bigint),
           pipeline.read_editorial_generation_admission_v1(uuid,text,bytea,bytea),
           pipeline.read_editorial_generation_receipt_v1(uuid,text,text,text)
           TO {generator},{foreign};"
    ))).execute(&pg.pool).await.unwrap();
    for role in [&quote_issuer,&generator] {
        sqlx::query("INSERT INTO pipeline.tenant_role_ownership(role_name,tenant_id) VALUES ($1::name,$2)")
            .bind(role).bind(&tenant).execute(&pg.pool).await.unwrap();
    }
    let quote_pool=sqlx::PgPool::connect(&as_role(&quote_issuer)).await.unwrap();
    let gen_pool=sqlx::PgPool::connect(&as_role(&generator)).await.unwrap();
    let paid_limits=serde_json::json!({
        "max_admitted_source_bytes":65536,"max_effect_dispatches":1,
        "max_provider_requests":1,"currency_code":"USD","max_charge_minor_units":1
    });
    let begin="SELECT * FROM pipeline.begin_editorial_generation_v1($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)";
    let confirm="SELECT pipeline.confirm_editorial_generation_v1($1,$2,$3,$4,$5,$6,$7,$8)";
    for complete_result in [false,true] {
        let run=Uuid::new_v4();
        let request=Uuid::new_v4();
        let approval=Uuid::new_v4();
        let parent_id=format!("alegria-operation-dag-v2-{run}");
        let parent_run=Uuid::new_v4().to_string();
        let child_run=Uuid::new_v4().to_string();
        let plan="a".repeat(64);
        let scope=serde_json::json!({"tenant_id":tenant,"run_id":run.to_string()});
        let source=serde_json::to_vec(&serde_json::json!({
            "scope":scope,"provider":"openai","model":"test-model",
            "truth_snapshot_ref":"fixture-snapshot","max_output_tokens":1000,
            "max_cost_usd_micros":10000
        })).unwrap();
        let source_hash=operation_protocol::owner_content_hash(&source);
        let command_hash=operation_protocol::owner_content_hash(b"{}");
        let body=b"{\"model\":\"test-model\"}";
        let prompt_hash=operation_protocol::owner_content_hash(b"fixture-prompt");
        let dispatch=operation_protocol::owner_content_hash(run.as_bytes());
        let op=serde_json::json!({"id":"editorial.draft.generate","revision":1});
        let parent=serde_json::to_vec(&serde_json::json!({
            "schema_revision":6,"plan":{"hash":plan,"scope":scope,
              "allowed_effects":["editorial.provider.generate"],
              "nodes":[{"instance":"one_step","operation":op,
                "inputs":{"input":{"source":"external","artifact":"source"}},
                "permitted_effects":["editorial.provider.generate"]}]},
            "admitted":{"source":{"schema":{"id":"editorial.generation_request","revision":1},
                "scope":scope,"payload":source}},
            "owner_commands":{"one_step":{"operation":op,"owner":"editorial_provider","command_bytes":[123,125]}}
        })).unwrap();
        let parent_sha:String=sqlx::query_scalar("SELECT encode(public.digest($1::bytea,'sha256'),'hex')")
            .bind(&parent).fetch_one(&pg.pool).await.unwrap();
        sqlx::query("INSERT INTO pipeline.operation_dag_business_runs_v1
            (run_id,tenant_id,context_key,plan_hash,parent_workflow_id,expires_at)
            VALUES ($1,$2,$3,$4,$5,clock_timestamp()+interval '10 minutes')")
            .bind(run).bind(&tenant).bind(&context).bind(&plan).bind(&parent_id)
            .execute(&business_pool).await.unwrap();
        let expected=serde_json::json!({"schema_revision":1,"plan_hash":plan,
            "command_hashes":{"one_step":command_hash},"source_payload_hashes":{"source":source_hash}});
        for (sql,pool) in [(grant_fields,&approver_pool),(grant_insert,&issuer_pool)] {
            sqlx::query(sql).bind(approval).bind(request).bind(run).bind(&tenant)
                .bind("authenticated-ci-principal").bind("ci-bounded-approval-v1").bind(&context)
                .bind("editorial.draft.generate").bind(1_i32).bind(&parent_id).bind(&plan)
                .bind(expected.to_string()).bind(paid_limits.to_string()).execute(pool).await.unwrap();
        }
        let claim=Uuid::new_v4();
        let reserve_paid=|| sqlx::query_scalar::<_,bool>(reserve)
            .bind(request).bind(run).bind(&tenant).bind("authenticated-ci-principal")
            .bind("ci-bounded-approval-v1").bind(&context).bind(&plan).bind(claim)
            .fetch_one(&operator_pool);
        assert!(!reserve_paid().await.unwrap(),"no quote cannot reserve");
        let issue_quote=|pool: &sqlx::PgPool,cost:i64| {
            let pool=pool.clone();
            let source=source.clone();
            let source_hash=source_hash.clone();
            let command_hash=command_hash.clone();
            let prompt_hash=prompt_hash.clone();
            let tenant=tenant.clone();
            async move {
                sqlx::query("INSERT INTO pipeline.editorial_generation_admissions_v1
                    (grant_id,run_id,tenant_id,instance_id,artifact_id,source_hash,command_hash,source_bytes,
                    request_body,prompt_hash,provider,model,max_input_tokens,max_output_tokens,input_rate,
                    output_rate,fixed_charge,max_cost,expires_at)
                    VALUES ($1,$2,$3,'one_step','source',$4,$5,$6,$7,$8,'openai','test-model',
                    2000,1000,1000000,2000000,1,$9,clock_timestamp()+interval '3 minutes')")
                    .bind(request).bind(run).bind(tenant).bind(source_hash).bind(command_hash)
                    .bind(source).bind(body.as_slice()).bind(prompt_hash).bind(cost).execute(&pool).await
            }
        };
        assert!(issue_quote(&gen_pool,4001).await.is_err());
        assert!(issue_quote(&quote_pool,4000).await.is_err(),"incorrect quote arithmetic");
        issue_quote(&quote_pool,4001).await.unwrap();
        assert!(reserve_paid().await.unwrap());
        assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.mark_operation_dag_one_step_start_unknown_v1($1,$2)")
            .bind(request).bind(claim).fetch_one(&operator_pool).await.unwrap());
        sqlx::query("INSERT INTO pipeline.operation_dag_run_governance_v2
            (canonical_run_id,tenant_id,context_key,parent_workflow_id,parent_workflow_run_id,
            parent_workflow_type,parent_task_queue,plan_hash,parent_start_sha256,expires_at)
            VALUES ($1,$2,$3,$4,$5,'AlegriaOperationDagV2Workflow','alegria-operation-dag-v2',
                $6,$7,clock_timestamp()+interval '2 minutes')")
            .bind(run).bind(&tenant).bind(&context).bind(&parent_id).bind(&parent_run)
            .bind(&plan).bind(&parent_sha).execute(&governance_pool).await.unwrap();
        assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.confirm_operation_dag_one_step_start_v1($1,$2,$3,$4)")
            .bind(request).bind(claim).bind(&parent_run).bind(&parent_sha)
            .fetch_one(&operator_pool).await.unwrap());
        let read_admission = "SELECT * FROM pipeline.read_editorial_generation_admission_v1($1,$2,$3,$4)";
        let loaded: (Uuid,String,String,String,Vec<u8>,String,String,i64,i32,i64,i64,i64,i64) =
            sqlx::query_as(read_admission).bind(run).bind(&parent_run)
            .bind(&parent).bind(&source).fetch_one(&gen_pool).await.unwrap();
        assert_eq!(loaded.0,request);
        assert_eq!(loaded.1,source_hash);
        assert_eq!(loaded.2,command_hash);
        assert_eq!(loaded.3,prompt_hash);
        assert_eq!(loaded.4,body);
        assert_eq!((loaded.5.as_str(),loaded.6.as_str()),("openai","test-model"));
        assert_eq!((loaded.7,loaded.8,loaded.9,loaded.10,loaded.11,loaded.12),
            (2000,1000,1000000,2000000,1,4001));
        for (pool, bytes) in [(&foreign_pool,source.as_slice()),(&gen_pool,b"changed".as_slice())] {
            assert!(sqlx::query(read_admission).bind(run).bind(&parent_run)
                .bind(&parent).bind(bytes).fetch_one(pool).await.is_err());
        }
        let read_receipt="SELECT * FROM pipeline.read_editorial_generation_receipt_v1($1,$2,$3,$4)";
        let acquire=|pool: &sqlx::PgPool,request_body: &[u8]| {
            let pool=pool.clone();
            let request_body=request_body.to_vec();
            let parent_run=parent_run.clone();
            let child_run=child_run.clone();
            let dispatch=dispatch.clone();
            let parent=parent.clone();
            let source=source.clone();
            let source_hash=source_hash.clone();
            let command_hash=command_hash.clone();
            let prompt_hash=prompt_hash.clone();
            async move {
                sqlx::query_as::<_,(String,Option<Uuid>,Option<Vec<u8>>,Option<String>)>(begin)
                    .bind(request).bind(parent_run).bind(child_run).bind(dispatch)
                    .bind(parent).bind(source).bind(request_body).bind(source_hash)
                    .bind(command_hash).bind(prompt_hash).fetch_one(&pool).await
            }
        };
        assert!(acquire(&foreign_pool,body).await.is_err());
        assert!(acquire(&gen_pool,b"changed").await.is_err());
        let (left,right)=tokio::join!(acquire(&gen_pool,body),acquire(&gen_pool,body));
        let (left,right)=(left.unwrap(),right.unwrap());
        let (started,unknown)=if left.0=="started" {(left,right)} else {(right,left)};
        assert_eq!(started.0,"started");
        assert_eq!(unknown.0,"uncertain");
        assert!(unknown.1.is_none());
        let permit=started.1.unwrap();
        assert!(sqlx::query("SELECT send_nonce FROM pipeline.editorial_generation_attempts_v1")
            .fetch_one(&gen_pool).await.is_err(),"send permit cannot be read back");
        if complete_result {
            let response=b"provider-fixture";
            let output=b"typed-output-fixture";
            let commit=|nonce:Uuid,cost:i64,result:&[u8]| {
                let pool=gen_pool.clone();
                let result=result.to_vec();
                let dispatch=dispatch.clone();
                async move {
                    sqlx::query_scalar::<_,String>(confirm).bind(request).bind(nonce).bind(dispatch)
                        .bind(response.as_slice()).bind(result).bind(123_i64).bind(456_i32)
                        .bind(cost).fetch_one(&pool).await
                }
            };
            assert!(commit(Uuid::new_v4(),1036,output).await.is_err());
            assert!(commit(permit,1035,output).await.is_err());
            let sha=commit(permit,1036,output).await.unwrap();
            assert_eq!(commit(permit,1036,output).await.unwrap(),sha);
            assert!(commit(permit,1036,b"other").await.is_err());
            let replay=acquire(&gen_pool,body).await.unwrap();
            assert_eq!(replay,("confirmed".into(),None,Some(output.to_vec()),Some(sha.clone())));
            let stored: (Vec<u8>,Vec<u8>,String,i64,i32,i64) = sqlx::query_as(read_receipt)
                .bind(request).bind(&parent_run).bind(&child_run).bind(&dispatch)
                .fetch_one(&gen_pool).await.unwrap();
            assert_eq!(stored,(response.to_vec(),output.to_vec(),sha,123,456,1036));
            assert!(sqlx::query(read_receipt).bind(request).bind(&parent_run)
                .bind("wrong-child").bind(&dispatch).fetch_one(&gen_pool).await.is_err());
            assert!(sqlx::query(read_receipt).bind(request).bind(&parent_run)
                .bind(&child_run).bind(&dispatch).fetch_one(&foreign_pool).await.is_err());
        } else {
            // New DB connection simulates loss of the original send permit.
            let restarted=sqlx::PgPool::connect(&as_role(&generator)).await.unwrap();
            let replay=acquire(&restarted,body).await.unwrap();
            assert_eq!(replay,("uncertain".into(),None,None,None));
            assert!(sqlx::query(read_receipt).bind(request).bind(&parent_run)
                .bind(&child_run).bind(&dispatch).fetch_optional(&restarted).await.unwrap().is_none());
            restarted.close().await;
        }
    }
    // A real tenant read-only LOGIN sees existing planned page identities
    // and required links, not caller-proposed links. This fixture has no
    // verified facts; an empty support set is explicit, never fabricated.
    let evidence_reader=format!("editorial_evidence_{nonce}");
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE ROLE {evidence_reader} LOGIN NOINHERIT PASSWORD '{PASSWORD}';
         GRANT USAGE ON SCHEMA pipeline TO {evidence_reader};
         GRANT EXECUTE ON FUNCTION pipeline.observe_editorial_evidence_v1(text,text,text,text)
            TO {evidence_reader},{foreign},{generator};"
    ))).execute(&pg.pool).await.unwrap();
    sqlx::query("INSERT INTO pipeline.tenant_role_ownership(role_name,tenant_id) VALUES ($1::name,$2)")
        .bind(&evidence_reader).bind(&tenant).execute(&pg.pool).await.unwrap();
    let evidence_pool=sqlx::PgPool::connect(&as_role(&evidence_reader)).await.unwrap();
    let site_scope=format!("site-scope-{nonce}");
    let page=format!("page-{nonce}");
    let target=format!("target-{nonce}");
    sqlx::query("INSERT INTO site.site_scopes(scope_signature,locale,context_key) VALUES($1,'ru',$2)")
        .bind(&site_scope).bind(&context).execute(&pg.pool).await.unwrap();
    for (key,slug) in [(&page,"source"),(&target,"target")] {
        sqlx::query("INSERT INTO site.page_nodes(page_node_key,scope_signature,page_type_key,dominant_intent,
            canonical_slug,canonical_url_path,lifecycle_state)
            VALUES($1,$2,'overview_page','informational',$3,$4,'planned')")
            .bind(key).bind(&site_scope).bind(slug).bind(format!("/{nonce}/{slug}/"))
            .execute(&pg.pool).await.unwrap();
    }
    sqlx::query("INSERT INTO site.link_recommendations(link_recommendation_key,scope_signature,
        source_page_key,target_page_key,required_flag,status) VALUES($1,$2,$3,$4,true,'accepted')")
        .bind(format!("link-{nonce}")).bind(&site_scope).bind(&page).bind(&target)
        .execute(&pg.pool).await.unwrap();
    let observe="SELECT pipeline.observe_editorial_evidence_v1($1,$2,$3,$4)";
    let observed:serde_json::Value=sqlx::query_scalar(observe)
        .bind(&tenant).bind(&context).bind(&page).bind("Applicants")
        .fetch_one(&evidence_pool).await.unwrap();
    assert_eq!(observed["locale"],"ru");
    assert_eq!(observed["support"],serde_json::json!([]));
    assert_eq!(observed["required_links"][0]["target_page_key"],target);
    assert_eq!(observed["required_links"][0]["provenance_hash"].as_str().unwrap().len(),64);

    // Explicit persisted Truth fixture, not a claim that semantic
    // adjudication or provider execution has occurred in this test.
    let curator=format!("editorial_curator_{nonce}");
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE ROLE {curator} LOGIN NOINHERIT PASSWORD '{PASSWORD}';
         GRANT USAGE ON SCHEMA pipeline TO {curator};
         GRANT EXECUTE ON FUNCTION pipeline.confirm_truth_source_policy_v1(text,text,text,text),
             pipeline.revoke_truth_source_policy_v1(text,text,uuid) TO {curator};"
    ))).execute(&pg.pool).await.unwrap();
    sqlx::query("INSERT INTO pipeline.tenant_role_ownership(role_name,tenant_id) VALUES ($1::name,$2)")
        .bind(&curator).bind(&tenant).execute(&pg.pool).await.unwrap();
    let curator_pool=sqlx::PgPool::connect(&as_role(&curator)).await.unwrap();
    let url=format!("https://example.test/{nonce}/fees");
    let quote="Consular fee is 35 EUR";
    let html=format!("<html><p>{quote}</p></html>");
    let html_hash=operation_protocol::owner_content_hash(html.as_bytes());
    let section_hash=operation_protocol::owner_content_hash(quote.as_bytes());
    let candidate=format!("editorial-candidate-{nonce}");
    let rule=format!("editorial-rule-{nonce}");
    sqlx::query("INSERT INTO kb.sources(source_key,source_type,source_label,authority_class,
        trust_level,independence_group_key,freshness_ttl_days)
        VALUES($1,'government','Disposable source','primary_authority',5,'fixture-authority',14)")
        .bind(&url).execute(&pg.pool).await.unwrap();
    let raw_id:i64=sqlx::query_scalar("INSERT INTO raw.pages(url,domain,dtype,status_code,raw_html,
        raw_html_bytes,content_hash,tenant_id,final_url,content_type)
        VALUES($1,'example.test','html',200,$2,$3,$4,$5,$1,'text/html') RETURNING id")
        .bind(&url).bind(&html).bind(html.len() as i32).bind(&html_hash).bind(&tenant)
        .fetch_one(&pg.pool).await.unwrap();
    let section:i64=sqlx::query_scalar("INSERT INTO raw.sections(page_id,content_md,content_hash,tenant_id,
        section_order,heading_path,heading_level,section_type)
        VALUES($1,$2,$3,$4,0,'fees',1,'paragraph') RETURNING id")
        .bind(raw_id).bind(quote).bind(&section_hash).bind(&tenant)
        .fetch_one(&pg.pool).await.unwrap();
    sqlx::query("INSERT INTO extracted.rule_candidates(rule_candidate_id,context_key,raw_section_id,
        role,concept_canonical_key,raw_mention,params,confidence,evidence_section_id,evidence_quote,
        span_start,span_end,source_key,source_snapshot_hash,llm_provider,llm_model,prompt_version,epistemic_status)
        VALUES($1,$2,$3,'FEE_ITEM','consular_fee',$4,'{\"amount\":35,\"currency\":\"EUR\"}'::jsonb,
        0.99,$3,$4,0,$5,$6,$7,'fixture','fixture','fixture','verified')")
        .bind(&candidate).bind(&context).bind(section).bind(quote).bind(quote.len() as i32)
        .bind(&url).bind(&section_hash).execute(&pg.pool).await.unwrap();
    sqlx::query("INSERT INTO verified.rule_instances(rule_instance_id,context_key,rule_type_key,
        concept_key,role_type,params,status,source_key,rule_candidate_id,evidence_section_id,
        evidence_quote,span_start,span_end,source_snapshot_hash,verification_method,
        publish_admissibility,freshness_class,completeness_class)
        VALUES($1,$2,'fee_item','consular_fee','fee_item','{\"amount\":35,\"currency\":\"EUR\"}'::jsonb,
        'verified',$3,$4,$5,$6,0,$7,$8,'fixture-verified','admissible','fresh','complete')")
        .bind(&rule).bind(&context).bind(&url).bind(&candidate).bind(section).bind(quote)
        .bind(quote.len() as i32).bind(&section_hash).execute(&pg.pool).await.unwrap();
    let read=||sqlx::query_scalar::<_,serde_json::Value>(observe)
        .bind(&tenant).bind(&context).bind(&page).bind("Applicants").fetch_one(&evidence_pool);
    assert_eq!(read().await.unwrap()["support"],serde_json::json!([]),
        "verified flag alone must not replace independent source confirmation");
    let policy:String=sqlx::query_scalar("SELECT pipeline.truth_source_policy_hash_v1(s)
        FROM kb.sources s WHERE s.source_key=$1").bind(&url).fetch_one(&pg.pool).await.unwrap();
    let confirmation:Uuid=sqlx::query_scalar("SELECT pipeline.confirm_truth_source_policy_v1($1,$2,$3,$4)")
        .bind(&tenant).bind(&context).bind(&url).bind(&policy).fetch_one(&curator_pool).await.unwrap();
    let current=read().await.unwrap();
    assert_eq!(current["support"].as_array().unwrap().len(),1);
    assert_eq!(current["support"][0]["support"]["support_ref"],rule);
    assert_eq!(current["support"][0]["support"]["fragment_text"],quote);
    assert_eq!(current["support"][0]["support"]["source_url"],url);
    assert_eq!(current["support"][0]["provenance_hash"].as_str().unwrap().len(),64);
    sqlx::query("UPDATE verified.rule_instances SET evidence_quote='forged quote' WHERE rule_instance_id=$1")
        .bind(&rule).execute(&pg.pool).await.unwrap();
    assert_eq!(read().await.unwrap()["support"],serde_json::json!([]));
    sqlx::query("UPDATE verified.rule_instances SET evidence_quote=$2 WHERE rule_instance_id=$1")
        .bind(&rule).bind(quote).execute(&pg.pool).await.unwrap();
    assert_eq!(read().await.unwrap()["support"],current["support"]);

    // Apply the forward-only issuer fence AFTER the prior migration's
    // isolated one-send tests. The new path must reject unattested quotes,
    // with no legacy bypass for a fresh reservation or provider send.
    sqlx::raw_sql(include_str!("../../../../../db/migrations/20261203_0009_editorial_generation_evidence_issuance.sql"))
        .execute(&pg.pool).await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "GRANT EXECUTE ON FUNCTION pipeline.read_editorial_generation_issuance_v1(uuid),
         pipeline.issue_editorial_generation_admission_v1(uuid,bytea,bytea,text,text,text,jsonb,text,bigint,integer,bigint,bigint,bigint)
         TO {evidence_reader},{foreign};"
    ))).execute(&pg.pool).await.unwrap();
    let run=Uuid::new_v4();
    let request=Uuid::new_v4();
    let approval=Uuid::new_v4();
    let parent_id=format!("alegria-operation-dag-v2-{run}");
    let parent_run=Uuid::new_v4().to_string();
    let child_run=Uuid::new_v4().to_string();
    let plan="a".repeat(64);
    let scope=serde_json::json!({"tenant_id":tenant,"run_id":run.to_string()});
    // Build the real issuer's strict input from the independently read SQL
    // observation. The source remains sealed in the same one-step grant.
    use editorial_core::editorial_effect_contracts::{
        EditorialEffectScopeV1, EditorialProviderV1, GenerateEditorialDraftInputV1,
    };
    use editorial_core::generation::OpenAiEditorialTariffV1;
    use editorial_core::operation_owner_schema_json::decode_editorial_evidence_observation;
    use editorial_core::owner_pure_operations::{
        AssembleEditorialDraft, EditorialAssemblyBriefV1, EditorialAssemblyInputV1,
        EditorialAssemblySectionV1, EditorialQualityPolicyV1, OwnerPureOperation,
    };
    let evidence = decode_editorial_evidence_observation(current.to_string().as_bytes()).unwrap();
    let run_scope = operation_protocol::RunScope {
        tenant_id: tenant.clone(),
        run_id: run.to_string(),
    };
    let assembly = AssembleEditorialDraft::evaluate(&EditorialAssemblyInputV1 {
        policy: EditorialQualityPolicyV1::ExistingTypedEditorial,
        brief: EditorialAssemblyBriefV1 {
            page_node_key: page.clone(),
            title: "Consular fees".into(),
            locale: "ru".into(),
            target_audience: "Applicants".into(),
            expertise_goal: "Explain official fees".into(),
            sections: vec![
                EditorialAssemblySectionV1 {
                    role: "fees".into(),
                    heading: "Fees".into(),
                    required: true,
                },
                EditorialAssemblySectionV1 {
                    role: "related_pages".into(),
                    heading: "Related pages".into(),
                    required: true,
                },
            ],
            required_link_targets: vec![target.clone()],
        },
        support: evidence.support.iter().map(|row| row.support.clone()).collect(),
    }).unwrap();
    let input = GenerateEditorialDraftInputV1 {
        scope: EditorialEffectScopeV1 {
            tenant_id: tenant.clone(),
            run_id: run.to_string(),
        },
        request_id: request.to_string(),
        truth_snapshot_ref: evidence.snapshot_ref().unwrap(),
        assembly,
        provider: EditorialProviderV1::Openai,
        model: "test-model".into(),
        max_output_tokens: 1000,
        max_cost_usd_micros: 10_000,
    };
    let tariff = OpenAiEditorialTariffV1 {
        model: "test-model".into(),
        max_context_tokens: 2000,
        input_usd_micros_per_million_tokens: 1_000_000,
        output_usd_micros_per_million_tokens: 2_000_000,
    };
    let source = serde_json::to_vec(&input).unwrap();
    let source_hash = operation_protocol::owner_content_hash(&source);
    let command_hash = operation_protocol::owner_content_hash(b"{}");
    let prepared = editorial_core::admission::prepare_editorial_admission(
        &source, b"{}", &run_scope, &context, &source_hash, &command_hash, &evidence, &tariff,
    ).unwrap();
    let prompt_hash = prepared.request.quote().prompt_hash.clone();
    let body = prepared.request.body();
    assert_eq!(prepared.request.maximum_cost(), 4000);
    let dispatch=operation_protocol::owner_content_hash(run.as_bytes());
    let op=serde_json::json!({"id":"editorial.draft.generate","revision":1});
    let parent=serde_json::to_vec(&serde_json::json!({
        "schema_revision":6,"plan":{"hash":plan,"scope":scope,
          "allowed_effects":["editorial.provider.generate"],
          "nodes":[{"instance":"one_step","operation":op,
            "inputs":{"input":{"source":"external","artifact":"source"}},
            "permitted_effects":["editorial.provider.generate"]}]},
        "admitted":{"source":{"schema":{"id":"editorial.generation_request","revision":1},
            "scope":scope,"payload":source}},
        "owner_commands":{"one_step":{"operation":op,"owner":"editorial_provider","command_bytes":[123,125]}}
    })).unwrap();
    let parent_sha:String=sqlx::query_scalar("SELECT encode(public.digest($1::bytea,'sha256'),'hex')")
        .bind(&parent).fetch_one(&pg.pool).await.unwrap();
    sqlx::query("INSERT INTO pipeline.operation_dag_business_runs_v1
        (run_id,tenant_id,context_key,plan_hash,parent_workflow_id,expires_at)
        VALUES ($1,$2,$3,$4,$5,clock_timestamp()+interval '10 minutes')")
        .bind(run).bind(&tenant).bind(&context).bind(&plan).bind(&parent_id)
        .execute(&business_pool).await.unwrap();
    let expected=serde_json::json!({"schema_revision":1,"plan_hash":plan,
        "command_hashes":{"one_step":command_hash},"source_payload_hashes":{"source":source_hash}});
    for (sql,pool) in [(grant_fields,&approver_pool),(grant_insert,&issuer_pool)] {
        sqlx::query(sql).bind(approval).bind(request).bind(run).bind(&tenant)
            .bind("authenticated-ci-principal").bind("ci-bounded-approval-v1").bind(&context)
            .bind("editorial.draft.generate").bind(1_i32).bind(&parent_id).bind(&plan)
            .bind(expected.to_string()).bind(paid_limits.to_string()).execute(pool).await.unwrap();
    }
    let intent="SELECT * FROM pipeline.read_editorial_generation_issuance_v1($1)";
    let sealed:(Uuid,String,String,String,String,String,String)=sqlx::query_as(intent)
        .bind(request).fetch_one(&evidence_pool).await.unwrap();
    assert_eq!(sealed,(run,tenant.clone(),context.clone(),"one_step".into(),"source".into(),source_hash.clone(),command_hash.clone()));
    assert!(sqlx::query(intent).bind(request).fetch_one(&foreign_pool).await.is_err());
    let issue_sql="SELECT pipeline.issue_editorial_generation_admission_v1(
        $1,$2,$3,$4,$5,$6,$7::jsonb,$8,$9,$10,$11,$12,$13)";
    let issue=|pool:&sqlx::PgPool,observation:&serde_json::Value,hash:&str| {
        let pool=pool.clone();
        let observation=observation.to_string();
        let source=source.clone();
        let hash=hash.to_owned();
        let command_hash=command_hash.clone();
        let prompt_hash=prompt_hash.clone();
        async move {
            sqlx::query_scalar::<_,Uuid>(issue_sql).bind(request).bind(source).bind(body)
                .bind(prompt_hash).bind(hash).bind(command_hash).bind(observation).bind("test-model")
                .bind(2000_i64).bind(1000_i32).bind(1000000_i64).bind(2000000_i64).bind(4000_i64)
                .fetch_one(&pool).await
        }
    };
    let mut fabricated=current.clone();
    fabricated["support"][0]["support"]["fragment_text"]="Consular fee is 99 EUR".into();
    assert!(issue(&evidence_pool,&fabricated,&source_hash).await.is_err());
    assert!(issue(&evidence_pool,&current,&"f".repeat(64)).await.is_err());
    assert!(issue(&foreign_pool,&current,&source_hash).await.is_err());
    // Run the independently compiled executable, not an in-process
    // imitation of its CLI or a direct SQL success substituted for it.
    // The test uses synthetic tariff values and never opens a provider connection.
    let binary = std::env::var_os("INTEGRATION_EDITORIAL_GENERATION_ISSUER_BIN")
        .expect("exact-source editorial issuer executable required");
    let binary = std::fs::canonicalize(binary).unwrap();
    assert!(binary.is_file());
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    struct PrivateFixture(std::path::PathBuf);
    impl Drop for PrivateFixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let home = std::fs::canonicalize(std::env::var_os("HOME").unwrap()).unwrap();
    let private = PrivateFixture(home.join(format!(".alegria-editorial-issuer-{nonce}")));
    std::fs::DirBuilder::new().mode(0o700).create(&private.0).unwrap();
    let write = |name: &str, bytes: &[u8]| {
        let path = private.0.join(name);
        let mut file = std::fs::OpenOptions::new()
            .write(true).create_new(true).mode(0o600).open(&path).unwrap();
        file.write_all(bytes).unwrap();
        path
    };
    let dsn_file = write("issuer.dsn", as_role(&evidence_reader).as_bytes());
    let foreign_dsn = write("foreign.dsn", as_role(&foreign).as_bytes());
    let tariff_file = write("tariff.json", &serde_json::to_vec(&tariff).unwrap());
    let source_file = write("request.json", &source);
    let mut changed_source = source.clone();
    changed_source.push(b' ');
    let changed_file = write("changed.json", &changed_source);
    let invoke = |enabled: &str, dsn: &std::path::Path, input: &std::path::Path| {
        std::process::Command::new(&binary)
            .env_clear()
            .env("ALEGRIA_ENABLE_EDITORIAL_GENERATION_ISSUER_V1", enabled)
            .env("EDITORIAL_GENERATION_ISSUER_DATABASE_URL_FILE", dsn)
            .env("EDITORIAL_GENERATION_ISSUER_TARIFF_FILE", &tariff_file)
            .arg("--issue-editorial-v1").arg(request.to_string()).arg(input)
            .output().expect("execute native editorial issuer")
    };
    assert!(!invoke("false", &dsn_file, &source_file).status.success());
    assert!(!invoke("true", &foreign_dsn, &source_file).status.success());
    assert!(!invoke("true", &dsn_file, &changed_file).status.success());
    let count_admissions = || sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM pipeline.editorial_generation_admissions_v1 WHERE grant_id=$1"
    ).bind(request).fetch_one(&pg.pool);
    assert_eq!(count_admissions().await.unwrap(), 0);
    let issued = invoke("true", &dsn_file, &source_file);
    assert!(issued.status.success(), "native issuer refused exact typed request: {}",
        String::from_utf8_lossy(&issued.stderr));
    assert_eq!(String::from_utf8(issued.stdout).unwrap().trim(),
        format!("EDITORIAL_GENERATION_ADMISSION_ISSUED_NOT_STARTED grant_id={request}"));
    assert_eq!(count_admissions().await.unwrap(), 1);
    let persisted: (Vec<u8>, Vec<u8>, String, serde_json::Value, i64) = sqlx::query_as(
        "SELECT source_bytes,request_body,prompt_hash,evidence_observation,max_cost
         FROM pipeline.editorial_generation_admissions_v1 WHERE grant_id=$1"
    ).bind(request).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(persisted, (source.clone(), body.to_vec(), prompt_hash.clone(), current.clone(), 4000));
    let state: String = sqlx::query_scalar(
        "SELECT state::text FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE request_id=$1"
    ).bind(request).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(state, "unclaimed", "issuer must not reserve or Start");
    assert!(!invoke("true", &dsn_file, &source_file).status.success());
    assert!(issue(&evidence_pool,&current,&source_hash).await.is_err(),"no duplicate admission");
    assert_eq!(count_admissions().await.unwrap(), 1);
    eprintln!("CI_PG_EDITORIAL_GENERATION_ISSUER_BINARY=PASS");
    let claim=Uuid::new_v4();
    assert!(sqlx::query_scalar::<_,bool>(reserve)
        .bind(request).bind(run).bind(&tenant).bind("authenticated-ci-principal")
        .bind("ci-bounded-approval-v1").bind(&context).bind(&plan).bind(claim)
        .fetch_one(&operator_pool).await.unwrap());
    assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.mark_operation_dag_one_step_start_unknown_v1($1,$2)")
        .bind(request).bind(claim).fetch_one(&operator_pool).await.unwrap());
    sqlx::query("INSERT INTO pipeline.operation_dag_run_governance_v2
        (canonical_run_id,tenant_id,context_key,parent_workflow_id,parent_workflow_run_id,
         parent_workflow_type,parent_task_queue,plan_hash,parent_start_sha256,expires_at)
        VALUES ($1,$2,$3,$4,$5,'AlegriaOperationDagV2Workflow','alegria-operation-dag-v2',
            $6,$7,clock_timestamp()+interval '2 minutes')")
        .bind(run).bind(&tenant).bind(&context).bind(&parent_id).bind(&parent_run)
        .bind(&plan).bind(&parent_sha).execute(&governance_pool).await.unwrap();
    assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.confirm_operation_dag_one_step_start_v1($1,$2,$3,$4)")
        .bind(request).bind(claim).bind(&parent_run).bind(&parent_sha)
        .fetch_one(&operator_pool).await.unwrap());
    let preclaim=||sqlx::query_as::<_,(String,Option<Uuid>,Option<Vec<u8>>,Option<String>)>(begin)
        .bind(request).bind(&parent_run).bind(&child_run).bind(&dispatch)
        .bind(&parent).bind(&source).bind(body).bind(&source_hash)
        .bind(&command_hash).bind(&prompt_hash).fetch_one(&gen_pool);
    sqlx::query("UPDATE verified.rule_instances SET evidence_quote='changed before send' WHERE rule_instance_id=$1")
        .bind(&rule).execute(&pg.pool).await.unwrap();
    assert!(preclaim().await.is_err(),"changed Truth cannot receive a first send permit");
    let attempts:i64=sqlx::query_scalar("SELECT count(*) FROM pipeline.editorial_generation_attempts_v1 WHERE grant_id=$1")
        .bind(request).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(attempts,0);
    sqlx::query("UPDATE verified.rule_instances SET evidence_quote=$2 WHERE rule_instance_id=$1")
        .bind(&rule).bind(quote).execute(&pg.pool).await.unwrap();
    assert_eq!(read().await.unwrap()["support"],current["support"]);
    let first=preclaim().await.unwrap();
    assert_eq!(first.0,"started");
    assert!(first.1.is_some());
    assert_eq!(preclaim().await.unwrap(),("uncertain".into(),None,None,None));
    eprintln!("CI_PG_EDITORIAL_GENERATION_EVIDENCE_FENCE=PASS");
    assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.revoke_truth_source_policy_v1($1,$2,$3)")
        .bind(&tenant).bind(&context).bind(confirmation).fetch_one(&curator_pool).await.unwrap());
    assert_eq!(read().await.unwrap()["support"],serde_json::json!([]));
    curator_pool.close().await;
    eprintln!("CI_PG_EDITORIAL_EVIDENCE_VERIFIED_QUOTE=PASS");
    for denied in [&foreign_pool,&gen_pool,&quote_pool] {
        assert!(sqlx::query_scalar::<_,serde_json::Value>(observe)
            .bind(&tenant).bind(&context).bind(&page).bind("Applicants")
            .fetch_one(denied).await.is_err());
    }
    assert!(sqlx::query_scalar::<_,serde_json::Value>(observe)
        .bind(&tenant).bind("wrong-context").bind(&page).bind("Applicants")
        .fetch_one(&evidence_pool).await.is_err());
    sqlx::query("UPDATE site.page_nodes SET lifecycle_state='blocked' WHERE page_node_key=$1")
        .bind(&target).execute(&pg.pool).await.unwrap();
    assert!(sqlx::query_scalar::<_,serde_json::Value>(observe)
        .bind(&tenant).bind(&context).bind(&page).bind("Applicants")
        .fetch_one(&evidence_pool).await.is_err(),"required blocked link must not disappear silently");
    assert!(sqlx::query("SELECT * FROM verified.rule_instances")
        .fetch_all(&evidence_pool).await.is_err(),"reader has no broad table SELECT");
    evidence_pool.close().await;
    eprintln!("CI_PG_EDITORIAL_EVIDENCE_LINK_SCOPE=PASS");
    quote_pool.close().await;
    gen_pool.close().await;
    eprintln!("CI_PG_EDITORIAL_GENERATION_ONE_SEND=PASS");

    restarted.close().await;
    task_pool.close().await;
    // Exercise the new native vector ledger against the same physical PG
    // roles. Synthetic parent bytes here test SQL only, not Temporal or Voyage.
    // Already installed above: exercise this ledger with the latest reservation function.
    let vector_issuer=format!("vector_issuer_{nonce}");
    let vector_worker=format!("vector_worker_{nonce}");
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE ROLE {vector_issuer} LOGIN NOINHERIT PASSWORD '{PASSWORD}';
         CREATE ROLE {vector_worker} LOGIN NOINHERIT PASSWORD '{PASSWORD}';
         GRANT USAGE ON SCHEMA pipeline TO {vector_issuer},{vector_worker};
         GRANT INSERT ON pipeline.knowledge_vector_admissions_v1 TO {vector_issuer};
         GRANT EXECUTE ON FUNCTION pipeline.begin_knowledge_vector_v1(uuid,text,text,text,bytea,bytea,text,text),
           pipeline.confirm_knowledge_vector_v1(uuid,uuid,text,bytea,bigint[],bigint[],bigint),
           pipeline.read_knowledge_vector_admission_v1(uuid,text,bytea,bytea),
           pipeline.read_knowledge_vector_receipt_v1(uuid,text,text,text)
           TO {vector_worker},{foreign};"
    ))).execute(&pg.pool).await.unwrap();
    for role in [&vector_issuer,&vector_worker] {
        sqlx::query("INSERT INTO pipeline.tenant_role_ownership(role_name,tenant_id) VALUES ($1::name,$2)")
            .bind(role).bind(&tenant).execute(&pg.pool).await.unwrap();
    }
    let vector_issuer_pool=sqlx::PgPool::connect(&as_role(&vector_issuer)).await.unwrap();
    let vector_worker_pool=sqlx::PgPool::connect(&as_role(&vector_worker)).await.unwrap();
    let vector_limits=serde_json::json!({
        "max_admitted_source_bytes":65536,"max_effect_dispatches":1,
        "max_provider_requests":4,"currency_code":"USD","max_charge_minor_units":1
    });
    let vector_begin="SELECT * FROM pipeline.begin_knowledge_vector_v1($1,$2,$3,$4,$5,$6,$7,$8)";
    let vector_confirm="SELECT pipeline.confirm_knowledge_vector_v1($1,$2,$3,$4,$5,$6,$7)";
    let vector_read="SELECT * FROM pipeline.read_knowledge_vector_admission_v1($1,$2,$3,$4)";
    let vector_receipt="SELECT * FROM pipeline.read_knowledge_vector_receipt_v1($1,$2,$3,$4)";
    for complete_result in [false,true] {
        let run=Uuid::new_v4();
        let request=Uuid::new_v4();
        let approval=Uuid::new_v4();
        let parent_id=format!("alegria-operation-dag-v2-{run}");
        let parent_run=Uuid::new_v4().to_string();
        let child_run=Uuid::new_v4().to_string();
        let plan="a".repeat(64);
        let scope=serde_json::json!({"tenant_id":tenant,"run_id":run.to_string()});
        let source=serde_json::to_vec(&serde_json::json!({"texts":["passport","fee"]})).unwrap();
        let source_hash=operation_protocol::owner_content_hash(&source);
        let command_hash=operation_protocol::owner_content_hash(b"{}");
        let dispatch=operation_protocol::owner_content_hash(run.as_bytes());
        let op=serde_json::json!({"id":"knowledge.vector_candidates.search","revision":1});
        let parent=serde_json::to_vec(&serde_json::json!({
            "schema_revision":6,"plan":{"hash":plan,"scope":scope,
              "allowed_effects":["knowledge.vector_candidates.search"],
              "nodes":[{"instance":"one_step","operation":op,
                "inputs":{"query":{"source":"external","artifact":"source"}},
                "permitted_effects":["knowledge.vector_candidates.search"]}]},
            "admitted":{"source":{"schema":{"id":"knowledge.candidate_query","revision":1},
                "scope":scope,"payload":source}},
            "owner_commands":{"one_step":{"operation":op,"owner":"knowledge_vector","command_bytes":[123,125]}}
        })).unwrap();
        let parent_sha:String=sqlx::query_scalar("SELECT encode(public.digest($1::bytea,'sha256'),'hex')")
            .bind(&parent).fetch_one(&pg.pool).await.unwrap();
        sqlx::query("INSERT INTO pipeline.operation_dag_business_runs_v1
            (run_id,tenant_id,context_key,plan_hash,parent_workflow_id,expires_at)
            VALUES ($1,$2,$3,$4,$5,clock_timestamp()+interval '10 minutes')")
            .bind(run).bind(&tenant).bind(&context).bind(&plan).bind(&parent_id)
            .execute(&business_pool).await.unwrap();
        let expected=serde_json::json!({"schema_revision":1,"plan_hash":plan,
            "command_hashes":{"one_step":command_hash},"source_payload_hashes":{"source":source_hash}});
        for (sql,pool) in [(grant_fields,&approver_pool),(grant_insert,&issuer_pool)] {
            sqlx::query(sql).bind(approval).bind(request).bind(run).bind(&tenant)
                .bind("authenticated-ci-principal").bind("ci-bounded-approval-v1").bind(&context)
                .bind("knowledge.vector_candidates.search").bind(1_i32).bind(&parent_id).bind(&plan)
                .bind(expected.to_string()).bind(vector_limits.to_string()).execute(pool).await.unwrap();
        }
        let claim=Uuid::new_v4();
        let reserve_vector=|| sqlx::query_scalar::<_,bool>(reserve)
            .bind(request).bind(run).bind(&tenant).bind("authenticated-ci-principal")
            .bind("ci-bounded-approval-v1").bind(&context).bind(&plan).bind(claim)
            .fetch_one(&operator_pool);
        assert!(!reserve_vector().await.unwrap(),"vector cannot Start without tariff admission");
        let issue_vector=|pool: &sqlx::PgPool,cost:i64| {
            let pool=pool.clone();
            let source=source.clone();
            let source_hash=source_hash.clone();
            let command_hash=command_hash.clone();
            let tenant=tenant.clone();
            async move {
                sqlx::query("INSERT INTO pipeline.knowledge_vector_admissions_v1
                    (grant_id,run_id,tenant_id,instance_id,artifact_id,source_hash,command_hash,source_bytes,
                    collection,embedding_model,rerank_model,text_count,embedding_token_limit,
                    rerank_token_limit,embedding_rate,rerank_rate,max_cost,expires_at)
                    VALUES ($1,$2,$3,'one_step','source',$4,$5,$6,'fixture-collection',
                    'fixture-embedding','fixture-rerank',2,100,200,100000,200000,$7,
                    clock_timestamp()+interval '3 minutes')")
                    .bind(request).bind(run).bind(tenant).bind(source_hash).bind(command_hash)
                    .bind(source).bind(cost).execute(&pool).await
            }
        };
        assert!(issue_vector(&vector_worker_pool,100).await.is_err());
        assert!(issue_vector(&vector_issuer_pool,99).await.is_err());
        issue_vector(&vector_issuer_pool,100).await.unwrap();
        assert!(issue_vector(&vector_issuer_pool,100).await.is_err());
        assert!(reserve_vector().await.unwrap());
        assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.mark_operation_dag_one_step_start_unknown_v1($1,$2)")
            .bind(request).bind(claim).fetch_one(&operator_pool).await.unwrap());
        sqlx::query("INSERT INTO pipeline.operation_dag_run_governance_v2
            (canonical_run_id,tenant_id,context_key,parent_workflow_id,parent_workflow_run_id,
            parent_workflow_type,parent_task_queue,plan_hash,parent_start_sha256,expires_at)
            VALUES ($1,$2,$3,$4,$5,'AlegriaOperationDagV2Workflow','alegria-operation-dag-v2',
                $6,$7,clock_timestamp()+interval '2 minutes')")
            .bind(run).bind(&tenant).bind(&context).bind(&parent_id).bind(&parent_run)
            .bind(&plan).bind(&parent_sha).execute(&governance_pool).await.unwrap();
        assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.confirm_operation_dag_one_step_start_v1($1,$2,$3,$4)")
            .bind(request).bind(claim).bind(&parent_run).bind(&parent_sha)
            .fetch_one(&operator_pool).await.unwrap());
        let loaded: (Uuid,String,String,String,String,String,i32,i64,i64,i64,i64,i64) =
            sqlx::query_as(vector_read).bind(run).bind(&parent_run)
            .bind(&parent).bind(&source).fetch_one(&vector_worker_pool).await.unwrap();
        assert_eq!(loaded.0,request);
        assert_eq!(loaded.1,source_hash);
        assert_eq!(loaded.2,command_hash);
        assert_eq!((loaded.3.as_str(),loaded.4.as_str(),loaded.5.as_str()),
            ("fixture-collection","fixture-embedding","fixture-rerank"));
        assert_eq!((loaded.6,loaded.7,loaded.8,loaded.9,loaded.10,loaded.11),
            (2,100,200,100000,200000,100));
        assert!(sqlx::query(vector_read).bind(run).bind(&parent_run)
            .bind(&parent).bind(&source).fetch_one(&foreign_pool).await.is_err());
        let acquire=|pool: &sqlx::PgPool,query: &[u8]| {
            let pool=pool.clone();
            let query=query.to_vec();
            let parent_run=parent_run.clone();
            let child_run=child_run.clone();
            let dispatch=dispatch.clone();
            let parent=parent.clone();
            let source_hash=source_hash.clone();
            let command_hash=command_hash.clone();
            async move {
                sqlx::query_as::<_,(String,Option<Uuid>,Option<Vec<u8>>,Option<String>)>(vector_begin)
                    .bind(request).bind(parent_run).bind(child_run).bind(dispatch)
                    .bind(parent).bind(query).bind(source_hash)
                    .bind(command_hash).fetch_one(&pool).await
            }
        };
        assert!(acquire(&foreign_pool,&source).await.is_err());
        assert!(acquire(&vector_worker_pool,b"changed").await.is_err());
        let (left,right)=tokio::join!(acquire(&vector_worker_pool,&source),acquire(&vector_worker_pool,&source));
        let (left,right)=(left.unwrap(),right.unwrap());
        let (started,unknown)=if left.0=="started" {(left,right)} else {(right,left)};
        assert_eq!(started.0,"started");
        assert_eq!(unknown,("uncertain".into(),None,None,None));
        let permit=started.1.unwrap();
        assert!(sqlx::query("SELECT send_nonce FROM pipeline.knowledge_vector_attempts_v1")
            .fetch_one(&vector_worker_pool).await.is_err());
        if complete_result {
            let output=serde_json::to_vec(&serde_json::json!({
                "collection":"fixture-collection","embedding_model":"fixture-embedding",
                "groups":[
                    {"text":"passport","ranking":"reranked","candidates":[{"canonical_key":"passport","score":0.9}]},
                    {"text":"fee","ranking":"dense","candidates":[]}
                ]
            })).unwrap();
            let commit=|permit:Uuid,cost:i64,result:&[u8],tokens:Vec<i64>| {
                let pool=vector_worker_pool.clone();
                let result=result.to_vec();
                let dispatch=dispatch.clone();
                async move {
                    sqlx::query_scalar::<_,String>(vector_confirm).bind(request).bind(permit).bind(dispatch)
                        .bind(result).bind(tokens).bind(vec![12_i64])
                        .bind(cost).fetch_one(&pool).await
                }
            };
            // Per-call rounding: ceil(7/10)+ceil(11/10)+ceil(12/5)=6 micros.
            assert!(commit(Uuid::new_v4(),6,&output,vec![7,11]).await.is_err());
            assert!(commit(permit,5,&output,vec![7,11]).await.is_err());
            assert!(commit(permit,6,&output,vec![7,101]).await.is_err());
            let sha=commit(permit,6,&output,vec![7,11]).await.unwrap();
            assert_eq!(commit(permit,6,&output,vec![7,11]).await.unwrap(),sha);
            let mut altered:serde_json::Value=serde_json::from_slice(&output).unwrap();
            altered["groups"][1]["text"]=serde_json::json!("unrelated");
            assert!(commit(permit,6,&serde_json::to_vec(&altered).unwrap(),vec![7,11]).await.is_err());
            let stored: (Vec<u8>,String,Vec<i64>,Vec<i64>,i64)=sqlx::query_as(vector_receipt)
                .bind(request).bind(&parent_run).bind(&child_run).bind(&dispatch)
                .fetch_one(&vector_worker_pool).await.unwrap();
            assert_eq!(stored,(output.clone(),sha.clone(),vec![7,11],vec![12],6));
            let restarted=sqlx::PgPool::connect(&as_role(&vector_worker)).await.unwrap();
            assert_eq!(acquire(&restarted,&source).await.unwrap(),
                ("confirmed".into(),None,Some(output),Some(sha)));
            assert!(sqlx::query(vector_receipt).bind(request).bind(&parent_run)
                .bind("wrong-child").bind(&dispatch).fetch_one(&restarted).await.is_err());
            restarted.close().await;
        } else {
            let restarted=sqlx::PgPool::connect(&as_role(&vector_worker)).await.unwrap();
            assert_eq!(acquire(&restarted,&source).await.unwrap(),("uncertain".into(),None,None,None));
            assert!(sqlx::query(vector_receipt).bind(request).bind(&parent_run)
                .bind(&child_run).bind(&dispatch).fetch_optional(&restarted).await.unwrap().is_none());
            restarted.close().await;
        }
    }
    vector_issuer_pool.close().await;
    vector_worker_pool.close().await;
    eprintln!("CI_PG_KNOWLEDGE_VECTOR_ADMISSION_ONE_SEND_RECEIPT=PASS");


    // Exercise every Google operation against the actual immutable SQL send
    // fence. Synthetic parent bytes test SQL only; no provider request or
    // genuine Temporal History is claimed by this fixture.
    sqlx::raw_sql(include_str!("../../../../../db/migrations/20261207_0001_google_owner_admission.sql"))
        .execute(&pg.pool).await.expect("Google exact admission migration");
    let google_worker=format!("google_worker_{nonce}");
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE ROLE {google_worker} LOGIN NOINHERIT PASSWORD '{PASSWORD}';
         GRANT USAGE ON SCHEMA pipeline TO {google_worker};
         GRANT EXECUTE ON FUNCTION pipeline.read_google_owner_authority_v1(uuid,text,bytea,text,bytea),
             pipeline.begin_google_owner_v1(uuid,text,text,text,bytea,text,bytea,jsonb),
             pipeline.confirm_google_owner_v1(uuid,text,uuid,bytea)
             TO {google_worker},{foreign};"
    ))).execute(&pg.pool).await.unwrap();
    sqlx::query("INSERT INTO pipeline.tenant_role_ownership(role_name,tenant_id) VALUES ($1::name,$2)")
        .bind(&google_worker).bind(&tenant).execute(&pg.pool).await.unwrap();
    let google_pool=sqlx::PgPool::connect(&as_role(&google_worker)).await.unwrap();
    let google_limits=serde_json::json!({
        "max_admitted_source_bytes":65536,"max_effect_dispatches":1,
        "max_provider_requests":1,"currency_code":"USD","max_charge_minor_units":0
    });
    let property=serde_json::json!({"kind":"domain","domain":"example.org"});
    let dates=serde_json::json!({"start_date":"2026-10-01","end_date":"2026-10-28"});
    let target=serde_json::json!({"kind":"origin","origin":"https://example.org"});
    let cases=[
        ("google.search_console.performance.query","google.search_console.performance.request",
         "google.search_console.performance.read",property.clone(),serde_json::json!({
             "property":property,"dates":dates,"search_type":"web","dimensions":["query"],
             "filters":[],"aggregation":"auto","data_state":"final","start_row":0,"row_limit":10
         })),
        ("google.search_console.url_inspection.inspect","google.search_console.url_inspection.request",
         "google.search_console.url_inspection.read",property.clone(),serde_json::json!({
             "property":property,"inspection_url":"https://example.org/page","language_code":null
         })),
        ("google.search_console.sitemaps.list","google.search_console.sitemaps.request",
         "google.search_console.sitemaps.read",property.clone(),serde_json::json!({
             "property":property,"sitemap_index":null
         })),
        ("google.search_console.sitemap.submit","google.search_console.sitemap.submit_request",
         "google.search_console.sitemap.submit",property.clone(),serde_json::json!({
             "property":property,"sitemap_url":"https://example.org/sitemap.xml"
         })),
        ("google.analytics_data.report.query","google.analytics_data.report.request",
         "google.analytics_data.report.read",serde_json::json!("123"),serde_json::json!({
             "property_id":"123","dates":dates,"dimensions":["date"],"metrics":["sessions"],
             "offset":0,"limit":10
         })),
        ("google.pagespeed.audit","google.pagespeed.request","google.pagespeed.audit",
         serde_json::json!("https://example.org/"),serde_json::json!({
             "url":"https://example.org/","strategy":"mobile","categories":["performance"],"locale":null
         })),
        ("google.crux.metrics.query","google.crux.metrics.request","google.crux.metrics.read",
         target.clone(),serde_json::json!({
             "target":target,"form_factor":null,"metrics":["largest_contentful_paint"]
         })),
    ];
    let google_read="SELECT pipeline.read_google_owner_authority_v1($1,$2,$3,$4,$5)";
    let google_begin="SELECT * FROM pipeline.begin_google_owner_v1($1,$2,$3,$4,$5,$6,$7,$8)";
    let google_confirm="SELECT pipeline.confirm_google_owner_v1($1,$2,$3,$4)";
    for (operation,schema,effect,resource,input) in cases {
        let run=Uuid::new_v4();
        let request=Uuid::new_v4();
        let approval=Uuid::new_v4();
        let claim=Uuid::new_v4();
        let parent_id=format!("alegria-operation-dag-v2-{run}");
        let parent_run=Uuid::new_v4().to_string();
        let child_run=Uuid::new_v4().to_string();
        let plan="a".repeat(64);
        let scope=serde_json::json!({"tenant_id":tenant,"run_id":run.to_string()});
        let source=serde_json::to_vec(&input).unwrap();
        let source_hash=operation_protocol::owner_content_hash(&source);
        let command_hash=operation_protocol::owner_content_hash(b"{}");
        let dispatch=operation_protocol::owner_content_hash(run.as_bytes());
        let op=serde_json::json!({"id":operation,"revision":1});
        let parent=serde_json::to_vec(&serde_json::json!({
            "schema_revision":6,"plan":{"hash":plan,"scope":scope,
              "allowed_effects":[effect],"nodes":[{"instance":"one_step","operation":op,
                "inputs":{"input":{"source":"external","artifact":"source"}},
                "permitted_effects":[effect]}]},
            "admitted":{"source":{"schema":{"id":schema,"revision":1},"scope":scope,"payload":source}},
            "owner_commands":{"one_step":{"operation":op,"owner":"google","command_bytes":[123,125]}}
        })).unwrap();
        let parent_sha:String=sqlx::query_scalar("SELECT encode(public.digest($1::bytea,'sha256'),'hex')")
            .bind(&parent).fetch_one(&pg.pool).await.unwrap();
        sqlx::query("INSERT INTO pipeline.operation_dag_business_runs_v1
            (run_id,tenant_id,context_key,plan_hash,parent_workflow_id,expires_at)
            VALUES ($1,$2,$3,$4,$5,clock_timestamp()+interval '10 minutes')")
            .bind(run).bind(&tenant).bind(&context).bind(&plan).bind(&parent_id)
            .execute(&business_pool).await.unwrap();
        let expected=serde_json::json!({"schema_revision":1,"plan_hash":plan,
            "command_hashes":{"one_step":command_hash},"source_payload_hashes":{"source":source_hash}});
        for (sql,pool) in [(grant_fields,&approver_pool),(grant_insert,&issuer_pool)] {
            sqlx::query(sql).bind(approval).bind(request).bind(run).bind(&tenant)
                .bind("authenticated-ci-principal").bind("ci-bounded-approval-v1").bind(&context)
                .bind(operation).bind(1_i32).bind(&parent_id).bind(&plan)
                .bind(expected.to_string()).bind(google_limits.to_string()).execute(pool).await.unwrap();
        }
        let read=|pool: &sqlx::PgPool,query: &[u8]| {
            let pool=pool.clone();
            let query=query.to_vec();
            let parent_run=parent_run.clone();
            let parent=parent.clone();
            async move {
                sqlx::query_scalar::<_,serde_json::Value>(google_read)
                    .bind(run).bind(parent_run).bind(parent).bind(operation).bind(query)
                    .fetch_one(&pool).await
            }
        };
        assert!(read(&google_pool,&source).await.is_err(),"unconfirmed Start");
        assert!(sqlx::query_scalar::<_,bool>(reserve)
            .bind(request).bind(run).bind(&tenant).bind("authenticated-ci-principal")
            .bind("ci-bounded-approval-v1").bind(&context).bind(&plan).bind(claim)
            .fetch_one(&operator_pool).await.unwrap(),"Google exact quota admission {operation}");
        assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.mark_operation_dag_one_step_start_unknown_v1($1,$2)")
            .bind(request).bind(claim).fetch_one(&operator_pool).await.unwrap());
        sqlx::query("INSERT INTO pipeline.operation_dag_run_governance_v2
            (canonical_run_id,tenant_id,context_key,parent_workflow_id,parent_workflow_run_id,
            parent_workflow_type,parent_task_queue,plan_hash,parent_start_sha256,expires_at)
            VALUES ($1,$2,$3,$4,$5,'AlegriaOperationDagV2Workflow','alegria-operation-dag-v2',
                $6,$7,clock_timestamp()+interval '2 minutes')")
            .bind(run).bind(&tenant).bind(&context).bind(&parent_id).bind(&parent_run)
            .bind(&plan).bind(&parent_sha).execute(&governance_pool).await.unwrap();
        assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.confirm_operation_dag_one_step_start_v1($1,$2,$3,$4)")
            .bind(request).bind(claim).bind(&parent_run).bind(&parent_sha)
            .fetch_one(&operator_pool).await.unwrap());
        assert!(read(&google_pool,&source).await.is_err(),"no resource policy");
        let policy:Uuid=sqlx::query_scalar("INSERT INTO pipeline.google_owner_policies_v1
            (role_name,tenant_id,operation_id,resource,max_response_bytes,timeout_seconds,expires_at)
            VALUES ($1::name,$2,$3,$4,65536,5,clock_timestamp()+interval '5 minutes') RETURNING policy_id")
            .bind(&google_worker).bind(&tenant).bind(operation).bind(&resource)
            .fetch_one(&pg.pool).await.unwrap();
        let authority=read(&google_pool,&source).await.unwrap();
        assert_eq!(authority["policy_id"],serde_json::json!(policy));
        assert_eq!(authority["resource"],resource);
        assert!(read(&foreign_pool,&source).await.is_err());
        assert!(read(&google_pool,b"{}").await.is_err());
        let acquire=|pool: &sqlx::PgPool,child: &str,proof: &serde_json::Value| {
            let pool=pool.clone();
            let child=child.to_owned();
            let proof=proof.clone();
            let parent_run=parent_run.clone();
            let dispatch=dispatch.clone();
            let parent=parent.clone();
            let source=source.clone();
            async move {
                sqlx::query_as::<_,(Option<Uuid>,Option<Vec<u8>>,Option<String>)>(google_begin)
                    .bind(run).bind(parent_run).bind(child).bind(dispatch).bind(parent)
                    .bind(operation).bind(source).bind(proof).fetch_one(&pool).await
            }
        };
        let mut altered=authority.clone();
        altered["timeout_seconds"]=serde_json::json!(6);
        assert!(acquire(&google_pool,&child_run,&altered).await.is_err());
        assert!(acquire(&foreign_pool,&child_run,&authority).await.is_err());
        let (left,right)=tokio::join!(
            acquire(&google_pool,&child_run,&authority),acquire(&google_pool,&child_run,&authority)
        );
        let (left,right)=(left.unwrap(),right.unwrap());
        let (first,second)=if left.0.is_some() {(left,right)} else {(right,left)};
        let permit=first.0.expect("exactly one committed send permit");
        assert_eq!(second,(None,None,None),"no second send after ambiguous outcome");
        assert!(acquire(&google_pool,"wrong-child",&authority).await.is_err());
        assert!(sqlx::query("SELECT * FROM pipeline.google_owner_attempts_v1")
            .fetch_all(&google_pool).await.is_err());
        let restarted=sqlx::PgPool::connect(&as_role(&google_worker)).await.unwrap();
        assert_eq!(acquire(&restarted,&child_run,&authority).await.unwrap(),(None,None,None));
        // Synthetic SQL envelope only. Do not label it as a provider result.
        let result=serde_json::to_vec(&serde_json::json!({
            "dispatch_execution_key":dispatch,"outputs":{"output":{"fixture":true}},
            "receipt_bytes":[1]
        })).unwrap();
        let confirm=|pool: &sqlx::PgPool,nonce:Uuid,bytes:&[u8]| {
            let pool=pool.clone();
            let dispatch=dispatch.clone();
            let bytes=bytes.to_vec();
            async move {
                sqlx::query_scalar::<_,String>(google_confirm).bind(run).bind(dispatch)
                    .bind(nonce).bind(bytes).fetch_one(&pool).await
            }
        };
        assert!(confirm(&google_pool,Uuid::new_v4(),&result).await.is_err());
        assert!(confirm(&foreign_pool,permit,&result).await.is_err());
        assert!(confirm(&google_pool,permit,b"{}").await.is_err());
        let sha=confirm(&google_pool,permit,&result).await.unwrap();
        assert_eq!(confirm(&restarted,permit,&result).await.unwrap(),sha);
        let mut different=result.clone();
        different.push(b' ');
        assert!(confirm(&google_pool,permit,&different).await.is_err());
        assert_eq!(acquire(&restarted,&child_run,&authority).await.unwrap(),
            (None,Some(result),Some(sha)));
        let count:(i64,i64)=sqlx::query_as("SELECT
            (SELECT count(*) FROM pipeline.google_owner_attempts_v1 WHERE run_id=$1),
            (SELECT count(*) FROM pipeline.google_owner_results_v1 WHERE run_id=$1)")
            .bind(run).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(count,(1,1));
        assert!(sqlx::query("DELETE FROM pipeline.google_owner_attempts_v1 WHERE run_id=$1")
            .bind(run).execute(&pg.pool).await.is_err());
        assert!(sqlx::query("DELETE FROM pipeline.google_owner_results_v1 WHERE run_id=$1")
            .bind(run).execute(&pg.pool).await.is_err());
        restarted.close().await;
        eprintln!("CI_PG_GOOGLE_SQL_FENCE=PASS operation={operation}");
    }
    google_pool.close().await;

    governance_pool.close().await;

    issuer_pool.close().await;
    approver_pool.close().await;
    operator_pool.close().await;
    business_pool.close().await;
    foreign_pool.close().await;
}
