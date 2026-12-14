// A focused real-PostgreSQL acceptance test for the independent, admitted V3
// Truth-review effect owner. There is no Temporal server, Graph, Vector index,
// LLM or legacy application Worker here. Admission belongs to a privileged
// operator; the Activity uses a DISTINCT role that cannot issue authority.

#[cfg(feature = "e2e")]
struct PgV3ReviewFixture {
    command: postgres_store::truth_review_effect_v3::ReconcileTruthReviewsInput,
    workflow_id: String,
    workflow_run_id: String,
    candidate_id: String,
}

#[cfg(feature = "e2e")]
async fn pg_v3_seed_review_fixture(pool: &sqlx::PgPool) -> PgV3ReviewFixture {
    use operation_protocol::RunScope;
    use postgres_store::truth_review_effect_v3::ReconcileTruthReviewsInput;

    let marker = Uuid::new_v4().simple().to_string();
    let context_key = format!("pg-v3:truth-review:{marker}");
    let source_key = format!("https://ci-{marker}.example.gov/fees");
    let candidate_id = format!("pg_v3_candidate_{marker}");
    let run_id = Uuid::new_v4();
    let workflow_id = format!("pg-v3-truth-review-{marker}");
    // This is a distinct server-issued Temporal Workflow Run ID, not the
    // application `pipeline.execution_runs.run_id` or Workflow ID.
    let workflow_run_id = Uuid::new_v4().to_string();
    let raw_text = "Consular fee is 35 EUR";

    sqlx::query(
        "INSERT INTO kb.visa_contexts
         (context_key, country_code, visa_family, citizenship_code)
         VALUES ($1, $2, 'tourist', 'BY')",
    )
    .bind(&context_key)
    .bind(format!("X{}", &marker[..8]))
    .execute(pool)
    .await
    .expect("seed exact scoped Truth context");
    // Explicit disposable DBA provisioning: no tenant is inferred from a
    // caller-supplied Temporal scope or from legacy NULL source rows.
    sqlx::query(
        "INSERT INTO pipeline.tenant_context_ownership(context_key,tenant_id)
         VALUES ($1,'ci-pg-v3-tenant')",
    )
    .bind(&context_key)
    .execute(pool)
    .await
    .expect("provision authoritative fixture tenant context");
    sqlx::query(
        "INSERT INTO kb.sources
         (source_key, source_type, source_label, trust_level)
         VALUES ($1, 'government', 'CI government source', 5)",
    )
    .bind(&source_key)
    .execute(pool)
    .await
    .expect("seed Truth evidence source");
    let page_id: i64 = sqlx::query_scalar(
        "INSERT INTO raw.pages (url, domain, dtype, tenant_id)
         VALUES ($1, $2, 'government', 'ci-pg-v3-tenant') RETURNING id",
    )
    .bind(&source_key)
    .bind(format!("ci-{marker}.example.gov"))
    .fetch_one(pool)
    .await
    .expect("seed immutable source page");
    let section_id: i64 = sqlx::query_scalar(
        "INSERT INTO raw.sections (page_id, content_md, content_hash, tenant_id)
         VALUES ($1, $2, 'pg-v3-immutable-source', 'ci-pg-v3-tenant') RETURNING id",
    )
    .bind(page_id)
    .bind(raw_text)
    .fetch_one(pool)
    .await
    .expect("seed evidence section");
    sqlx::query(
        "INSERT INTO extracted.rule_candidates
         (rule_candidate_id, context_key, raw_section_id, role, concept_canonical_key,
          raw_mention, confidence, evidence_section_id, evidence_quote,
          span_start, span_end, source_key, source_snapshot_hash,
          llm_provider, llm_model, prompt_version, epistemic_status, tenant_id)
         VALUES ($1, $2, $3, 'FEE_ITEM', 'consular_fee', '35 EUR', 0.98,
                 $3, $4, 0, $5, $6, 'pg-v3-immutable-source',
                 'chat_manual', 'gpt-6', 'ci_truth@1', 'needs_hitl', 'ci-pg-v3-tenant')",
    )
    .bind(&candidate_id)
    .bind(&context_key)
    .bind(section_id)
    .bind(raw_text)
    .bind(raw_text.len() as i32)
    .bind(&source_key)
    .execute(pool)
    .await
    .expect("seed actual unresolved Truth candidate");
    sqlx::query(
        "INSERT INTO pipeline.execution_runs
         (run_id, workflow_run_id, workflow_type, context_key, status, tenant_id)
         VALUES ($1, $2, 'seo_site_build', $3, 'verifying', 'ci-pg-v3-tenant')",
    )
    .bind(run_id)
    .bind(&workflow_run_id)
    .bind(&context_key)
    .execute(pool)
    .await
    .expect("seed canonical verifying Truth run");
    PgV3ReviewFixture {
        command: ReconcileTruthReviewsInput {
            admission_id: Uuid::new_v4(),
            run_id,
            scope: RunScope {
                tenant_id: "ci-pg-v3-tenant".into(),
                run_id: run_id.to_string(),
            },
            context_key,
            operation_instance: "review-reconcile".into(),
            plan_hash: "a".repeat(64),
        },
        workflow_id,
        workflow_run_id,
        candidate_id,
    }
}

#[cfg(feature = "e2e")]
async fn pg_v3_issue_operator_admission(pool: &sqlx::PgPool, fixture: &PgV3ReviewFixture) {
    use postgres_store::truth_review_effect_v3::{
        contract_fingerprint, execution_key, CANDIDATE_SET_HASH_SQL,
    };

    // Only the privileged operator connection sees this INSERT. The hash is
    // recomputed from live PostgreSQL candidate rows, never accepted from a
    // forged `ExecutionPlan` or the Activity command.
    let observed_hash: String = sqlx::query_scalar(CANDIDATE_SET_HASH_SQL)
        .bind(&fixture.command.context_key)
        .fetch_one(pool)
        .await
        .expect("hash canonical candidate snapshot in PostgreSQL");
    sqlx::query(
        "INSERT INTO pipeline.pg_effect_v3_admissions
         (admission_id, run_id, tenant_id, context_key, workflow_id,
          workflow_execution_run_id, operation_instance, plan_hash,
          contract_fingerprint, candidate_set_hash, v3_expected_execution_key,
          issued_by, expires_at)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,
                 'ci_authorized_operator',now() + interval '1 hour')",
    )
    .bind(fixture.command.admission_id)
    .bind(fixture.command.run_id)
    .bind(&fixture.command.scope.tenant_id)
    .bind(&fixture.command.context_key)
    .bind(&fixture.workflow_id)
    .bind(&fixture.workflow_run_id)
    .bind(&fixture.command.operation_instance)
    .bind(&fixture.command.plan_hash)
    .bind(contract_fingerprint().expect("pin typed owner contract"))
    .bind(observed_hash)
    .bind(execution_key(&fixture.workflow_id, &fixture.workflow_run_id, &fixture.command)
        .expect("pin canonical admitted V3 receipt key"))
    .execute(pool)
    .await
    .expect("operator issues independently authorized PG effect admission");
}

#[cfg(feature = "e2e")]
async fn pg_v3_issue_historical_unpinned_admission(
    pool: &sqlx::PgPool,
    fixture: &PgV3ReviewFixture,
) {
    use postgres_store::truth_review_effect_v3::contract_fingerprint;
    sqlx::query(
        "INSERT INTO pipeline.pg_effect_v3_admissions
         (admission_id, run_id, tenant_id, context_key, workflow_id,
          workflow_execution_run_id, operation_instance, plan_hash,
          contract_fingerprint, candidate_set_hash, issued_by, expires_at)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,
                 pipeline.pg_truth_candidate_set_hash_v1($4),
                 'historical_v3_operator',now() + interval '1 hour')",
    )
    .bind(fixture.command.admission_id)
    .bind(fixture.command.run_id)
    .bind(&fixture.command.scope.tenant_id)
    .bind(&fixture.command.context_key)
    .bind(&fixture.workflow_id)
    .bind(&fixture.workflow_run_id)
    .bind(&fixture.command.operation_instance)
    .bind(&fixture.command.plan_hash)
    .bind(contract_fingerprint().expect("original V3 contract hash"))
    .execute(pool)
    .await
    .expect("seed historical V3 admission with NULL key before upgrade");
}

#[cfg(feature = "e2e")]
async fn pg_v3_unprivileged_effect_identity(postgres: &PostgresHarness) -> (sqlx::PgPool, String) {
    pg_v3_unprivileged_effect_identity_for_tenant(postgres, "ci-pg-v3-tenant").await
}

#[cfg(feature = "e2e")]
async fn pg_v3_unprivileged_effect_identity_for_tenant(
    postgres: &PostgresHarness,
    tenant: &str,
) -> (sqlx::PgPool, String) {
    use postgres_store::truth_review_effect_v3::assert_unprivileged_pg_effect_role;

    // Never use the admin/owner connection to execute an Activity: doing so
    // would accidentally let the Activity forge or revoke its own admission.
    assert!(
        assert_unprivileged_pg_effect_role(&postgres.pool).await.is_err(),
        "admin/table-owner role must be rejected at V3 Activity startup"
    );
    let role = format!("ci_pg_v3_worker_{}", Uuid::new_v4().simple());
    const PASSWORD: &str = "pg_v3_disposable_role_password";
    let grant_sql = format!(
        "CREATE ROLE {role} LOGIN NOINHERIT PASSWORD '{PASSWORD}';
         GRANT CONNECT ON DATABASE alegria TO {role};
         GRANT USAGE ON SCHEMA pipeline, site, extracted, raw, verified, system TO {role};
         GRANT SELECT ON pipeline.execution_runs, pipeline.step_executions,
                         pipeline.pg_effect_v3_admissions TO {role};
         GRANT SELECT ON pipeline.pg_effect_v3_receipts TO {role};
         GRANT SELECT ON extracted.rule_candidates, raw.sections, raw.pages TO {role};
         GRANT SELECT ON site.seo_hitl_tasks TO {role};
         GRANT EXECUTE ON FUNCTION pipeline.consume_pg_truth_review_v1(
             UUID,UUID,TEXT,TEXT,TEXT,TEXT,TEXT,TEXT,TEXT,TEXT,SMALLINT,
             TEXT,TEXT,TEXT,BYTEA,BYTEA,BYTEA
         ) TO {role};"
    );
    // Identifiers are composed solely of a fixed prefix and generated UUID
    // hex, and this PostgreSQL lives inside this test's disposable container.
    // `CREATE ROLE` identifiers cannot be bind parameters. The only dynamic
    // identifier is a fixed prefix plus server-generated UUID hex; the
    // password is a local constant and the database is disposable. The SQLx
    // 0.9 safety assertion is intentionally confined to this test fixture.
    sqlx::raw_sql(sqlx::AssertSqlSafe(grant_sql))
        .execute(&postgres.pool)
        .await
        .expect("provision least-privilege disposable PG Activity role");
    sqlx::query(
        "INSERT INTO pipeline.tenant_role_ownership(role_name,tenant_id) VALUES($1::name,$2)",
    )
    .bind(&role)
    .bind(tenant)
    .execute(&postgres.pool)
    .await
    .expect("bind disposable worker to tenant");
    let expected_prefix = "postgres://postgres:postgres_password@";
    assert!(
        postgres.database_url.starts_with(expected_prefix),
        "refuse to rewrite a non-disposable PostgreSQL DSN"
    );
    let restricted_url = postgres.database_url.replacen(
        expected_prefix,
        &format!("postgres://{role}:{PASSWORD}@"),
        1,
    );
    let pool = sqlx::PgPool::connect(&restricted_url)
        .await
        .expect("connect as least-privileged PG Activity identity");
    let actual_role: String = sqlx::query_scalar("SELECT current_user")
        .fetch_one(&pool)
        .await
        .expect("verify Activity's effective PostgreSQL identity");
    assert_eq!(actual_role, role);
    assert_unprivileged_pg_effect_role(&pool)
        .await
        .expect("least-privilege Activity role passes fail-closed startup guard");
    (pool, restricted_url)
}

#[cfg(feature = "e2e")]
async fn pg_v3_unprivileged_effect_pool(postgres: &PostgresHarness) -> sqlx::PgPool {
    pg_v3_unprivileged_effect_identity(postgres).await.0
}

/// A schema migration or an inherited grant may add a writer permission to a
/// table that was not on a hand-maintained protected-table list. The activity
/// role must fail startup before any Temporal command can consume admission.
#[cfg(feature = "e2e")]
#[tokio::test]
#[serial]
async fn pg_v3_rejects_new_app_writer_and_schema_ddl_privileges() {
    use postgres_store::truth_review_effect_v3::{
        assert_unprivileged_pg_effect_role, ReconcileTruthReviewsError,
    };

    let postgres = PostgresHarness::start()
        .await
        .expect("disposable PostgreSQL for effective-permission boundary");
    let effect_pool = pg_v3_unprivileged_effect_pool(&postgres).await;
    let worker_role: String = sqlx::query_scalar("SELECT current_user")
        .fetch_one(&effect_pool)
        .await
        .expect("worker role name");
    assert!(worker_role.starts_with("ci_pg_v3_worker_"));

    // A privileged LOGIN could impersonate this exact restricted role via
    // SET ROLE, pass checks against current_user, then RESET ROLE to regain
    // superuser access on the same physical connection. This must be denied
    // even though its effective table grants look identical to the worker.
    let impersonating_pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&postgres.database_url)
        .await
        .expect("privileged LOGIN identity for role-impersonation regression");
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("SET ROLE {worker_role}")))
        .execute(&impersonating_pool)
        .await
        .expect("privileged LOGIN impersonates restricted effective role");
    let (impersonated_current, privileged_session): (String, String) =
        sqlx::query_as("SELECT current_user::text, session_user::text")
            .fetch_one(&impersonating_pool)
            .await
            .expect("observe both real PG backend role identities");
    assert_eq!(impersonated_current, worker_role);
    assert_ne!(privileged_session, impersonated_current);
    assert!(matches!(
        assert_unprivileged_pg_effect_role(&impersonating_pool).await,
        Err(ReconcileTruthReviewsError::PrivilegedWorkerRole { .. })
    ));
    impersonating_pool.close().await;
    eprintln!("CI_PG_V3_REJECT_SET_ROLE_IMPERSONATION=PASS");

    // The owner operation is also callable directly by Rust consumers. Its
    // own runtime check must reject admin credentials, even when a valid
    // operator admission exists (bypassing startup is not a privilege grant).
    let privileged_call = pg_v3_seed_review_fixture(&postgres.pool).await;
    pg_v3_issue_operator_admission(&postgres.pool, &privileged_call).await;
    assert!(matches!(
        postgres_store::truth_review_effect_v3::execute_admitted_reconcile(
            &postgres.pool,
            &privileged_call.workflow_id,
            &privileged_call.workflow_run_id,
            &privileged_call.command,
        )
        .await,
        Err(ReconcileTruthReviewsError::PrivilegedWorkerRole { .. })
    ));
    pg_v3_assert_no_effect(&postgres.pool, &privileged_call).await;

    // A column-level UPDATE is intentionally distinct from a table-level
    // grant. Also cover raw evidence, the operator admission, sequences and
    // schema DDL, all outside the exact two allowed effect write relations.
    let cases = [
        (
            format!("GRANT UPDATE (status) ON pipeline.execution_runs TO {worker_role}"),
            format!("REVOKE UPDATE (status) ON pipeline.execution_runs FROM {worker_role}"),
            "pipeline.execution_runs",
        ),
        (
            format!("GRANT UPDATE ON raw.sections TO {worker_role}"),
            format!("REVOKE UPDATE ON raw.sections FROM {worker_role}"),
            "raw.sections",
        ),
        (
            format!("GRANT INSERT ON pipeline.pg_effect_v3_admissions TO {worker_role}"),
            format!("REVOKE INSERT ON pipeline.pg_effect_v3_admissions FROM {worker_role}"),
            "pipeline.pg_effect_v3_admissions",
        ),
        (
            format!("GRANT UPDATE ON pipeline.pg_effect_v3_receipts TO {worker_role}"),
            format!("REVOKE UPDATE ON pipeline.pg_effect_v3_receipts FROM {worker_role}"),
            "pipeline.pg_effect_v3_receipts",
        ),
        (
            format!("GRANT DELETE ON site.seo_hitl_tasks TO {worker_role}"),
            format!("REVOKE DELETE ON site.seo_hitl_tasks FROM {worker_role}"),
            "site.seo_hitl_tasks",
        ),
        (
            format!("GRANT USAGE ON SEQUENCE raw.pages_id_seq TO {worker_role}"),
            format!("REVOKE USAGE ON SEQUENCE raw.pages_id_seq FROM {worker_role}"),
            "raw.pages_id_seq",
        ),
        (
            format!("GRANT CREATE ON SCHEMA raw TO {worker_role}"),
            format!("REVOKE CREATE ON SCHEMA raw FROM {worker_role}"),
            "CREATE ON SCHEMA raw",
        ),
    ];

    for (grant, revoke, expected_object) in cases {
        // Only identifiers derived from a UUID-backed disposable fixture and
        // static SQL clauses; SQLx 0.9's raw SQL assertion remains test-only.
        sqlx::raw_sql(sqlx::AssertSqlSafe(grant))
            .execute(&postgres.pool)
            .await
            .expect("grant extra permission as disposable admin");
        match assert_unprivileged_pg_effect_role(&effect_pool).await {
            Err(ReconcileTruthReviewsError::PrivilegedWorkerRole { target }) => {
                assert_eq!(target, expected_object);
            }
            other => panic!("unexpected PG writer privilege accepted: {other:?}"),
        }
        sqlx::raw_sql(sqlx::AssertSqlSafe(revoke))
            .execute(&postgres.pool)
            .await
            .expect("revoke excess permission in disposable test");
        assert_unprivileged_pg_effect_role(&effect_pool)
            .await
            .expect("minimal permissions accepted after removing excess authority");
    }
    // A PostgreSQL 18 NOINHERIT/SET membership is not visible as the
    // current user's table privilege, but SET ROLE would elevate this
    // connection after startup. The effect identity must reject it.
    let hidden_role = format!("ci_pg_v3_hidden_writer_{}", Uuid::new_v4().simple());
    let create_hidden = format!(
        "CREATE ROLE {hidden_role} NOLOGIN;
         GRANT UPDATE ON raw.sections TO {hidden_role};
         GRANT {hidden_role} TO {worker_role} WITH INHERIT FALSE, SET TRUE;"
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(create_hidden))
        .execute(&postgres.pool)
        .await
        .expect("create disposable non-inherited SET ROLE escalation");
    assert!(matches!(
        assert_unprivileged_pg_effect_role(&effect_pool).await,
        Err(ReconcileTruthReviewsError::PrivilegedWorkerRole { target })
            if target == format!("SET ROLE {hidden_role}")
    ));
    let remove_hidden = format!(
        "REVOKE {hidden_role} FROM {worker_role};
         REVOKE UPDATE ON raw.sections FROM {hidden_role};
         DROP ROLE {hidden_role};"
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(remove_hidden))
        .execute(&postgres.pool)
        .await
        .expect("drop disposable SET ROLE escalation");
    assert_unprivileged_pg_effect_role(&effect_pool)
        .await
        .expect("effect identity is safe after revoking hidden role");
    eprintln!("CI_PG_V3_GLOBAL_WRITE_PRIVILEGE_FENCE=PASS");
}

#[cfg(feature = "e2e")]
async fn pg_v3_assert_no_effect(pool: &sqlx::PgPool, fixture: &PgV3ReviewFixture) {
    let receipts: i64 = sqlx::query_scalar(
        "SELECT count(*)::bigint FROM pipeline.pg_effect_v3_receipts WHERE run_id = $1",
    )
    .bind(fixture.command.run_id)
    .fetch_one(pool)
    .await
    .unwrap();
    let tasks: i64 = sqlx::query_scalar(
        "SELECT count(*)::bigint FROM site.seo_hitl_tasks
         WHERE task_type = 'truth_candidate_review' AND scope_signature = $1",
    )
    .bind(&fixture.command.context_key)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(receipts, 0, "denied command must not write receipt");
    assert_eq!(tasks, 0, "denied command must not mutate review queue");
}

/// Real PG acceptance: an independent operator admits EXACT source Truth;
/// the Activity's unprivileged role may execute once and replay indefinitely,
/// but cannot self-issue, alter history, cross a newer Truth write or accept a
/// changed source snapshot. Reuse one disposable PostgreSQL for all branches.
#[cfg(feature = "e2e")]
#[tokio::test]
#[serial]
async fn pg_v3_truth_review_admission_effect_idempotence_staleness_and_role_boundary() {
    truth_review_editorial_acceptance(None).await;
}

// Only the explicit ignored live test can construct this configuration.
// No Debug/serialization of secrets, no environment opt-in in mandatory CI.
#[cfg(feature = "e2e")]
struct AuthorizedEditorialAcceptance {
    api_key: String,
    tariff: editorial_core::generation::OpenAiEditorialTariffV1,
    max_output_tokens: u32,
    max_cost: u64,
}

#[cfg(feature = "e2e")]
#[tokio::test]
#[serial]
#[ignore = "real OpenAI request requires explicit bounded operator authorization"]
async fn live_paid_editorial_independent_generate() {
    assert_eq!(env::var("CI_EDITORIAL_PAID_AUTHORIZED").as_deref(),Ok("true"));
    let file=PathBuf::from(env::var_os("CI_EDITORIAL_OPENAI_KEY_FILE")
        .expect("private mounted OpenAI key file required"));
    let metadata=fs::symlink_metadata(&file).expect("credential file metadata");
    assert!(file.is_absolute() && metadata.file_type().is_file() && (1..=8192).contains(&metadata.len()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(metadata.permissions().mode() & 0o077,0,"private key file required");
    }
    let api_key=fs::read_to_string(&file).expect("read private OpenAI key")
        .trim_end_matches(['\r','\n']).to_owned();
    assert!(!api_key.is_empty() && !api_key.chars().any(|c|c.is_control()||c.is_whitespace()));
    let model=env::var("CI_EDITORIAL_OPENAI_MODEL").expect("explicit pinned response model required");
    assert!(!model.is_empty() && model.len()<=128 && model.trim()==model
        && !model.chars().any(|c|c.is_control()||c.is_whitespace()));
    let number=|name:&str,max:u64| {
        let v:u64=env::var(name).expect("operator-confirmed tariff required").parse().unwrap();
        assert!((1..=max).contains(&v));
        v
    };
    let max_context_tokens=number("CI_EDITORIAL_MAX_CONTEXT_TOKENS",10_000_000);
    let max_output_tokens=number("CI_EDITORIAL_MAX_OUTPUT_TOKENS",16_384) as u32;
    let input_rate=number("CI_EDITORIAL_INPUT_RATE",1_000_000_000);
    let output_rate=number("CI_EDITORIAL_OUTPUT_RATE",1_000_000_000);
    let ceil=|tokens:u64,rate:u64| (tokens*rate+999_999)/1_000_000;
    let max_cost=ceil(max_context_tokens,input_rate)+ceil(u64::from(max_output_tokens),output_rate);
    // Same ten-cent maximum as the other explicitly authorized provider
    // acceptance cases; one single send, no new attempt on unknown outcome.
    assert!((1..=100_000).contains(&max_cost));
    truth_review_editorial_acceptance(Some(AuthorizedEditorialAcceptance{
        api_key,tariff:editorial_core::generation::OpenAiEditorialTariffV1{
            model,max_context_tokens,input_usd_micros_per_million_tokens:input_rate,
            output_usd_micros_per_million_tokens:output_rate,
        },max_output_tokens,max_cost,
    })).await;
}

#[cfg(feature = "e2e")]
async fn truth_review_editorial_acceptance(live:Option<AuthorizedEditorialAcceptance>) {
    use postgres_store::truth_review_effect_v3::{
        assert_unprivileged_pg_effect_role, execute_admitted_reconcile,
        ReconcileTruthReviewsError,
    };

    let postgres = PostgresHarness::start()
        .await
        .expect("start disposable real application PostgreSQL");
    sqlx::raw_sql(include_str!(
        "../../../../../db/migrations/20261203_0010_exact_truth_review_request.sql"
    ))
    .execute(&postgres.pool)
    .await
    .expect("install exact candidate review migration");
    sqlx::raw_sql(include_str!(
        "../../../../../db/migrations/20261203_0012_exact_truth_review_request_capability.sql"
    ))
    .execute(&postgres.pool)
    .await
    .expect("install canonical exact review transaction");
    sqlx::raw_sql(include_str!(
        "../../../../../db/migrations/20261204_0001_canonical_truth_review_vote.sql"
    ))
    .execute(&postgres.pool)
    .await
    .expect("install canonical review vote transaction");
    let effect_pool = pg_v3_unprivileged_effect_pool(&postgres).await;

    // A stolen Worker DB credential is not an HITL adjudicator and cannot
    // manufacture a receipt. Only the independently validating owner SQL
    // function has definer write rights. Its underlying invoker-only policy
    // cannot be called by this SELECT/EXECUTE-only Activity login either.
    for forbidden_sql in [
        "UPDATE site.seo_hitl_tasks SET queue_state = 'resolved'",
        "UPDATE site.seo_hitl_tasks SET decision_payload = '{\"review\":{\"decision\":\"approve\"}}'::jsonb",
        "INSERT INTO pipeline.pg_effect_v3_receipts
         (admission_id, execution_key, operation_id, operation_revision,
          run_id, context_key, candidate_set_hash, created_review_tasks, open_review_tasks)
         VALUES (gen_random_uuid(), repeat('a',64),
                 'pg.truth.reconcile_candidate_reviews',1,gen_random_uuid(),
                 'forged',repeat('b',64),0,0)",
        "SELECT site.reconcile_truth_candidate_reviews_v1('forged','forged')",
    ] {
        let refused = sqlx::query(forbidden_sql)
            .execute(&effect_pool)
            .await
            .expect_err("restricted Worker exercised arbitrary HITL/receipt SQL");
        assert_eq!(
            refused
                .as_database_error()
                .and_then(|error| error.code())
                .as_deref(),
            Some("42501"),
            "expected privilege denial for direct effect: {forbidden_sql}"
        );
    }
    eprintln!("CI_PG_V3_NO_DIRECT_HITL_OR_RECEIPT_DML=PASS");

    // Forged DAG-compatible command cannot grant a PG effect. Neither review
    // tasks nor receipts exist when there was no operator admission.
    let forged = pg_v3_seed_review_fixture(&postgres.pool).await;
    assert!(matches!(
        execute_admitted_reconcile(
            &effect_pool,
            &forged.workflow_id,
            &forged.workflow_run_id,
            &forged.command,
        ).await,
        Err(ReconcileTruthReviewsError::AdmissionDenied)
    ));
    pg_v3_assert_no_effect(&postgres.pool, &forged).await;
    eprintln!("CI_PG_V3_FORGED=PASS");

    // V4 admission is NOT a V3 capability. A database constraint must reject
    // missing V4 parent-child attestation fields (SQL CHECK NULL is otherwise
    // UNKNOWN/accepted), and a fully shaped V4 row cannot be downgraded into
    // the legacy V3 Activity even if its child/parent run IDs were identical.
    let downgrade = pg_v3_seed_review_fixture(&postgres.pool).await;
    let malformed_v4 = sqlx::query(
        "INSERT INTO pipeline.pg_effect_v3_admissions
         (admission_id, admission_schema_revision, run_id, tenant_id, context_key,
          workflow_id, workflow_execution_run_id, operation_instance, plan_hash,
          contract_fingerprint, candidate_set_hash, issued_by, expires_at)
         VALUES ($1,4,$2,$3,$4,$5,$6,$7,$8,$9,
                 pipeline.pg_truth_candidate_set_hash_v1($4),'ci_v4_shape',now()+interval '1 hour')",
    )
    .bind(downgrade.command.admission_id)
    .bind(downgrade.command.run_id)
    .bind(&downgrade.command.scope.tenant_id)
    .bind(&downgrade.command.context_key)
    .bind(&downgrade.workflow_id)
    .bind(&downgrade.workflow_run_id)
    .bind(&downgrade.command.operation_instance)
    .bind(&downgrade.command.plan_hash)
    .bind(postgres_store::truth_review_effect_v3::contract_fingerprint().unwrap())
    .execute(&postgres.pool)
    .await
    .expect_err("PostgreSQL accepted missing mandatory V4 attestations");
    assert_eq!(
        malformed_v4
            .as_database_error()
            .and_then(|error| error.code())
            .as_deref(),
        Some("23514")
    );
    sqlx::query(
        "INSERT INTO pipeline.pg_effect_v3_admissions
         (admission_id, admission_schema_revision, run_id, tenant_id, context_key,
          workflow_id, workflow_execution_run_id, operation_instance, plan_hash,
          contract_fingerprint, candidate_set_hash, issued_by, expires_at,
          parent_workflow_id, parent_workflow_run_id, dispatch_execution_key,
          dispatch_input_hash, invocation_sha256, bound_input_sha256,
          owner_command_sha256, temporal_attestation_sha256,
          temporal_child_started_event_id)
         VALUES ($1,4,$2,$3,$4,$5,$6,$7,$8,$9,
                 pipeline.pg_truth_candidate_set_hash_v1($4),'ci_v4_shape',now()+interval '1 hour',
                 'parent-workflow',$6,repeat('a',64),repeat('b',64),repeat('c',64),
                 repeat('d',64),repeat('e',64),repeat('f',64),1)",
    )
    .bind(downgrade.command.admission_id)
    .bind(downgrade.command.run_id)
    .bind(&downgrade.command.scope.tenant_id)
    .bind(&downgrade.command.context_key)
    .bind(&downgrade.workflow_id)
    .bind(&downgrade.workflow_run_id)
    .bind(&downgrade.command.operation_instance)
    .bind(&downgrade.command.plan_hash)
    .bind(postgres_store::truth_review_effect_v3::contract_fingerprint().unwrap())
    .execute(&postgres.pool)
    .await
    .expect("operator-owned V4-specific attestation row inserted for negative downgrade test");
    assert!(matches!(
        execute_admitted_reconcile(
            &effect_pool,
            &downgrade.workflow_id,
            &downgrade.workflow_run_id,
            &downgrade.command,
        )
        .await,
        Err(ReconcileTruthReviewsError::AdmissionDenied)
    ));
    // Call the SECURITY DEFINER entrypoint DIRECTLY over the stolen Worker
    // DSN, bypassing all Rust typed validation. Matching claimed parent/child
    // IDs and checked key still cannot substitute for the operator-pinned
    // exact Temporal invocation/bound-command byte SHA256 fingerprints.
    let forged_v4_bytes = sqlx::query(
        "SELECT * FROM pipeline.consume_pg_truth_review_v1(
            $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17)",
    )
    .bind(downgrade.command.admission_id)
    .bind(downgrade.command.run_id)
    .bind(&downgrade.command.scope.tenant_id)
    .bind(&downgrade.command.context_key)
    .bind(&downgrade.workflow_id)
    .bind(&downgrade.workflow_run_id)
    .bind(&downgrade.command.operation_instance)
    .bind(&downgrade.command.plan_hash)
    .bind(postgres_store::truth_review_effect_v3::contract_fingerprint().unwrap())
    .bind("a".repeat(64))
    .bind(4_i16)
    .bind("parent-workflow")
    .bind(&downgrade.workflow_run_id)
    .bind("b".repeat(64))
    .bind(b"forged-child-history-bytes".to_vec())
    .bind(b"forged-artifact".to_vec())
    .bind(b"forged-command".to_vec())
    .fetch_one(&effect_pool)
    .await
    .expect_err("direct SQL V4 invocation-byte forgery consumed admission");
    assert_eq!(
        forged_v4_bytes
            .as_database_error()
            .and_then(|error| error.code())
            .as_deref(),
        Some("AV001")
    );
    pg_v3_assert_no_effect(&postgres.pool, &downgrade).await;
    eprintln!("CI_PG_V4_SHAPE_AND_V3_DOWNGRADE_DENIED=PASS");

    // An independently admitted V4 child may share the canonical parent run,
    // plan and operation instance with an older V3 child, while the old
    // uniqueness constraint sees two different child Temporal Run IDs.
    // Neither revision may then create a SECOND business receipt. Require
    // an explicit operator drain/cutover rather than consume either blindly.
    let cross_revision = pg_v3_seed_review_fixture(&postgres.pool).await;
    pg_v3_issue_operator_admission(&postgres.pool, &cross_revision).await;
    let competing_v4_admission_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO pipeline.pg_effect_v3_admissions
         (admission_id, admission_schema_revision, run_id, tenant_id, context_key,
          workflow_id, workflow_execution_run_id, operation_instance, plan_hash,
          contract_fingerprint, candidate_set_hash, issued_by, expires_at,
          parent_workflow_id, parent_workflow_run_id, dispatch_execution_key,
          dispatch_input_hash, invocation_sha256, bound_input_sha256,
          owner_command_sha256, temporal_attestation_sha256,
          temporal_child_started_event_id)
         VALUES ($1,4,$2,$3,$4,'different-v4-child',$5,$6,$7,$8,
                 pipeline.pg_truth_candidate_set_hash_v1($4),
                 'ci_cross_revision',now()+interval '1 hour',
                 'parent-workflow',$9,repeat('a',64),repeat('b',64),repeat('c',64),
                 repeat('d',64),repeat('e',64),repeat('f',64),1)",
    )
    .bind(competing_v4_admission_id)
    .bind(cross_revision.command.run_id)
    .bind(&cross_revision.command.scope.tenant_id)
    .bind(&cross_revision.command.context_key)
    .bind(Uuid::new_v4().to_string())
    .bind(&cross_revision.command.operation_instance)
    .bind(&cross_revision.command.plan_hash)
    .bind(postgres_store::truth_review_effect_v3::contract_fingerprint().unwrap())
    .bind(&cross_revision.workflow_run_id)
    .execute(&postgres.pool)
    .await
    .expect("both independently shaped revision admissions can historically coexist");
    assert!(matches!(
        execute_admitted_reconcile(
            &effect_pool,
            &cross_revision.workflow_id,
            &cross_revision.workflow_run_id,
            &cross_revision.command,
        )
        .await,
        Err(ReconcileTruthReviewsError::AdmissionDenied)
    ));
    pg_v3_assert_no_effect(&postgres.pool, &cross_revision).await;
    eprintln!("CI_PG_V4_CROSS_REVISION_DOUBLE_EFFECT_DENIED=PASS");

    // Unconsumed opposite-revision authority can be explicitly revoked and
    // drained: no receipt exists, so the original admitted V3 business effect
    // is legal again. A completed opposite-revision receipt would permanently
    // block this other instance from producing a duplicate.
    sqlx::query(
        "UPDATE pipeline.pg_effect_v3_admissions
         SET revoked_at = clock_timestamp() WHERE admission_id = $1",
    )
    .bind(competing_v4_admission_id)
    .execute(&postgres.pool)
    .await
    .expect("operator revokes unconsumed opposite-revision admission");
    let resumed = execute_admitted_reconcile(
        &effect_pool,
        &cross_revision.workflow_id,
        &cross_revision.workflow_run_id,
        &cross_revision.command,
    )
    .await
    .expect("revoked, unconsumed opposite revision does not poison cutover");
    assert_eq!(resumed.created_review_tasks, 1);
    eprintln!("CI_PG_V4_REVOKED_UNCONSUMED_CUTOVER_ALLOWED=PASS");

    // Historical upgrade boundary: a V3 admission issued before the
    // expected-key column existed cannot originate an effect (otherwise a
    // stolen Worker credential can choose a forged receipt key), while a
    // committed historical receipt still replays read-only and unchanged.
    let legacy_unconsumed = pg_v3_seed_review_fixture(&postgres.pool).await;
    pg_v3_issue_historical_unpinned_admission(&postgres.pool, &legacy_unconsumed).await;
    assert!(matches!(
        execute_admitted_reconcile(
            &effect_pool,
            &legacy_unconsumed.workflow_id,
            &legacy_unconsumed.workflow_run_id,
            &legacy_unconsumed.command,
        )
        .await,
        Err(ReconcileTruthReviewsError::AdmissionDenied)
    ));
    pg_v3_assert_no_effect(&postgres.pool, &legacy_unconsumed).await;

    let historical_replay = pg_v3_seed_review_fixture(&postgres.pool).await;
    pg_v3_issue_historical_unpinned_admission(&postgres.pool, &historical_replay).await;
    let historical_key = postgres_store::truth_review_effect_v3::execution_key(
        &historical_replay.workflow_id,
        &historical_replay.workflow_run_id,
        &historical_replay.command,
    )
    .expect("original receipt execution key");
    let old_receipt: Uuid = sqlx::query_scalar(
        "INSERT INTO pipeline.pg_effect_v3_receipts
         (admission_id, execution_key, operation_id, operation_revision,
          run_id, context_key, candidate_set_hash,
          created_review_tasks, open_review_tasks)
         VALUES ($1,$2,'pg.truth.reconcile_candidate_reviews',1,$3,$4,
                 pipeline.pg_truth_candidate_set_hash_v1($4),0,0)
         RETURNING receipt_id",
    )
    .bind(historical_replay.command.admission_id)
    .bind(&historical_key)
    .bind(historical_replay.command.run_id)
    .bind(&historical_replay.command.context_key)
    .fetch_one(&postgres.pool)
    .await
    .expect("seed originally committed V3 receipt before key migration");
    let replayed = execute_admitted_reconcile(
        &effect_pool,
        &historical_replay.workflow_id,
        &historical_replay.workflow_run_id,
        &historical_replay.command,
    )
    .await
    .expect("historical durable receipt replay remains valid");
    assert_eq!(replayed.receipt_id, old_receipt);
    assert_eq!(replayed.execution_key, historical_key);
    assert_eq!(replayed.created_review_tasks, 0);
    let historical_tasks: i64 = sqlx::query_scalar(
        "SELECT count(*)::bigint FROM site.seo_hitl_tasks WHERE scope_signature = $1",
    )
    .bind(&historical_replay.command.context_key)
    .fetch_one(&postgres.pool)
    .await
    .expect("historic replay did not create new human review");
    assert_eq!(historical_tasks, 0);
    eprintln!("CI_PG_V3_HISTORICAL_REPLAY_ONLY_NO_NEW_EFFECT=PASS");

    let authorized = pg_v3_seed_review_fixture(&postgres.pool).await;
    pg_v3_issue_operator_admission(&postgres.pool, &authorized).await;
    let mut forged_session = effect_pool.begin().await.expect("stolen Worker SQL session");
    sqlx::query("SELECT set_config('app.pg_effect_admitted','true',true)")
        .execute(&mut *forged_session)
        .await
        .expect("attacker may set arbitrary local GUC, never authorization");
    let forged_execution_key = sqlx::query(
        "SELECT * FROM pipeline.consume_pg_truth_review_v1(
            $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17)",
    )
    .bind(authorized.command.admission_id)
    .bind(authorized.command.run_id)
    .bind(&authorized.command.scope.tenant_id)
    .bind(&authorized.command.context_key)
    .bind(&authorized.workflow_id)
    .bind(&authorized.workflow_run_id)
    .bind(&authorized.command.operation_instance)
    .bind(&authorized.command.plan_hash)
    .bind(postgres_store::truth_review_effect_v3::contract_fingerprint().unwrap())
    .bind("f".repeat(64))
    .bind(3_i16)
    .bind(None::<String>)
    .bind(None::<String>)
    .bind(None::<String>)
    .bind(None::<Vec<u8>>)
    .bind(None::<Vec<u8>>)
    .bind(None::<Vec<u8>>)
    .fetch_one(&mut *forged_session)
    .await
    .expect_err("attacker-chosen V3 receipt key bypassed owner SQL capability");
    assert_eq!(
        forged_execution_key
            .as_database_error()
            .and_then(|error| error.code())
            .as_deref(),
        Some("AV001")
    );
    forged_session.rollback().await.expect("clear rejected attack transaction");
    pg_v3_assert_no_effect(&postgres.pool, &authorized).await;
    eprintln!("CI_PG_V3_V4_DIRECT_SQL_CAPABILITY_FORGERY_DENIED=PASS");
    // An unprivileged Activity cannot update or revoke the admission, even
    // if it knows the exact admission UUID and every command field.
    assert!(
        sqlx::query(
            "UPDATE pipeline.pg_effect_v3_admissions SET revoked_at = now()
             WHERE admission_id = $1",
        )
        .bind(authorized.command.admission_id)
        .execute(&effect_pool)
        .await
        .is_err(),
        "PG Activity role was able to self-revoke/modify operator admission"
    );
    assert_unprivileged_pg_effect_role(&effect_pool)
        .await
        .expect("role permissions must remain unprivileged after command");
    let wrong_execution_run_id = Uuid::new_v4().to_string();
    assert!(matches!(
        execute_admitted_reconcile(
            &effect_pool,
            &authorized.workflow_id,
            &wrong_execution_run_id,
            &authorized.command,
        ).await,
        Err(ReconcileTruthReviewsError::AdmissionDenied)
    ), "a replay under a distinct server-issued Workflow Run ID cannot consume admission");
    pg_v3_assert_no_effect(&postgres.pool, &authorized).await;
    let receipt = execute_admitted_reconcile(
        &effect_pool,
        &authorized.workflow_id,
        &authorized.workflow_run_id,
        &authorized.command,
    )
    .await
    .expect("authorized V3 PG owner executes existing Truth review reconciliation");
    assert_eq!(receipt.admission_id, authorized.command.admission_id);
    assert_eq!(receipt.created_review_tasks, 1);
    assert_eq!(receipt.open_review_tasks, 1);
    let task_id = format!(
        "truth_candidate_review@1:{}:pg-v3-immutable-source",
        authorized.candidate_id
    );
    let queue_state: String = sqlx::query_scalar(
        "SELECT queue_state FROM site.seo_hitl_tasks WHERE task_key = $1",
    )
    .bind(&task_id)
    .fetch_one(&postgres.pool)
    .await
    .expect("actual canonical HITL review task was created");
    assert_eq!(queue_state, "open");
    // A committed receipt is the durable idempotence authority even after
    // the operator revokes the admission. Natural expiry, without mutating
    // immutable issued authority, is tested separately under the context lock.
    sqlx::query(
        "UPDATE pipeline.pg_effect_v3_admissions
         SET revoked_at = now()
         WHERE admission_id = $1",
    )
    .bind(authorized.command.admission_id)
    .execute(&postgres.pool)
    .await
    .expect("privileged operator revokes spent admission");
    let replay = execute_admitted_reconcile(
        &effect_pool,
        &authorized.workflow_id,
        &authorized.workflow_run_id,
        &authorized.command,
    )
    .await
    .expect("same Activity replay must return committed receipt after revocation");
    assert_eq!(receipt, replay, "replay must preserve the exact receipt ID");
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*)::bigint FROM pipeline.pg_effect_v3_receipts
         WHERE admission_id = $1",
    )
    .bind(authorized.command.admission_id)
    .fetch_one(&postgres.pool)
    .await
    .unwrap();
    assert_eq!(count, 1, "exactly one durable effect receipt per admission");
    let mut wrong_instance = authorized.command.clone();
    wrong_instance.operation_instance.push_str("-forged");
    assert!(matches!(
        execute_admitted_reconcile(
            &effect_pool,
            &authorized.workflow_id,
            &authorized.workflow_run_id,
            &wrong_instance,
        ).await,
        Err(ReconcileTruthReviewsError::AdmissionDenied)
    ));
    eprintln!("CI_PG_V3_AUTHORIZED_REPLAY=PASS");

    // Same admitted plan, but changed source rows after operator issuance:
    // no old snapshot may open review tasks; operator must re-admit exact bytes.
    let changed = pg_v3_seed_review_fixture(&postgres.pool).await;
    pg_v3_issue_operator_admission(&postgres.pool, &changed).await;
    sqlx::query(
        "UPDATE extracted.rule_candidates
         SET params = '{\"amount\":999,\"currency\":\"EUR\"}'::jsonb
         WHERE rule_candidate_id = $1",
    )
    .bind(&changed.candidate_id)
    .execute(&postgres.pool)
    .await
    .expect("independent Truth source snapshot changes after admission");
    assert!(matches!(
        execute_admitted_reconcile(
            &effect_pool,
            &changed.workflow_id,
            &changed.workflow_run_id,
            &changed.command,
        ).await,
        Err(ReconcileTruthReviewsError::CandidateSetChanged)
    ));
    pg_v3_assert_no_effect(&postgres.pool, &changed).await;
    eprintln!("CI_PG_V3_SNAPSHOT_FENCE=PASS");

    // The canonical Truth fence compares RUN CREATION order. A later run in
    // the same context with verified_truth_write=done supersedes the older
    // admitted run; this test intentionally does not redefine that policy as
    // a completion-timestamp or arbitrary Workflow-history comparison.
    let stale = pg_v3_seed_review_fixture(&postgres.pool).await;
    pg_v3_issue_operator_admission(&postgres.pool, &stale).await;
    sqlx::query(
        "UPDATE pipeline.execution_runs SET created_at = now() - interval '5 minutes'
         WHERE run_id = $1",
    )
    .bind(stale.command.run_id)
    .execute(&postgres.pool)
    .await
    .expect("make admitted run older by canonical creation order");
    let newer_run_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO pipeline.execution_runs
         (run_id, workflow_run_id, workflow_type, context_key, status, created_at)
         VALUES ($1, $2, 'seo_site_build', $3, 'done', now() - interval '1 minute')",
    )
    .bind(newer_run_id)
    .bind(format!("newer-truth-{}", newer_run_id.simple()))
    .bind(&stale.command.context_key)
    .execute(&postgres.pool)
    .await
    .expect("seed independently committed newer canonical Truth run");
    sqlx::query(
        "INSERT INTO pipeline.step_executions
         (run_id, step_name, input_hash, output_hash, idempotency_key, status)
         VALUES ($1, 'verified_truth_write', $2, $2, $3, 'done')",
    )
    .bind(newer_run_id)
    .bind("b".repeat(64))
    .bind(format!("newer-truth-write-{}", newer_run_id.simple()))
    .execute(&postgres.pool)
    .await
    .expect("mark newer canonical verified Truth write done");
    let newer_count: i64 = sqlx::query_scalar(
        "SELECT count(*)::bigint FROM pipeline.execution_runs newer
         JOIN pipeline.execution_runs old ON old.run_id = $1
         JOIN pipeline.step_executions done ON done.run_id = newer.run_id
           AND done.step_name = 'verified_truth_write' AND done.status = 'done'
         WHERE newer.context_key = old.context_key
           AND newer.run_id <> old.run_id
           AND newer.created_at > old.created_at",
    )
    .bind(stale.command.run_id)
    .fetch_one(&postgres.pool)
    .await
    .unwrap();
    assert_eq!(newer_count, 1, "test must exercise exact newer-run chronology");
    assert!(matches!(
        execute_admitted_reconcile(
            &effect_pool,
            &stale.workflow_id,
            &stale.workflow_run_id,
            &stale.command,
        ).await,
        Err(ReconcileTruthReviewsError::StaleTruthRun)
    ));
    pg_v3_assert_no_effect(&postgres.pool, &stale).await;
    eprintln!("CI_PG_V3_NEWER_TRUTH_FENCE=PASS");
    // The exact adapter uses the same queue policy, but cannot create or
    // supersede another candidate's review. This is a physical transaction
    // proof using the fixture's DBA pool, not native owner admission.
    use postgres_store::sqlx_hitl_adapter::{
        decide_truth_candidate_review_exact, decide_truth_candidate_review_exact_in_tx,
        read_truth_review_identity, request_truth_candidate_review_exact,
        request_truth_candidate_review_exact_in_tx,
    };
    use truth_domain::review_decisions::{
        TruthHumanReviewDecisionV1, TruthReviewQueueStateV1, TruthReviewRecordingV1,
        TruthReviewRequestInputV1, TruthReviewerDecisionInputV1,
    };
    let exact = pg_v3_seed_review_fixture(&postgres.pool).await;
    let sibling_id = format!("{}-sibling", exact.candidate_id);
    sqlx::query(
        "INSERT INTO extracted.rule_candidates
         (rule_candidate_id, context_key, raw_section_id, role, concept_canonical_key,
          raw_mention, confidence, evidence_section_id, evidence_quote,
          span_start, span_end, source_key, source_snapshot_hash,
          llm_provider, llm_model, prompt_version, epistemic_status, tenant_id)
         SELECT $2, context_key, raw_section_id, 'STEP', concept_canonical_key,
          raw_mention, confidence, evidence_section_id, evidence_quote,
          span_start, span_end, source_key, source_snapshot_hash,
          llm_provider, llm_model, prompt_version, epistemic_status, tenant_id
         FROM extracted.rule_candidates WHERE rule_candidate_id = $1",
    )
    .bind(&exact.candidate_id)
    .bind(&sibling_id)
    .execute(&postgres.pool)
    .await
    .unwrap();
    let request = TruthReviewRequestInputV1 {
        context_key: exact.command.context_key.clone(),
        candidate_id: exact.candidate_id.clone(),
        source_snapshot_hash: "pg-v3-immutable-source".into(),
    };
    // Feed the exact persisted operation through its owner-native typed
    // wire codec before exercising the existing transaction. This remains
    // a SQL adapter proof, not an authenticated native Temporal admission.
    use operation_protocol::{Operation as _, PortId};
    use truth_domain::operation_owner_schema_json::{
        decode_pg_truth_review_write, encode_pg_truth_review_write_output,
        PreparedTruthReviewWriteV1, TruthReviewWriteOutputV1,
    };
    use truth_domain::review_write_contract::{RequestTruthReviewV1, SubmitTruthReviewV1};
    let case_bytes = serde_json::to_vec(&request).unwrap();
    let PreparedTruthReviewWriteV1::Request(request) = decode_pg_truth_review_write(
        &RequestTruthReviewV1::contract().reference,
        &std::collections::BTreeMap::from([(PortId::from("case"), case_bytes.as_slice())]),
    ).unwrap() else { panic!("wrong typed review request"); };
    let tenant = &exact.command.scope.tenant_id;
    let run_id = exact.command.run_id.to_string();
    assert!(request_truth_candidate_review_exact(&effect_pool, tenant, &run_id, &request)
        .await
        .is_err());
    assert!(request_truth_candidate_review_exact(&postgres.pool, "foreign", &run_id, &request)
        .await
        .is_err());
    let mut tx = postgres.pool.begin().await.unwrap();
    let staged = request_truth_candidate_review_exact_in_tx(&mut tx, tenant, &run_id, &request)
        .await
        .unwrap();
    assert!(staged.created);
    tx.rollback().await.unwrap();
    assert!(read_truth_review_identity(&postgres.pool, &staged.task.task_key)
        .await
        .is_err(), "review request must not commit before its owner receipt");
    let created = request_truth_candidate_review_exact(&postgres.pool, tenant, &run_id, &request)
        .await
        .unwrap();
    assert!(created.created);
    assert_eq!(created.queue_state, TruthReviewQueueStateV1::Open);
    let (task_port, task_wire) = encode_pg_truth_review_write_output(
        &PreparedTruthReviewWriteV1::Request(request.clone()),
        &TruthReviewWriteOutputV1::Task(created.task.clone()),
    ).unwrap();
    assert_eq!(task_port, PortId::from("task"));
    let repeated = request_truth_candidate_review_exact(&postgres.pool, tenant, &run_id, &request)
        .await
        .unwrap();
    assert!(!repeated.created);
    assert_eq!(created.task, repeated.task);
    let sibling_tasks: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM site.seo_hitl_tasks WHERE blocking_execution_key = $1",
    )
    .bind(&sibling_id)
    .fetch_one(&postgres.pool)
    .await
    .unwrap();
    assert_eq!(sibling_tasks, 0);
    let decision = TruthReviewerDecisionInputV1 {
        decision: TruthHumanReviewDecisionV1::Approve,
        reason: "Exact source reviewed.".into(),
    };
    let task_bytes = task_wire;
    let decision_bytes = serde_json::to_vec(&decision).unwrap();
    let PreparedTruthReviewWriteV1::Submit(submission) = decode_pg_truth_review_write(
        &SubmitTruthReviewV1::contract().reference,
        &std::collections::BTreeMap::from([
            (PortId::from("task"), task_bytes.as_slice()),
            (PortId::from("decision"), decision_bytes.as_slice()),
        ]),
    ).unwrap() else { panic!("wrong typed review submission"); };
    assert_eq!(submission.task, created.task);
    let decision = submission.decision.clone();
    let mut wrong = submission.task.clone();
    wrong.claim_digest = "0".repeat(64);
    assert!(decide_truth_candidate_review_exact(&postgres.pool, &wrong, "truth_reviewer", &decision)
        .await
        .is_err());
    let mut tx = postgres.pool.begin().await.unwrap();
    let staged = decide_truth_candidate_review_exact_in_tx(
        &mut tx, &submission.task, "truth_reviewer", &decision,
    ).await.unwrap();
    assert_eq!(staged.recording, TruthReviewRecordingV1::Recorded);
    tx.rollback().await.unwrap();
    let recorded = decide_truth_candidate_review_exact(
        &postgres.pool,
        &created.task,
        "truth_reviewer",
        &decision,
    )
    .await
    .unwrap();
    assert_eq!(recorded.recording, TruthReviewRecordingV1::Recorded);
    assert_eq!(recorded.queue_state, TruthReviewQueueStateV1::InReview);
    let (receipt_port, receipt_wire) = encode_pg_truth_review_write_output(
        &PreparedTruthReviewWriteV1::Submit(submission),
        &TruthReviewWriteOutputV1::Recorded(recorded.clone()),
    ).unwrap();
    assert_eq!(receipt_port, PortId::from("receipt"));
    assert_eq!(receipt_wire, serde_json::to_vec(&recorded).unwrap());
    let repeated_vote = decide_truth_candidate_review_exact(
        &postgres.pool,
        &created.task,
        "truth_reviewer",
        &decision,
    )
    .await
    .unwrap();
    assert_eq!(repeated_vote.recording, TruthReviewRecordingV1::AlreadyRecorded);
    assert_eq!(
        read_truth_review_identity(&postgres.pool, &created.task.task_key)
            .await
            .unwrap(),
        created.task
    );
    let status: String = sqlx::query_scalar(
        "SELECT epistemic_status FROM extracted.rule_candidates WHERE rule_candidate_id = $1",
    )
    .bind(&exact.candidate_id)
    .fetch_one(&postgres.pool)
    .await
    .unwrap();
    assert_eq!(status, "needs_hitl", "human vote must never grant Verified");
    eprintln!("CI_PG_TYPED_TRUTH_REVIEW_PORTS=PASS");
    eprintln!("CI_PG_EXACT_TRUTH_REVIEW_REQUEST_AND_SUBMIT=PASS");
    eprintln!("CI_PG_EXACT_REVIEW_CALLER_OWNS_COMMIT=PASS");

    // The canonical invoker has no authority of its own. Exercise the
    // principal audit as the disposable DBA, not as a claimed human/Temporal
    // proof. The native capability must later authenticate this principal.
    let second_case = TruthReviewRequestInputV1 {
        candidate_id: sibling_id.clone(),
        ..request.clone()
    };
    let second = request_truth_candidate_review_exact(
        &postgres.pool, tenant, &run_id, &second_case,
    ).await.unwrap().task;
    let vote = |principal: &str, vote_tenant: &str, claim: &str, decision: &str| {
        sqlx::query_as::<_, (String,String)>(
            "SELECT queue_state,recording FROM site.record_truth_review_vote_v1(
                 $1,'truth_reviewer',$2,$3,$4,$5,$6,$7,$8,'Exact human review')",
        )
        .bind(second.task_key.clone())
        .bind(principal.to_owned())
        .bind(vote_tenant.to_owned())
        .bind(second.context_key.clone())
        .bind(second.candidate_id.clone())
        .bind(second.source_snapshot_hash.clone())
        .bind(claim.to_owned())
        .bind(decision.to_owned())
    };
    assert!(vote("reviewer-a",tenant,&second.claim_digest,"approve")
        .fetch_one(&effect_pool).await.is_err(), "worker must not gain arbitrary vote rights");
    assert!(vote("reviewer-a","foreign",&second.claim_digest,"approve")
        .fetch_one(&postgres.pool).await.is_err());
    assert!(vote("reviewer-a",tenant,&"0".repeat(64),"approve")
        .fetch_one(&postgres.pool).await.is_err());
    assert!(vote("reviewer-a",tenant,&second.claim_digest,"verified")
        .fetch_one(&postgres.pool).await.is_err());
    let mut tx=postgres.pool.begin().await.unwrap();
    let staged=vote("reviewer-a",tenant,&second.claim_digest,"request_changes")
        .fetch_one(&mut *tx).await.unwrap();
    assert_eq!(staged,("reopened".to_owned(),"recorded".to_owned()));
    tx.rollback().await.unwrap();
    let state:String=sqlx::query_scalar("SELECT queue_state FROM site.seo_hitl_tasks WHERE task_key=$1")
        .bind(&second.task_key).fetch_one(&postgres.pool).await.unwrap();
    assert_eq!(state,"open");
    assert_eq!(vote("reviewer-a",tenant,&second.claim_digest,"request_changes")
        .fetch_one(&postgres.pool).await.unwrap(),("reopened".to_owned(),"recorded".to_owned()));
    assert_eq!(vote("reviewer-a",tenant,&second.claim_digest,"request_changes")
        .fetch_one(&postgres.pool).await.unwrap(),("reopened".to_owned(),"already_recorded".to_owned()));
    assert_eq!(vote("reviewer-b",tenant,&second.claim_digest,"approve")
        .fetch_one(&postgres.pool).await.unwrap(),("in_review".to_owned(),"recorded".to_owned()));
    assert_eq!(vote("reviewer-b",tenant,&second.claim_digest,"approve")
        .fetch_one(&postgres.pool).await.unwrap(),("in_review".to_owned(),"already_recorded".to_owned()));
    assert!(vote("reviewer-a",tenant,&second.claim_digest,"approve")
        .fetch_one(&postgres.pool).await.is_err());
    let legacy = TruthReviewerDecisionInputV1 {
        decision: TruthHumanReviewDecisionV1::Approve,
        reason: "Exact human review".into(),
    };
    assert!(decide_truth_candidate_review_exact(&postgres.pool,&second,"truth_reviewer",&legacy)
        .await.is_err(), "legacy role-only invocation cannot claim an authenticated vote");
    let (principal,events):(String,i64)=sqlx::query_as(
        "SELECT decision_payload #>> '{review,principal_id}',
         (SELECT count(*) FROM jsonb_array_elements(audit_log_payload) event
          WHERE event->>'event'='truth_review_decided' AND event ? 'principal_id')
         FROM site.seo_hitl_tasks WHERE task_key=$1",
    ).bind(&second.task_key).fetch_one(&postgres.pool).await.unwrap();
    assert_eq!(principal,"reviewer-b");
    assert_eq!(events,2);
    let status:String=sqlx::query_scalar(
        "SELECT epistemic_status FROM extracted.rule_candidates WHERE rule_candidate_id=$1",
    ).bind(&second.candidate_id).fetch_one(&postgres.pool).await.unwrap();
    assert_eq!(status,"needs_hitl");
    eprintln!("CI_PG_CANONICAL_REVIEW_PRINCIPAL_AUDIT=PASS");

    // Shared raw insertion path: the caller owns COMMIT, so source bytes
    // and section IDs can later be bound to an exact native receipt.
    use postgres_store::raw_snapshot_write::{
        insert_raw_snapshot_in_tx, RawSectionWrite, RawSnapshotBody, RawSnapshotWrite,
    };
    let url = "https://raw-registration.example.test/fees";
    let html = "<h1>Fee</h1><p>Consular fee is 35 EUR</p>";
    let quote = "Consular fee is 35 EUR";
    // The test obtains the actual digest via the same primitive already
    // used by raw storage, not by accepting an asserted hash.
    let quote_hash: String = sqlx::query_scalar(
        "SELECT content_hash FROM raw.sections
         WHERE id = (SELECT raw_section_id FROM extracted.rule_candidates
                     WHERE rule_candidate_id = $1)",
    )
    .bind(&exact.candidate_id)
    .fetch_one(&postgres.pool)
    .await
    .unwrap();
    // Fixture source hash is deliberately synthetic. Neither it nor a
    // different caller hash is accepted by the canonical insert primitive.
    let section = RawSectionWrite {
        heading_path: "Fee",
        heading_level: 1,
        section_order: 0,
        section_type: "fees",
        content_md: quote,
        content_hash: &quote_hash,
    };
    let redirect_chain = vec![url.to_owned()];
    let trace = [("allowed", true)];
    let content = [("extractor", "ci")];
    let mut tx = postgres.pool.begin().await.unwrap();
    let invalid_sections = [section];
    let invalid = RawSnapshotWrite {
        captured_at: postgres_store::raw_snapshot_write::RawSnapshotTime::ObservedNow,
        source_url: url,
        domain: "raw-registration.example.test",
        dtype: "organic_competitor",
        status_code: 200,
        content_type: "text/html",
        final_url: url,
        redirect_chain: &redirect_chain,
        robots_trace: &trace,
        source_observation: &trace,
        title: "Fee",
        meta_desc: "",
        canonical: "",
        word_count: 5,
        content: &content,
        body: RawSnapshotBody::Html(html),
        sections: &invalid_sections,
    };
    assert!(insert_raw_snapshot_in_tx(&mut tx, &invalid).await.is_err());
    let pages: i64 = sqlx::query_scalar("SELECT count(*) FROM raw.pages WHERE url = $1")
        .bind(url)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(pages, 0, "preflight must fail before any write");
    tx.rollback().await.unwrap();

    // Obtain the canonical content digest of the same text through the
    // storage primitive itself, then roll back the temporary row.
    let mut tx = postgres.pool.begin().await.unwrap();
    let digest_source = RawSnapshotWrite {
        sections: &[],
        body: RawSnapshotBody::Html(quote),
        ..invalid
    };
    let digest = insert_raw_snapshot_in_tx(&mut tx, &digest_source)
        .await
        .unwrap()
        .content_hash;
    tx.rollback().await.unwrap();
    let valid_sections = [RawSectionWrite {
        content_hash: &digest,
        ..invalid_sections[0]
    }];
    let valid = RawSnapshotWrite {
        sections: &valid_sections,
        body: RawSnapshotBody::Html(html),
        ..digest_source
    };
    let mut tx = postgres.pool.begin().await.unwrap();
    let rolled_back = insert_raw_snapshot_in_tx(&mut tx, &valid).await.unwrap();
    tx.rollback().await.unwrap();
    let pages: i64 = sqlx::query_scalar("SELECT count(*) FROM raw.pages WHERE id = $1")
        .bind(rolled_back.page_id)
        .fetch_one(&postgres.pool)
        .await
        .unwrap();
    assert_eq!(pages, 0);
    let mut tx = postgres.pool.begin().await.unwrap();
    let committed = insert_raw_snapshot_in_tx(&mut tx, &valid).await.unwrap();
    tx.commit().await.unwrap();
    let actual: String = sqlx::query_scalar("SELECT raw_html FROM raw.pages WHERE id = $1")
        .bind(committed.page_id)
        .fetch_one(&postgres.pool)
        .await
        .unwrap();
    assert_eq!(actual, html);
    assert_eq!(committed.section_ids.len(), 1);
    let section_text: String =
        sqlx::query_scalar("SELECT content_md FROM raw.sections WHERE id = $1")
            .bind(committed.section_ids[0])
            .fetch_one(&postgres.pool)
            .await
            .unwrap();
    assert_eq!(section_text, quote);
    let registered: i64 = sqlx::query_scalar("SELECT count(*) FROM kb.sources WHERE source_key = $1")
        .bind(url)
        .fetch_one(&postgres.pool)
        .await
        .unwrap();
    assert_eq!(registered, 0, "raw persistence must not mint source authority");
    eprintln!("CI_PG_RAW_SNAPSHOT_TRANSACTION_BOUNDARY=PASS");
    pg_v3_native_exact_review_request(&postgres,live.as_ref()).await;
    eprintln!("CI_PG_V3_POSTGRES_E2E=PASS");
}

#[cfg(unix)]
async fn pg_v3_native_exact_review_request(pg: &PostgresHarness, live:Option<&AuthorizedEditorialAcceptance>) {
    use operation_protocol::{
        operation_dag_parent_workflow_id_v2, owner_content_hash, AdmittedArtifactV1,
        ArtifactBinding, ContractCatalog, ExecutionPlan, ExternalArtifact, Operation,
        OperationDagReceiptV1, OperationDagRunV6, OperationNode, OwnerCommandWireV1,
        PinnedOwnerRouteV1, PlanHash, RunScope, OPERATION_DAG_PARENT_QUEUE_V2,
        OPERATION_DAG_PARENT_TYPE_V2, OPERATION_DAG_RUN_SCHEMA_REVISION_V6, PLAN_SCHEMA_REVISION,
    };
    use std::{collections::{BTreeMap,BTreeSet},io::Write,os::unix::fs::{DirBuilderExt,OpenOptionsExt}};
    use temporalio_client::WorkflowDescribeOptions;
    use temporalio_common::data_converters::{PayloadConverter,RawValue};
    use truth_domain::{
        operation_owner_schema_json::pg_truth_review_write_schemas,
        review_decisions::{TruthReviewRequestInputV1,TruthReviewTaskIdentityV1,
            TruthReviewerDecisionInputV1,TruthHumanReviewDecisionV1,TruthReviewRecordedV1,
            TruthReviewRecordingV1,TruthReviewQueueStateV1},
        review_write_contract::{RequestTruthReviewV1,SubmitTruthReviewV1},
    };

    for migration in [
        include_str!("../../../../../db/migrations/20261125_0017_qdrant_mixed_owner_v2.sql"),
        include_str!("../../../../../db/migrations/20261125_0018_pg_generic_owner_v1.sql"),
        include_str!("../../../../../db/migrations/20261125_0019_qdrant_generic_owner_v3.sql"),
        include_str!("../../../../../db/migrations/20261125_0020_operation_dag_run_governance_v1.sql"),
        include_str!("../../../../../db/migrations/20261125_0021_pg_vector_projection_v1.sql"),
        include_str!("../../../../../db/migrations/20261125_0022_pg_owner_v2_admission.sql"),
        include_str!("../../../../../db/migrations/20261127_0002_operation_dag_external_source_attestation_v1.sql"),
        include_str!("../../../../../db/migrations/20261127_0003_operation_dag_one_step_request_grants_v1.sql"),
        include_str!("../../../../../db/migrations/20261203_0006_editorial_generation_at_most_once.sql"),
        include_str!("../../../../../db/migrations/20261203_0013_native_truth_review_request_receipt.sql"),
        include_str!("../../../../../db/migrations/20261204_0002_native_truth_review_submit_receipt.sql"),
        include_str!("../../../../../db/migrations/20261203_0001_truth_source_policy_confirmation.sql"),
        include_str!("../../../../../db/migrations/20261204_0004_verified_truth_commit_snapshot.sql"),
        include_str!("../../../../../db/migrations/20261204_0005_native_verified_truth_commit_receipt.sql"),
        include_str!("../../../../../db/migrations/20261204_0006_verified_support_read_scope.sql"),
        include_str!("../../../../../db/migrations/20261204_0009_native_verified_support_reader.sql"),
        include_str!("../../../../../db/migrations/20261203_0007_editorial_generation_native_read.sql"),
        include_str!("../../../../../db/migrations/20261203_0008_editorial_evidence_observation.sql"),
        include_str!("../../../../../db/migrations/20261203_0009_editorial_generation_evidence_issuance.sql"),
    ] {
        sqlx::raw_sql(migration).execute(&pg.pool).await.unwrap();
    }
    let (existing_effect_pool, _) = pg_v3_unprivileged_effect_identity(pg).await;
    let submit_execute: bool = sqlx::query_scalar(
        "SELECT has_function_privilege(current_user,
          'pipeline.execute_truth_review_submit_v1(uuid,text,text,text,bytea,bytea,bytea)',
          'EXECUTE')",
    )
    .fetch_one(&existing_effect_pool)
    .await
    .unwrap();
    assert!(
        !submit_execute,
        "existing PG effect role must not acquire reviewer authority"
    );
    let fixture=pg_v3_seed_review_fixture(&pg.pool).await;
    let tenant=&fixture.command.scope.tenant_id;
    let context=&fixture.command.context_key;
    let marker=Uuid::new_v4().simple().to_string();
    let business=format!("rr_business_{marker}");
    let governance=format!("rr_governance_{marker}");
    let owner=format!("rr_owner_{marker}");
    let submit_owner=format!("rs_owner_{marker}");
    let commit_owner=format!("vc_owner_{marker}");
    let commit_reader=format!("vc_reader_{marker}");
    let support_reader=format!("vs_reader_{marker}");
    let curator=format!("vc_curator_{marker}");
    let approver=format!("rs_approver_{marker}");
    let issuer=format!("rs_issuer_{marker}");
    let starter=format!("rs_starter_{marker}");
    let password="disposable_exact_review_request";
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE ROLE {business} LOGIN NOINHERIT PASSWORD '{password}';
         CREATE ROLE {governance} LOGIN NOINHERIT PASSWORD '{password}';
         CREATE ROLE {owner} LOGIN NOINHERIT PASSWORD '{password}';
         CREATE ROLE {submit_owner} LOGIN NOINHERIT PASSWORD '{password}';
         CREATE ROLE {commit_owner} LOGIN NOINHERIT PASSWORD '{password}';
         CREATE ROLE {commit_reader} LOGIN NOINHERIT PASSWORD '{password}';
         CREATE ROLE {support_reader} LOGIN NOINHERIT PASSWORD '{password}';
         CREATE ROLE {curator} LOGIN NOINHERIT PASSWORD '{password}';
         CREATE ROLE {approver} LOGIN NOINHERIT PASSWORD '{password}';
         CREATE ROLE {issuer} LOGIN NOINHERIT PASSWORD '{password}';
         CREATE ROLE {starter} LOGIN NOINHERIT PASSWORD '{password}';
         GRANT USAGE ON SCHEMA pipeline TO {business},{governance},{owner},{submit_owner},{approver},{issuer},{starter},{commit_owner},{commit_reader},{curator},{support_reader};
         GRANT EXECUTE ON FUNCTION pipeline.read_verified_support_for_run_v1(
            uuid,text,text,text,text,text,text,text,text,bytea,bytea) TO {support_reader};
         GRANT USAGE ON SCHEMA raw,extracted,verified,kb,system TO {commit_owner};
         GRANT SELECT ON raw.pages,raw.sections,extracted.rule_candidates,verified.rule_instances,
           verified.rule_instance_profiles,kb.qdrant_points,system.sync_outbox,
           system.verified_rule_projection_heads TO {commit_owner};
         GRANT UPDATE(epistemic_status,updated_at) ON extracted.rule_candidates TO {commit_owner};
         GRANT INSERT,UPDATE ON verified.rule_instances,system.verified_rule_projection_heads TO {commit_owner};
         GRANT INSERT ON verified.rule_instance_profiles,system.sync_outbox TO {commit_owner};
         GRANT DELETE ON kb.qdrant_points TO {commit_owner};
         GRANT EXECUTE ON FUNCTION pipeline.assert_verified_truth_commit_writer_v1(),
           pipeline.prepare_verified_truth_commit_v1(uuid,text,text,text,text,text,bytea,bytea),
           pipeline.finish_verified_truth_commit_v1(uuid,text,bytea),
           pipeline.reconcile_verified_truth_commit_reviews_v1(text,text),
           pipeline.lock_verified_truth_commit_profile_v1(text,text) TO {commit_owner};
         GRANT EXECUTE ON FUNCTION pipeline.read_verified_truth_commit_snapshot_v1(text,text)
           TO {commit_owner},{commit_reader};
         GRANT EXECUTE ON FUNCTION pipeline.confirm_truth_source_policy_v1(text,text,text,text),
           pipeline.revoke_truth_source_policy_v1(text,text,uuid) TO {curator};
         GRANT INSERT ON pipeline.operation_dag_one_step_request_approvals_v1 TO {approver};
         GRANT SELECT ON pipeline.operation_dag_one_step_request_approvals_v1,
           pipeline.operation_dag_one_step_principal_policies_v1 TO {issuer};
         GRANT INSERT,SELECT ON pipeline.operation_dag_one_step_request_grants_v1 TO {issuer};
         GRANT SELECT ON pipeline.operation_dag_one_step_request_grants_v1 TO {starter};
         GRANT EXECUTE ON FUNCTION pipeline.one_step_limits_valid_v1(jsonb) TO {approver},{issuer};
         GRANT EXECUTE ON FUNCTION pipeline.one_step_expected_valid_v1(jsonb,text) TO {approver},{issuer};
         GRANT EXECUTE ON FUNCTION pipeline.reserve_operation_dag_one_step_request_v1(uuid,uuid,text,text,text,text,text,uuid) TO {starter};
         GRANT EXECUTE ON FUNCTION pipeline.mark_operation_dag_one_step_start_unknown_v1(uuid,uuid) TO {starter};
         GRANT EXECUTE ON FUNCTION pipeline.confirm_operation_dag_one_step_start_v1(uuid,uuid,text,text) TO {starter};
         GRANT EXECUTE ON FUNCTION pipeline.execute_truth_review_submit_v1(uuid,text,text,text,bytea,bytea,bytea) TO {submit_owner};
         GRANT INSERT ON pipeline.operation_dag_business_runs_v1 TO {business};
         GRANT INSERT ON pipeline.operation_dag_run_governance_v2 TO {governance};
         GRANT SELECT ON pipeline.operation_dag_business_runs_v1 TO {governance};
         GRANT EXECUTE ON FUNCTION pipeline.execute_truth_review_request_v1(
            uuid,text,text,text,text,text,bytea,bytea) TO {owner};"
    ))).execute(&pg.pool).await.unwrap();
    for role in [&business,&governance,&owner,&submit_owner,&approver,&issuer,&starter,&commit_owner,&commit_reader,&curator,&support_reader] {
        sqlx::query("INSERT INTO pipeline.tenant_role_ownership(role_name,tenant_id) VALUES ($1::name,$2)")
            .bind(role).bind(tenant).execute(&pg.pool).await.unwrap();
    }
    let dsn=|role:&str|pg.database_url.replacen("postgres://postgres:postgres_password@",
        &format!("postgres://{role}:{password}@"),1);
    let business_pool=sqlx::PgPool::connect(&dsn(&business)).await.unwrap();
    let governance_pool=sqlx::PgPool::connect(&dsn(&governance)).await.unwrap();
    let owner_dsn=dsn(&owner);
    let owner_pool=sqlx::PgPool::connect(&owner_dsn).await.unwrap();
    let submit_dsn=dsn(&submit_owner);
    let submit_pool=sqlx::PgPool::connect(&submit_dsn).await.unwrap();
    let commit_dsn=dsn(&commit_owner);
    let commit_pool=sqlx::PgPool::connect(&commit_dsn).await.unwrap();
    let reader_dsn=dsn(&commit_reader);
    let commit_reader_pool=sqlx::PgPool::connect(&reader_dsn).await.unwrap();
    let support_dsn=dsn(&support_reader);
    let support_pool=sqlx::PgPool::connect(&support_dsn).await.unwrap();
    assert!(sqlx::query("SELECT * FROM verified.rule_instances").fetch_all(&support_pool).await.is_err());
    assert!(sqlx::query("SELECT * FROM raw.sections").fetch_all(&support_pool).await.is_err());
    let curator_pool=sqlx::PgPool::connect(&dsn(&curator)).await.unwrap();
    let approver_pool=sqlx::PgPool::connect(&dsn(&approver)).await.unwrap();
    let issuer_pool=sqlx::PgPool::connect(&dsn(&issuer)).await.unwrap();
    let starter_pool=sqlx::PgPool::connect(&dsn(&starter)).await.unwrap();
    assert!(sqlx::query("SELECT * FROM pipeline.truth_review_submit_receipts_v1")
        .fetch_all(&submit_pool).await.is_err());
    assert!(sqlx::query("SELECT * FROM site.seo_hitl_tasks").fetch_all(&owner_pool).await.is_err());
    assert!(sqlx::query("SELECT * FROM pipeline.truth_review_request_receipts_v1")
        .fetch_all(&owner_pool).await.is_err());
    let (_effect_pool,effect_url)=pg_v3_unprivileged_effect_identity(pg).await;

    let build=env::var("GITHUB_SHA").expect("exact-source CI binary");
    assert_eq!(env::var("ALEGRIA_CI_ROOT_CATALOG_INSTALL_OK").as_deref(),Ok("true"));
    let worker_bin=pg_v3_effect_worker_binary();
    let parent_bin=PathBuf::from(env::var_os("INTEGRATION_EFFECT_DAG_WORKER_BIN").unwrap());
    let export=Command::new(&worker_bin).arg("--export-truth-review-request-catalog")
        .env("WORKER_BUILD_ID",&build).output().unwrap();
    assert!(export.status.success(),"exact review catalog export failed");
    let document:serde_json::Value=serde_json::from_slice(&export.stdout).unwrap();
    let entries=document["entries"].as_array().unwrap();
    assert_eq!(entries.len(),1);
    let contract=RequestTruthReviewV1::contract();
    assert_eq!(entries[0]["contract"],serde_json::to_value(&contract).unwrap());
    let schemas=pg_truth_review_write_schemas().unwrap();
    assert_eq!(entries[0]["owner_schema"],serde_json::to_value(&schemas[&contract.reference]).unwrap());
    let route:PinnedOwnerRouteV1=serde_json::from_value(entries[0]["route"].clone()).unwrap();
    assert_eq!(route.build_id,build);
    let submit_export=Command::new(&worker_bin).arg("--export-truth-review-submit-catalog")
        .env("WORKER_BUILD_ID",&build).output().unwrap();
    assert!(submit_export.status.success(),"exact review submit catalog export failed");
    let submit_document:serde_json::Value=serde_json::from_slice(&submit_export.stdout).unwrap();
    let submit_entry=&submit_document["entries"][0];
    let submit_contract=SubmitTruthReviewV1::contract();
    assert_eq!(submit_entry["contract"],serde_json::to_value(&submit_contract).unwrap());
    assert_eq!(submit_entry["owner_schema"],serde_json::to_value(&schemas[&submit_contract.reference]).unwrap());
    let submit_route:PinnedOwnerRouteV1=serde_json::from_value(submit_entry["route"].clone()).unwrap();
    assert_eq!(submit_route.build_id,build);
    use truth_domain::verified_commit_contract::{
        CommitVerifiedTruthV1,VerifiedTruthCommitInputV1,VerifiedTruthCommitReceiptV1,
    };
    let commit_export=Command::new(&worker_bin).arg("--export-verified-truth-commit-catalog")
        .env("WORKER_BUILD_ID",&build).output().unwrap();
    assert!(commit_export.status.success(),"Verified Truth catalog export failed");
    let commit_document:serde_json::Value=serde_json::from_slice(&commit_export.stdout).unwrap();
    let commit_entry=&commit_document["entries"][0];
    let commit_contract=CommitVerifiedTruthV1::contract();
    assert_eq!(commit_entry["contract"],serde_json::to_value(&commit_contract).unwrap());
    assert_eq!(commit_entry["owner_schema"],serde_json::to_value(
        truth_domain::operation_owner_schema_json::pg_verified_truth_commit_schema().unwrap()).unwrap());
    let commit_route:PinnedOwnerRouteV1=serde_json::from_value(commit_entry["route"].clone()).unwrap();
    use truth_domain::verified_support_contract::{
        LoadVerifiedRules,VerifiedSupportScopeV1,VerifiedSupportResultV1,
    };
    let support_export=Command::new(&worker_bin).arg("--export-verified-support-catalog")
        .env("WORKER_BUILD_ID",&build).output().unwrap();
    assert!(support_export.status.success(),"Verified support catalog export failed");
    let support_document:serde_json::Value=serde_json::from_slice(&support_export.stdout).unwrap();
    let support_entry=&support_document["entries"][0];
    let support_contract=LoadVerifiedRules::contract();
    assert_eq!(support_entry["contract"],serde_json::to_value(&support_contract).unwrap());
    let support_route:PinnedOwnerRouteV1=serde_json::from_value(support_entry["route"].clone()).unwrap();
    let editorial_bin=PathBuf::from(env::var_os("INTEGRATION_EDITORIAL_PROVIDER_OWNER_BIN")
        .expect("exact-source editorial provider owner binary"));
    let editorial_export=Command::new(&editorial_bin).arg("--export-trusted-catalog-v3")
        .env("WORKER_BUILD_ID",&build).output().unwrap();
    assert!(editorial_export.status.success(),"native Editorial catalog export failed");
    let editorial_document:serde_json::Value=serde_json::from_slice(&editorial_export.stdout).unwrap();
    let editorial_entries=editorial_document["entries"].as_array().unwrap();
    assert_eq!(editorial_entries.len(),1);
    let editorial_entry=&editorial_entries[0];
    let editorial_contract=editorial_core::editorial_effect_contracts::GenerateEditorialDraft::contract();
    assert_eq!(editorial_entry["contract"],serde_json::to_value(&editorial_contract).unwrap());
    assert_eq!(editorial_entry["owner_schema"],serde_json::to_value(
        &editorial_core::operation_owner_schema_json::editorial_effect_owner_schemas().unwrap()
            [&editorial_contract.reference]).unwrap());
    let editorial_route:PinnedOwnerRouteV1=serde_json::from_value(editorial_entry["route"].clone()).unwrap();
    assert_eq!(editorial_route.build_id,build);
    let mut combined=document;
    combined["entries"].as_array_mut().unwrap().push(editorial_entry.clone());
    combined["entries"].as_array_mut().unwrap().push(submit_entry.clone());
    combined["entries"].as_array_mut().unwrap().push(commit_entry.clone());
    combined["entries"].as_array_mut().unwrap().push(support_entry.clone());
    struct Files {catalog:PathBuf,source:PathBuf,dsn:PathBuf,submit_dsn:PathBuf,commit_dsn:PathBuf,reader_dsn:PathBuf,support_dsn:PathBuf,history:PathBuf,private_dir:PathBuf}
    impl Drop for Files {
        fn drop(&mut self) {
            let _=Command::new("sudo").args(["rm","-f","--"]).arg(&self.catalog).status();
            for path in [&self.source,&self.dsn,&self.submit_dsn,&self.commit_dsn,&self.reader_dsn,&self.support_dsn,&self.history] { let _=fs::remove_file(path); }
            let _=fs::remove_dir(&self.private_dir);
        }
    }
    // The production reader validates EVERY ancestor, so /tmp is not a
    // valid secret location even when its immediate child has mode 0700.
    let private_dir=PathBuf::from(env::var_os("HOME").expect("runner home"))
        .join(format!(".ci-review-request-{marker}"));
    fs::DirBuilder::new().mode(0o700).create(&private_dir).unwrap();
    let files=Files {
        catalog:PathBuf::from(format!("/etc/alegria/ci-review-request-{marker}.json")),
        source:env::temp_dir().join(format!("ci-review-request-{marker}.json")),
        dsn:private_dir.join("owner.dsn"),
        submit_dsn:private_dir.join("submit.dsn"),
        commit_dsn:private_dir.join("commit.dsn"),
        reader_dsn:private_dir.join("reader.dsn"),
        support_dsn:private_dir.join("support.dsn"),
        private_dir,
        history:env::temp_dir().join(format!("ci-review-request-{marker}.history")),
    };
    fs::write(&files.source,serde_json::to_vec(&combined).unwrap()).unwrap();
    assert!(Command::new("sudo").args(["install","-o","root","-g","root","-m","0644"])
        .arg(&files.source).arg(&files.catalog).status().unwrap().success());
    fs::OpenOptions::new().create_new(true).write(true).mode(0o600).open(&files.dsn)
        .unwrap().write_all(owner_dsn.as_bytes()).unwrap();
    fs::OpenOptions::new().create_new(true).write(true).mode(0o600).open(&files.submit_dsn)
        .unwrap().write_all(submit_dsn.as_bytes()).unwrap();
    fs::OpenOptions::new().create_new(true).write(true).mode(0o600).open(&files.commit_dsn)
        .unwrap().write_all(commit_dsn.as_bytes()).unwrap();
    fs::OpenOptions::new().create_new(true).write(true).mode(0o600).open(&files.reader_dsn)
        .unwrap().write_all(reader_dsn.as_bytes()).unwrap();
    fs::OpenOptions::new().create_new(true).write(true).mode(0o600).open(&files.support_dsn)
        .unwrap().write_all(support_dsn.as_bytes()).unwrap();
    let temporal=TemporalHarness::start().await.unwrap();
    let mut parent_worker=ChildGuard {child:Command::new(&parent_bin)
        .env("ALLOW_OPERATION_DAG_V2_WITH_OWNER_VALIDATION","true")
        .env("TEMPORAL_ORCHESTRATOR_TASK_QUEUE",OPERATION_DAG_PARENT_QUEUE_V2)
        .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH",&files.catalog)
        .env("WORKER_BUILD_ID",&build).env("TEMPORAL_URL",&temporal.temporal_url)
        .env("TEMPORAL_NAMESPACE",&temporal.namespace).env_remove("DATABASE_URL").spawn().unwrap()};
    let mut owner_worker=ChildGuard {child:Command::new(&worker_bin)
        .env("ALEGRIA_ENABLE_PG_EFFECT_V3","true").env("ALEGRIA_ENABLE_PG_OWNER_V1","true")
        .env("PG_EFFECT_WORKER_DATABASE_URL",&effect_url)
        .env("PG_TRUTH_REVIEW_REQUEST_DATABASE_URL_FILE",&files.dsn)
        .env("PG_TRUTH_REVIEW_SUBMIT_DATABASE_URL_FILE",&files.submit_dsn)
        .env("PG_VERIFIED_TRUTH_COMMIT_DATABASE_URL_FILE",&files.commit_dsn)
        .env("PG_VERIFIED_SUPPORT_READER_DATABASE_URL_FILE",&files.support_dsn)
        .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH",&files.catalog)
        .env("WORKER_BUILD_ID",&build).env("TEMPORAL_URL",&temporal.temporal_url)
        .env("TEMPORAL_NAMESPACE",&temporal.namespace).env_remove("DATABASE_URL").spawn().unwrap()};
    let client=connect_client(&temporal.temporal_url,format!("ci-review-request-{marker}"),&temporal.namespace)
        .await.unwrap();

    // Structural compilation uses the same exported and installed owner
    // routes as the successful runs. Malformed DTOs never reach SQL.
    {
        use operation_protocol::{compile_unadmitted_inline_recipe,InlinePureRecipe,InlinePureRecipeStep,InlinePureSource,TrustedRouteCatalog};
        let mut refusal_routes=TrustedRouteCatalog::default();
        for entry in combined["entries"].as_array().unwrap() {
            let contract:operation_protocol::OperationContract=serde_json::from_value(entry["contract"].clone()).unwrap();
            let route:PinnedOwnerRouteV1=serde_json::from_value(entry["route"].clone()).unwrap();
            refusal_routes.register(contract,route).unwrap();
        }
        for (contract,code) in [
            (&contract,"truth.review.invalid_input"),
            (&submit_contract,"truth.review.invalid_input"),
            (&commit_contract,"truth.verified_commit.invalid_input"),
            (&support_contract,"knowledge.wire_invalid"),
        ] {
            let id=Uuid::new_v4();
            let recipe=InlinePureRecipe{steps:vec![InlinePureRecipeStep{
                id:"one_step".into(),operation:contract.reference.clone(),
                inputs:contract.inputs.keys().map(|port|(port.clone(),InlinePureSource::Literal{payload:b"{}".to_vec()})).collect(),
                after:BTreeSet::new(),
            }]};
            let (run,_)=compile_unadmitted_inline_recipe(&refusal_routes,tenant,&id.to_string(),&recipe).unwrap();
            let parent_id=operation_dag_parent_workflow_id_v2(&id.to_string());
            sqlx::query("INSERT INTO pipeline.operation_dag_business_runs_v1
                (run_id,tenant_id,context_key,plan_hash,parent_workflow_id,expires_at)
                VALUES($1,$2,$3,$4,$5,clock_timestamp()+interval '3 minutes')")
                .bind(id).bind(tenant).bind(context).bind(run.plan.hash.as_str()).bind(&parent_id)
                .execute(&business_pool).await.unwrap();
            let parent=client.start_workflow(UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
                RawValue::from_value(&run,&PayloadConverter::serde_json()),
                WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2,&parent_id).build()).await.unwrap();
            let parent_run=parent.describe(WorkflowDescribeOptions::builder().build()).await.unwrap().run_id().to_owned();
            let bytes=serde_json::to_vec(&run).unwrap();
            sqlx::query("INSERT INTO pipeline.operation_dag_run_governance_v2
                (canonical_run_id,tenant_id,context_key,parent_workflow_id,parent_workflow_run_id,
                 parent_workflow_type,parent_task_queue,plan_hash,parent_start_sha256,expires_at)
                VALUES($1,$2,$3,$4,$5,$6,$7,$8,encode(public.digest($9,'sha256'),'hex'),
                       clock_timestamp()+interval '3 minutes')")
                .bind(id).bind(tenant).bind(context).bind(&parent_id).bind(&parent_run)
                .bind(OPERATION_DAG_PARENT_TYPE_V2).bind(OPERATION_DAG_PARENT_QUEUE_V2)
                .bind(run.plan.hash.as_str()).bind(&bytes).execute(&governance_pool).await.unwrap();
            assert!(timeout(Duration::from_secs(90),parent.get_result(WorkflowGetResultOptions::default()))
                .await.unwrap().is_err());
            verify_truth_pg_validation(&client,&run,&parent_run,Some(code),&worker_bin,&files.history).await;
        }
    }

    let run_id=Uuid::new_v4();
    let scope=RunScope {tenant_id:tenant.clone(),run_id:run_id.to_string()};
    let parent_id=operation_dag_parent_workflow_id_v2(&scope.run_id);
    let input=TruthReviewRequestInputV1 {
        context_key:context.clone(),candidate_id:fixture.candidate_id.clone(),
        source_snapshot_hash:"pg-v3-immutable-source".into(),
    };
    let source_bytes=serde_json::to_vec(&input).unwrap();
    let mut catalog=ContractCatalog::default();
    catalog.register_contract(contract.clone()).unwrap();
    let source=ExternalArtifact {
        schema:contract.inputs[&"case".into()].clone(),scope:scope.clone(),
        provenance:"ci:independent-existing-review-candidate".into(),
    };
    let plan=ExecutionPlan {
        schema_revision:PLAN_SCHEMA_REVISION,scope:scope.clone(),
        allowed_effects:contract.effects.clone(),
        external_artifacts:BTreeMap::from([("source".into(),source.clone())]),
        pinned_contracts:Vec::new(),
        nodes:vec![OperationNode{
            instance:"one_step".into(),operation:contract.reference.clone(),
            inputs:BTreeMap::from([("case".into(),ArtifactBinding::External{artifact:"source".into()})]),
            outputs:BTreeMap::from([("task".into(),"result".into())]),
            after:BTreeSet::new(),permitted_effects:contract.effects.clone(),
        }],hash:PlanHash(String::new()),
    }.seal(&catalog).unwrap();
    let run=OperationDagRunV6 {
        schema_revision:OPERATION_DAG_RUN_SCHEMA_REVISION_V6,plan,
        admitted:BTreeMap::from([("source".into(),AdmittedArtifactV1{
            schema:source.schema,scope:scope.clone(),provenance:source.provenance,
            payload:source_bytes.clone(),
        })]),
        owner_commands:BTreeMap::from([("one_step".into(),OwnerCommandWireV1{
            operation:contract.reference.clone(),owner:contract.owner.clone(),
            contract_hash:contract.fingerprint().unwrap(),command_bytes:b"{}".to_vec(),
        })]),pinned_routes:vec![route],
    };
    sqlx::query("INSERT INTO pipeline.operation_dag_business_runs_v1
        (run_id,tenant_id,context_key,plan_hash,parent_workflow_id,expires_at)
        VALUES($1,$2,$3,$4,$5,clock_timestamp()+interval '3 minutes')")
        .bind(run_id).bind(tenant).bind(context).bind(run.plan.hash.as_str()).bind(&parent_id)
        .execute(&business_pool).await.unwrap();
    let parent=client.start_workflow(UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
        RawValue::from_value(&run,&PayloadConverter::serde_json()),
        WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2,&parent_id).build())
        .await.unwrap();
    let parent_run=parent.describe(WorkflowDescribeOptions::builder().build())
        .await.unwrap().run_id().to_owned();
    let events=parent.fetch_history(WorkflowFetchHistoryOptions::builder().build()).into_events().await.unwrap();
    let start=events.iter().find_map(|e|match &e.attributes {
        Some(Attributes::WorkflowExecutionStartedEventAttributes(a))=>Some(a),_=>None,
    }).unwrap();
    let payloads=&start.input.as_ref().unwrap().payloads;
    assert_eq!(payloads.len(),1);
    let parent_bytes=&payloads[0].data;
    assert_eq!(*parent_bytes,serde_json::to_vec(&run).unwrap());
    let sha:String=sqlx::query_scalar("SELECT encode(public.digest($1::bytea,'sha256'),'hex')")
        .bind(parent_bytes).fetch_one(&pg.pool).await.unwrap();
    sqlx::query("INSERT INTO pipeline.operation_dag_run_governance_v2
        (canonical_run_id,tenant_id,context_key,parent_workflow_id,parent_workflow_run_id,
         parent_workflow_type,parent_task_queue,plan_hash,parent_start_sha256,expires_at)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,clock_timestamp()+interval '3 minutes')")
        .bind(run_id).bind(tenant).bind(context).bind(&parent_id).bind(&parent_run)
        .bind(OPERATION_DAG_PARENT_TYPE_V2).bind(OPERATION_DAG_PARENT_QUEUE_V2)
        .bind(run.plan.hash.as_str()).bind(&sha).execute(&governance_pool).await.unwrap();
    // Observe real child process termination, not a sleep-based readiness
    // check. A startup refusal must fail the test immediately with its exit
    // status; the worker's inherited stderr retains the actual reason.
    let result=timeout(Duration::from_secs(90),async {
        let result=parent.get_result(WorkflowGetResultOptions::default());
        tokio::pin!(result);
        let mut monitor=tokio::time::interval(Duration::from_millis(100));
        loop {
            tokio::select! {
                result=&mut result=>break result.expect("native exact review request failed"),
                _=monitor.tick()=>{
                    if let Some(status)=parent_worker.child.try_wait().unwrap() {
                        panic!("native Review parent exited: {status}");
                    }
                    if let Some(status)=owner_worker.child.try_wait().unwrap() {
                        panic!("native Review owner exited: {status}; inspect inherited worker stderr");
                    }
                }
            }
        }
    }).await.expect("native exact review request timeout");
    let receipt:OperationDagReceiptV1=result.to_value(&PayloadConverter::serde_json());
    assert_eq!(receipt.order,vec!["one_step".into()]);
    let output=&receipt.artifacts[&"result".into()];
    assert_eq!(output.schema,contract.outputs[&"task".into()]);
    assert_eq!(output.scope,scope);
    let task:TruthReviewTaskIdentityV1=serde_json::from_slice(&output.payload).unwrap();
    assert_eq!(task.context_key,*context);
    assert_eq!(task.candidate_id,fixture.candidate_id);
    assert_eq!(task,postgres_store::sqlx_hitl_adapter::read_truth_review_identity(&pg.pool,&task.task_key).await.unwrap());
    let owner_result=&receipt.owner_results[&"one_step".into()];
    let evidence=&receipt.produced_evidence[&"result".into()];
    let wire_receipt:serde_json::Value=serde_json::from_slice(&owner_result.receipt_bytes).unwrap();
    assert_eq!(wire_receipt["task_payload_hash"],owner_content_hash(&output.payload));
    let (receipt_id,child_run):(Uuid,String)=sqlx::query_as(
        "SELECT receipt_id,child_run FROM pipeline.truth_review_request_receipts_v1 WHERE run_id=$1")
        .bind(run_id).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(wire_receipt["receipt_id"],receipt_id.to_string());
    type Stored=(Uuid,String,String,String,String,String);
    let replay=|bytes:Vec<u8>|sqlx::query_as::<_,Stored>(
        "SELECT * FROM pipeline.execute_truth_review_request_v1($1,$2,$3,$4,$5,$6,$7,$8)")
        .bind(run_id).bind("one_step").bind(tenant.clone()).bind(parent_run.clone())
        .bind(child_run.clone()).bind(owner_result.dispatch_execution_key.clone())
        .bind(parent_bytes.clone()).bind(bytes);
    let stored=replay(source_bytes.clone()).fetch_one(&owner_pool).await.unwrap();
    assert_eq!(stored.0,receipt_id);
    assert_eq!(stored.1,task.task_key);
    assert_eq!(stored.5,task.claim_digest);
    assert!(replay(b"{}".to_vec()).fetch_one(&owner_pool).await.is_err());
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM pipeline.truth_review_request_receipts_v1 WHERE run_id=$1")
        .bind(run_id).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(count,1);
    let child=client.get_workflow_handle::<UntypedWorkflow>(evidence.child_workflow_id.clone());
    let history=child.fetch_history(WorkflowFetchHistoryOptions::builder().build()).to_json().await.unwrap();
    assert_eq!(scheduled_temporal_activities(&history),vec!["execute_truth_review_request_owner_v1".to_string()]);
    fs::write(&files.history,history).unwrap();
    let replay=Command::new(&worker_bin).arg("--replay-owner-history").arg(&files.history)
        .env_remove("PG_TRUTH_REVIEW_REQUEST_DATABASE_URL_FILE").env_remove("PG_EFFECT_WORKER_DATABASE_URL")
        .env("TEMPORAL_URL","http://127.0.0.1:1").output().unwrap();
    assert!(replay.status.success(),"native request SDK replay failed: {}",String::from_utf8_lossy(&replay.stderr));
    assert!(String::from_utf8_lossy(&replay.stdout).contains("CI_TEMPORAL_PG_OWNER_REPLAY=PASS"));
    gate_a_pg_child_readback(&client, &contract.reference, &receipt).await;
    gate_a_pg_evidence(&contract.reference, "sql_receipt_readback_and_execution_replay");
    verify_truth_pg_validation(&client,&run,&parent_run,None,&worker_bin,&files.history).await;
    eprintln!("CI_TEMPORAL_PG_EXACT_TRUTH_REVIEW_REQUEST=PASS");

    // A separate one-node run consumes the existing task identity as an
    // external typed input. No request operation or producer edge is present.
    let submit_run_id=Uuid::new_v4();
    let submit_scope=RunScope{tenant_id:tenant.clone(),run_id:submit_run_id.to_string()};
    let submit_parent_id=operation_dag_parent_workflow_id_v2(&submit_scope.run_id);
    let decision=TruthReviewerDecisionInputV1{
        decision:TruthHumanReviewDecisionV1::Approve,
        reason:"Reviewed exact original evidence".into(),
    };
    let task_bytes=serde_json::to_vec(&task).unwrap();
    let decision_bytes=serde_json::to_vec(&decision).unwrap();
    let mut submit_catalog=ContractCatalog::default();
    submit_catalog.register_contract(submit_contract.clone()).unwrap();
    let mut external=BTreeMap::new();
    let mut admitted=BTreeMap::new();
    for (name,bytes) in [("task",task_bytes.clone()),("decision",decision_bytes.clone())] {
        let artifact=ExternalArtifact{
            schema:submit_contract.inputs[&name.into()].clone(),scope:submit_scope.clone(),
            provenance:format!("ci:independent-review-{name}"),
        };
        external.insert(name.into(),artifact.clone());
        admitted.insert(name.into(),AdmittedArtifactV1{
            schema:artifact.schema,scope:artifact.scope,provenance:artifact.provenance,payload:bytes,
        });
    }
    let submit_plan=ExecutionPlan{
        schema_revision:PLAN_SCHEMA_REVISION,scope:submit_scope.clone(),
        allowed_effects:submit_contract.effects.clone(),external_artifacts:external,
        pinned_contracts:Vec::new(),
        nodes:vec![OperationNode{
            instance:"one_step".into(),operation:submit_contract.reference.clone(),
            inputs:BTreeMap::from([
                ("task".into(),ArtifactBinding::External{artifact:"task".into()}),
                ("decision".into(),ArtifactBinding::External{artifact:"decision".into()}),
            ]),
            outputs:BTreeMap::from([("receipt".into(),"vote".into())]),
            after:BTreeSet::new(),permitted_effects:submit_contract.effects.clone(),
        }],hash:PlanHash(String::new()),
    }.seal(&submit_catalog).unwrap();
    let submit_run=OperationDagRunV6{
        schema_revision:OPERATION_DAG_RUN_SCHEMA_REVISION_V6,plan:submit_plan,admitted,
        owner_commands:BTreeMap::from([("one_step".into(),OwnerCommandWireV1{
            operation:submit_contract.reference.clone(),owner:submit_contract.owner.clone(),
            contract_hash:submit_contract.fingerprint().unwrap(),command_bytes:b"{}".to_vec(),
        })]),pinned_routes:vec![submit_route],
    };
    let expected=serde_json::json!({
        "schema_revision":1,"plan_hash":submit_run.plan.hash.as_str(),
        "command_hashes":{"one_step":owner_content_hash(b"{}")},
        "source_payload_hashes":{"task":owner_content_hash(&task_bytes),
            "decision":owner_content_hash(&decision_bytes)},
    });
    let limits=serde_json::json!({
        "max_admitted_source_bytes":65536,"max_effect_dispatches":1,
        "max_provider_requests":0,"max_charge_minor_units":0,"currency_code":"USD",
    });
    let principal="ci-authenticated-reviewer";
    let policy="truth-reviewer-v1";
    for (table,role) in [
        ("pipeline.operation_dag_one_step_principal_policies_v1",&approver),
        ("pipeline.operation_dag_one_step_start_principals_v1",&starter),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO {table}(role_name,context_key,tenant_id,principal_id,policy_id,max_limits)
             VALUES($1::name,$2,$3,$4,$5,$6::jsonb)")))
            .bind(role).bind(context).bind(tenant).bind(principal).bind(policy)
            .bind(limits.to_string()).execute(&pg.pool).await.unwrap();
    }
    sqlx::query("INSERT INTO pipeline.operation_dag_business_runs_v1
        (run_id,tenant_id,context_key,plan_hash,parent_workflow_id,expires_at)
        VALUES($1,$2,$3,$4,$5,clock_timestamp()+interval '8 minutes')")
        .bind(submit_run_id).bind(tenant).bind(context).bind(submit_run.plan.hash.as_str())
        .bind(&submit_parent_id).execute(&business_pool).await.unwrap();
    let authorization=Uuid::new_v4();
    let request=Uuid::new_v4();
    for (table,pool,lifetime) in [
        ("pipeline.operation_dag_one_step_request_approvals_v1",&approver_pool,300_i32),
        ("pipeline.operation_dag_one_step_request_grants_v1",&issuer_pool,240_i32),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO {table}(authorization_event_id,request_id,run_id,tenant_id,
             principal_id,policy_id,context_key,operation_id,operation_revision,parent_workflow_id,
             plan_hash,expected_start,limits,expires_at)
             VALUES($1,$2,$3,$4,$5,$6,$7,'truth.review.submit',1,$8,$9,$10::jsonb,$11::jsonb,
                 clock_timestamp()+make_interval(secs=>$12))")))
            .bind(authorization).bind(request).bind(submit_run_id).bind(tenant)
            .bind(principal).bind(policy).bind(context).bind(&submit_parent_id)
            .bind(submit_run.plan.hash.as_str()).bind(expected.to_string()).bind(limits.to_string())
            .bind(f64::from(lifetime)).execute(pool).await.unwrap();
    }
    let reservation=Uuid::new_v4();
    let reserved:bool=sqlx::query_scalar("SELECT pipeline.reserve_operation_dag_one_step_request_v1($1,$2,$3,$4,$5,$6,$7,$8)")
        .bind(request).bind(submit_run_id).bind(tenant).bind(principal).bind(policy)
        .bind(context).bind(submit_run.plan.hash.as_str()).bind(reservation)
        .fetch_one(&starter_pool).await.unwrap();
    assert!(reserved);
    let unknown:bool=sqlx::query_scalar("SELECT pipeline.mark_operation_dag_one_step_start_unknown_v1($1,$2)")
        .bind(request).bind(reservation).fetch_one(&starter_pool).await.unwrap();
    assert!(unknown);
    let vote_parent=client.start_workflow(UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
        RawValue::from_value(&submit_run,&PayloadConverter::serde_json()),
        WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2,&submit_parent_id).build())
        .await.unwrap();
    let vote_parent_run=vote_parent.describe(WorkflowDescribeOptions::builder().build())
        .await.unwrap().run_id().to_owned();
    let events=vote_parent.fetch_history(WorkflowFetchHistoryOptions::builder().build()).into_events().await.unwrap();
    let start=events.iter().find_map(|e|match &e.attributes {
        Some(Attributes::WorkflowExecutionStartedEventAttributes(a))=>Some(a),_=>None,
    }).unwrap();
    let vote_parent_bytes=&start.input.as_ref().unwrap().payloads[0].data;
    assert_eq!(*vote_parent_bytes,serde_json::to_vec(&submit_run).unwrap());
    let parent_sha:String=sqlx::query_scalar("SELECT encode(public.digest($1::bytea,'sha256'),'hex')")
        .bind(vote_parent_bytes).fetch_one(&pg.pool).await.unwrap();
    sqlx::query("INSERT INTO pipeline.operation_dag_run_governance_v2
        (canonical_run_id,tenant_id,context_key,parent_workflow_id,parent_workflow_run_id,
         parent_workflow_type,parent_task_queue,plan_hash,parent_start_sha256,expires_at)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,clock_timestamp()+interval '3 minutes')")
        .bind(submit_run_id).bind(tenant).bind(context).bind(&submit_parent_id).bind(&vote_parent_run)
        .bind(OPERATION_DAG_PARENT_TYPE_V2).bind(OPERATION_DAG_PARENT_QUEUE_V2)
        .bind(submit_run.plan.hash.as_str()).bind(&parent_sha).execute(&governance_pool).await.unwrap();
    let confirmed:bool=sqlx::query_scalar("SELECT pipeline.confirm_operation_dag_one_step_start_v1($1,$2,$3,$4)")
        .bind(request).bind(reservation).bind(&vote_parent_run).bind(&parent_sha)
        .fetch_one(&starter_pool).await.unwrap();
    assert!(confirmed);
    let vote_result=timeout(Duration::from_secs(90),
        vote_parent.get_result(WorkflowGetResultOptions::default()))
        .await.expect("native exact review submit timeout").expect("native exact review submit failed");
    let vote_receipt:OperationDagReceiptV1=vote_result.to_value(&PayloadConverter::serde_json());
    assert_eq!(vote_receipt.order,vec!["one_step".into()]);
    let vote_output=&vote_receipt.artifacts[&"vote".into()];
    assert_eq!(vote_output.schema,submit_contract.outputs[&"receipt".into()]);
    let recorded:TruthReviewRecordedV1=serde_json::from_slice(&vote_output.payload).unwrap();
    assert_eq!(recorded.task,task);
    assert_eq!(recorded.decision,decision.decision);
    assert_eq!(recorded.queue_state,TruthReviewQueueStateV1::InReview);
    assert_eq!(recorded.recording,TruthReviewRecordingV1::Recorded);
    let vote_owner_result=&vote_receipt.owner_results[&"one_step".into()];
    let (vote_id,vote_child_run,stored_principal):(Uuid,String,String)=sqlx::query_as(
        "SELECT receipt_id,child_run,principal_id FROM pipeline.truth_review_submit_receipts_v1 WHERE run_id=$1")
        .bind(submit_run_id).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(stored_principal,principal);
    let vote_wire:serde_json::Value=serde_json::from_slice(&vote_owner_result.receipt_bytes).unwrap();
    assert_eq!(vote_wire["receipt_id"],vote_id.to_string());
    assert_eq!(vote_wire["review_payload_hash"],owner_content_hash(&vote_output.payload));
    let replay_vote=|bytes:Vec<u8>|sqlx::query_scalar::<_,Uuid>(
        "SELECT receipt_id FROM pipeline.execute_truth_review_submit_v1($1,$2,$3,$4,$5,$6,$7)")
        .bind(submit_run_id).bind(vote_parent_run.clone()).bind(vote_child_run.clone())
        .bind(vote_owner_result.dispatch_execution_key.clone()).bind(vote_parent_bytes.clone())
        .bind(task_bytes.clone()).bind(bytes);
    assert_eq!(replay_vote(decision_bytes.clone()).fetch_one(&submit_pool).await.unwrap(),vote_id);
    assert!(replay_vote(b"{}".to_vec()).fetch_one(&submit_pool).await.is_err());
    assert!(replay_vote(decision_bytes.clone()).fetch_one(&owner_pool).await.is_err());
    let (state,audit_count):(String,i64)=sqlx::query_as(
        "SELECT decision_payload #>> '{review,principal_id}',
         (SELECT count(*) FROM jsonb_array_elements(audit_log_payload) event
          WHERE event->>'event'='truth_review_decided')
         FROM site.seo_hitl_tasks WHERE task_key=$1")
        .bind(&task.task_key).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(state,principal);
    assert_eq!(audit_count,1);
    let status:String=sqlx::query_scalar("SELECT epistemic_status FROM extracted.rule_candidates WHERE rule_candidate_id=$1")
        .bind(&task.candidate_id).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(status,"needs_hitl");
    let vote_evidence=&vote_receipt.produced_evidence[&"vote".into()];
    let child=client.get_workflow_handle::<UntypedWorkflow>(vote_evidence.child_workflow_id.clone());
    let history=child.fetch_history(WorkflowFetchHistoryOptions::builder().build()).to_json().await.unwrap();
    assert_eq!(scheduled_temporal_activities(&history),vec!["execute_truth_review_submit_owner_v1".to_string()]);
    fs::write(&files.history,history).unwrap();
    let replay=Command::new(&worker_bin).arg("--replay-owner-history").arg(&files.history)
        .env_remove("PG_TRUTH_REVIEW_REQUEST_DATABASE_URL_FILE")
        .env_remove("PG_TRUTH_REVIEW_SUBMIT_DATABASE_URL_FILE")
        .env_remove("PG_EFFECT_WORKER_DATABASE_URL")
        .env("TEMPORAL_URL","http://127.0.0.1:1").output().unwrap();
    assert!(replay.status.success(),"native vote SDK replay failed: {}",String::from_utf8_lossy(&replay.stderr));
    assert!(String::from_utf8_lossy(&replay.stdout).contains("CI_TEMPORAL_PG_OWNER_REPLAY=PASS"));
    gate_a_pg_child_readback(&client, &submit_contract.reference, &vote_receipt).await;
    gate_a_pg_evidence(&submit_contract.reference, "sql_receipt_readback_and_execution_replay");
    verify_truth_pg_validation(&client,&submit_run,&vote_parent_run,None,&worker_bin,&files.history).await;
    eprintln!("CI_TEMPORAL_PG_EXACT_TRUTH_REVIEW_SUBMIT=PASS");

    // Independent native commit fixture. No Review workflow is a predecessor;
    // a separate context has already persisted evidence and a candidate, and
    // a distinct curator confirms the actual source policy.
    let commit_fixture=pg_v3_seed_review_fixture(&pg.pool).await;
    let commit_context=&commit_fixture.command.context_key;
    let commit_candidate=&commit_fixture.candidate_id;
    sqlx::query("UPDATE kb.visa_contexts SET country_code=upper(country_code) WHERE context_key=$1")
        .bind(commit_context).execute(&pg.pool).await.unwrap();
    sqlx::query("INSERT INTO kb.applicant_profiles(profile_key,profile_type,label_ru)
        VALUES('standard','other','Standard') ON CONFLICT(profile_key) DO NOTHING")
        .execute(&pg.pool).await.unwrap();
    let (page_id,section_id,source_key):(i64,i64,String)=sqlx::query_as(
        "SELECT s.page_id,s.id,c.source_key FROM extracted.rule_candidates c
         JOIN raw.sections s ON s.id=c.raw_section_id WHERE c.rule_candidate_id=$1")
        .bind(commit_candidate).fetch_one(&pg.pool).await.unwrap();
    let quote="The consular fee for this visa is 35 EUR.";
    let html=format!("<html><body><p>{quote}</p></body></html>");
    let sections=source_html::html_sections::bounded_raw_sections(
        source_html::html_sections::extract_sections_typed(&html,&source_key));
    let section=sections.iter().find(|s|s.content_md.contains(quote)).unwrap();
    let start=section.content_md.find(quote).unwrap();
    sqlx::query("UPDATE raw.pages SET raw_html=$2,raw_html_bytes=$3,content_hash=$4,
        status_code=200,content_type='text/html',final_url=url,snapshot_at=clock_timestamp()
        WHERE id=$1")
        .bind(page_id).bind(&html).bind(html.len() as i32)
        .bind(owner_content_hash(html.as_bytes())).execute(&pg.pool).await.unwrap();
    sqlx::query("UPDATE raw.sections SET content_md=$2,content_hash=$3,heading_path=$4,
        heading_level=$5,section_order=$6,section_type=$7 WHERE id=$1")
        .bind(section_id).bind(&section.content_md).bind(&section.content_hash)
        .bind(&section.heading_path).bind(section.heading_level as i16)
        .bind(section.section_order as i32).bind(&section.section_type)
        .execute(&pg.pool).await.unwrap();
    sqlx::query("UPDATE extracted.rule_candidates SET params=$2,scope='{}',
        severity='mandatory',derivation_type='direct',is_numeric=true,
        epistemic_status='structured',evidence_quote=$3,span_start=$4,span_end=$5,
        source_snapshot_hash=$6 WHERE rule_candidate_id=$1")
        .bind(commit_candidate).bind(sqlx::types::Json(serde_json::json!({"amount":35,"currency":"EUR"})))
        .bind(quote).bind(start as i32).bind((start+quote.len()) as i32)
        .bind(&section.content_hash).execute(&pg.pool).await.unwrap();
    sqlx::query("UPDATE kb.sources SET authority_class='primary_authority',
        independence_group_key=$2,trust_level=5,freshness_ttl_days=14,
        override_eligible=true,status='active' WHERE source_key=$1")
        .bind(&source_key).bind(format!("ci-verified-{marker}")).execute(&pg.pool).await.unwrap();
    let policy_hash:String=sqlx::query_scalar("SELECT pipeline.truth_source_policy_hash_v1(s)
        FROM kb.sources s WHERE s.source_key=$1").bind(&source_key).fetch_one(&pg.pool).await.unwrap();
    {
        let mut tx=commit_reader_pool.begin().await.unwrap();
        assert!(postgres_store::verified_truth_commit::prepare_verified_truth_commit_in_tx(
            &mut tx,tenant,commit_context).await.is_err());
        tx.rollback().await.unwrap();
    }
    let confirmation:Uuid=sqlx::query_scalar("SELECT pipeline.confirm_truth_source_policy_v1($1,$2,$3,$4)")
        .bind(tenant).bind(commit_context).bind(&source_key).bind(&policy_hash)
        .fetch_one(&curator_pool).await.unwrap();
    assert!(sqlx::query("UPDATE extracted.rule_candidates SET epistemic_status='verified' WHERE rule_candidate_id=$1")
        .bind(commit_candidate).execute(&commit_pool).await.is_err(),"direct native writes require admitted transaction");
    assert!(sqlx::query("SELECT * FROM pipeline.verified_truth_commit_receipts_v1")
        .fetch_all(&commit_pool).await.is_err());
    let prepared=Command::new(&worker_bin).arg("--prepare-verified-truth-commit")
        .arg(tenant).arg(commit_context).env("PG_VERIFIED_TRUTH_READER_DATABASE_URL_FILE",&files.reader_dsn)
        .output().unwrap();
    assert!(prepared.status.success(),"independent preparation failed: {}",String::from_utf8_lossy(&prepared.stderr));
    let commit_input:VerifiedTruthCommitInputV1=serde_json::from_slice(&prepared.stdout).unwrap();
    let commit_source=serde_json::to_vec(&commit_input).unwrap();
    let commit_run_id=Uuid::new_v4();
    let commit_scope=RunScope{tenant_id:tenant.clone(),run_id:commit_run_id.to_string()};
    let commit_parent_id=operation_dag_parent_workflow_id_v2(&commit_scope.run_id);
    let mut commit_catalog=ContractCatalog::default();
    commit_catalog.register_contract(commit_contract.clone()).unwrap();
    let commit_external=ExternalArtifact{
        schema:commit_contract.inputs[&"decision".into()].clone(),scope:commit_scope.clone(),
        provenance:"ci:independent-current-truth-snapshot".into(),
    };
    let commit_plan=ExecutionPlan{
        schema_revision:PLAN_SCHEMA_REVISION,scope:commit_scope.clone(),
        allowed_effects:commit_contract.effects.clone(),
        external_artifacts:BTreeMap::from([("source".into(),commit_external.clone())]),
        pinned_contracts:Vec::new(),
        nodes:vec![OperationNode{
            instance:"one_step".into(),operation:commit_contract.reference.clone(),
            inputs:BTreeMap::from([("decision".into(),ArtifactBinding::External{artifact:"source".into()})]),
            outputs:BTreeMap::from([("receipt".into(),"commit".into())]),
            after:BTreeSet::new(),permitted_effects:commit_contract.effects.clone(),
        }],hash:PlanHash(String::new()),
    }.seal(&commit_catalog).unwrap();
    let commit_run=OperationDagRunV6{
        schema_revision:OPERATION_DAG_RUN_SCHEMA_REVISION_V6,plan:commit_plan,
        admitted:BTreeMap::from([("source".into(),AdmittedArtifactV1{
            schema:commit_external.schema,scope:commit_scope.clone(),
            provenance:commit_external.provenance,payload:commit_source.clone(),
        })]),
        owner_commands:BTreeMap::from([("one_step".into(),OwnerCommandWireV1{
            operation:commit_contract.reference.clone(),owner:commit_contract.owner.clone(),
            contract_hash:commit_contract.fingerprint().unwrap(),command_bytes:b"{}".to_vec(),
        })]),pinned_routes:vec![commit_route],
    };
    sqlx::query("INSERT INTO pipeline.operation_dag_business_runs_v1
        (run_id,tenant_id,context_key,plan_hash,parent_workflow_id,expires_at)
        VALUES($1,$2,$3,$4,$5,clock_timestamp()+interval '3 minutes')")
        .bind(commit_run_id).bind(tenant).bind(commit_context)
        .bind(commit_run.plan.hash.as_str()).bind(&commit_parent_id)
        .execute(&business_pool).await.unwrap();
    let commit_parent=client.start_workflow(UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
        RawValue::from_value(&commit_run,&PayloadConverter::serde_json()),
        WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2,&commit_parent_id).build())
        .await.unwrap();
    let commit_parent_run=commit_parent.describe(WorkflowDescribeOptions::builder().build())
        .await.unwrap().run_id().to_owned();
    let events=commit_parent.fetch_history(WorkflowFetchHistoryOptions::builder().build())
        .into_events().await.unwrap();
    let actual=events.iter().find_map(|e|match &e.attributes {
        Some(Attributes::WorkflowExecutionStartedEventAttributes(a))=>Some(a),_=>None,
    }).unwrap().input.as_ref().unwrap().payloads[0].data.clone();
    assert_eq!(actual,serde_json::to_vec(&commit_run).unwrap());
    let sha:String=sqlx::query_scalar("SELECT encode(public.digest($1::bytea,'sha256'),'hex')")
        .bind(&actual).fetch_one(&pg.pool).await.unwrap();
    sqlx::query("INSERT INTO pipeline.operation_dag_run_governance_v2
        (canonical_run_id,tenant_id,context_key,parent_workflow_id,parent_workflow_run_id,
         parent_workflow_type,parent_task_queue,plan_hash,parent_start_sha256,expires_at)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,clock_timestamp()+interval '3 minutes')")
        .bind(commit_run_id).bind(tenant).bind(commit_context).bind(&commit_parent_id)
        .bind(&commit_parent_run).bind(OPERATION_DAG_PARENT_TYPE_V2).bind(OPERATION_DAG_PARENT_QUEUE_V2)
        .bind(commit_run.plan.hash.as_str()).bind(&sha).execute(&governance_pool).await.unwrap();
    let result=timeout(Duration::from_secs(90),
        commit_parent.get_result(WorkflowGetResultOptions::default()))
        .await.expect("native Verified Truth timeout").expect("native Verified Truth failed");
    let dag:OperationDagReceiptV1=result.to_value(&PayloadConverter::serde_json());
    let output=&dag.artifacts[&"commit".into()];
    assert_eq!(output.schema,commit_contract.outputs[&"receipt".into()]);
    let receipt:VerifiedTruthCommitReceiptV1=serde_json::from_slice(&output.payload).unwrap();
    assert!(receipt.matches_request(&commit_input));
    assert_eq!(receipt.verified_rule_count,1);
    assert_eq!(receipt.demoted_rule_count,0);
    let (stored_id,stored_child,stored_bytes):(Uuid,String,Vec<u8>)=sqlx::query_as(
        "SELECT receipt_id,child_run,result_bytes FROM pipeline.verified_truth_commit_receipts_v1
         WHERE run_id=$1").bind(commit_run_id).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(stored_id.to_string(),receipt.receipt_id);
    assert_eq!(stored_bytes,output.payload);
    let verified_count:i64=sqlx::query_scalar("SELECT count(*) FROM verified.rule_instances
        WHERE context_key=$1 AND rule_candidate_id=$2 AND status='verified'
          AND source_snapshot_hash=$3")
        .bind(commit_context).bind(commit_candidate).bind(&section.content_hash)
        .fetch_one(&pg.pool).await.unwrap();
    assert_eq!(verified_count,1);
    let dispatch=&dag.owner_results[&"one_step".into()].dispatch_execution_key;
    let replay=|bytes:Vec<u8>|sqlx::query_as::<_,(Uuid,Option<Vec<u8>>)>(
        "SELECT * FROM pipeline.prepare_verified_truth_commit_v1($1,$2,$3,$4,$5,$6,$7,$8)")
        .bind(commit_run_id).bind("one_step").bind(tenant.clone()).bind(commit_parent_run.clone())
        .bind(stored_child.clone()).bind(dispatch.clone()).bind(actual.clone()).bind(bytes);
    assert_eq!(replay(commit_source.clone()).fetch_one(&commit_pool).await.unwrap(),
        (stored_id,Some(stored_bytes.clone())));
    assert!(replay(b"{}".to_vec()).fetch_one(&commit_pool).await.is_err());
    assert!(replay(commit_source.clone()).fetch_one(&submit_pool).await.is_err());
    // Independent read scope is tied to the actual reader LOGIN and
    // currently confirmed policy, not the historical commit receipt.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "GRANT EXECUTE ON FUNCTION pipeline.verified_support_read_scope_v1(text,text,text,text) TO {commit_reader}"
    ))).execute(&pg.pool).await.unwrap();
    let (country,family):(String,String)=sqlx::query_as(
        "SELECT country_code,visa_family FROM kb.visa_contexts WHERE context_key=$1")
        .bind(commit_context).fetch_one(&pg.pool).await.unwrap();
    let read_scope=|claimed_tenant:&str,claimed_country:&str| {
        sqlx::query_scalar::<_,Option<Vec<String>>>(
            "SELECT pipeline.verified_support_read_scope_v1($1,$2,$3,$4)")
            .bind(claimed_tenant.to_owned()).bind(commit_context.clone())
            .bind(claimed_country.to_owned()).bind(family.clone())
    };
    assert_eq!(read_scope(tenant,&country).fetch_one(&commit_reader_pool).await.unwrap(),
        Some(vec![source_key.clone()]));
    assert!(read_scope("foreign-tenant",&country).fetch_one(&commit_reader_pool).await.unwrap().is_none());
    assert!(read_scope(tenant,"wrong-country").fetch_one(&commit_reader_pool).await.unwrap().is_none());
    assert!(read_scope(tenant,&country).fetch_one(&pg.pool).await.unwrap().is_none());

    // ED-02 consumes the existing independently verified Truth row as
    // fixture data. It does not impose a predecessor in its own plan.
    // The real restricted reader, not the caller, supplies the evidence.
    use editorial_core::admission::prepare_editorial_admission;
    use editorial_core::editorial_effect_contracts::{
        EditorialEffectScopeV1, EditorialProviderV1, GenerateEditorialDraft, GenerateEditorialDraftInputV1,
    };
    use editorial_core::generation::{OpenAiEditorialTariffV1, PreparedEditorialGeneration};
    use editorial_core::operation_owner_schema_json::{
        decode_editorial_draft_result, decode_editorial_evidence_observation,
    };
    use editorial_core::owner_pure_operations::{
        AssembleEditorialDraft, EditorialAssemblyBriefV1, EditorialAssemblyInputV1,
        EditorialAssemblySectionV1, EditorialQualityPolicyV1, OwnerPureOperation,
    };
    let editorial_page=format!("ed-page-{marker}");
    let editorial_scope=format!("ed-scope-{marker}");
    let editorial_blueprint=format!("ed-blueprint-{marker}");
    sqlx::query("INSERT INTO site.site_scopes(scope_signature,locale,context_key)
        VALUES($1,'ru',$2)").bind(&editorial_scope).bind(commit_context)
        .execute(&pg.pool).await.unwrap();
    sqlx::query("INSERT INTO site.page_blueprints(blueprint_key,page_type_key,dominant_intent)
        VALUES($1,'country_hub_page','informational')").bind(&editorial_blueprint)
        .execute(&pg.pool).await.unwrap();
    sqlx::query("INSERT INTO site.page_nodes(page_node_key,scope_signature,blueprint_key,page_type_key,
        dominant_intent,canonical_slug,canonical_url_path,lifecycle_state)
        VALUES($1,$2,$3,'country_hub_page','informational','fees','/fees','draft_ready')")
        .bind(&editorial_page).bind(&editorial_scope).bind(&editorial_blueprint)
        .execute(&pg.pool).await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "GRANT EXECUTE ON FUNCTION pipeline.observe_editorial_evidence_v1(text,text,text,text)
         TO {commit_reader},{curator}"
    ))).execute(&pg.pool).await.unwrap();
    let observe=|claimed_tenant:&str| {
        sqlx::query_scalar::<_,String>(
            "SELECT pipeline.observe_editorial_evidence_v1($1,$2,$3,$4)::text")
            .bind(claimed_tenant.to_owned()).bind(commit_context.clone())
            .bind(editorial_page.clone()).bind("Applicants")
    };
    assert!(observe(tenant).fetch_one(&pg.pool).await.is_err());
    assert!(observe(tenant).fetch_one(&curator_pool).await.is_err());
    assert!(observe("foreign-tenant").fetch_one(&commit_reader_pool).await.is_err());
    let observed=observe(tenant).fetch_one(&commit_reader_pool).await.unwrap();
    let evidence=decode_editorial_evidence_observation(observed.as_bytes()).unwrap();
    assert_eq!(evidence.support.len(),1,"unconditional verified Truth fixture must be observable");
    let row=&evidence.support[0].support;
    assert_eq!(row.fragment_text,quote);
    assert_eq!(row.source_url,source_key);
    assert!(evidence.required_links.is_empty());
    let generation_scope=RunScope{tenant_id:tenant.clone(),run_id:Uuid::new_v4().to_string()};
    let assembly=AssembleEditorialDraft::evaluate(&EditorialAssemblyInputV1{
        policy:EditorialQualityPolicyV1::ExistingTypedEditorial,
        brief:EditorialAssemblyBriefV1{
            page_node_key:editorial_page.clone(),title:"Консульский сбор".into(),
            locale:"ru".into(),target_audience:"Applicants".into(),
            expertise_goal:"Explain official fees".into(),
            sections:vec![EditorialAssemblySectionV1{role:"fees".into(),heading:"Сборы".into(),required:true}],
            required_link_targets:Vec::new(),
        },
        support:vec![row.clone()],
    }).unwrap();
    let generation_input=GenerateEditorialDraftInputV1{
        scope:EditorialEffectScopeV1{tenant_id:tenant.clone(),run_id:generation_scope.run_id.clone()},
        request_id:Uuid::new_v4().to_string(),truth_snapshot_ref:evidence.snapshot_ref().unwrap(),
        assembly,provider:EditorialProviderV1::Openai,
        model:live.map_or_else(||"ci-fixture-model".into(),|c|c.tariff.model.clone()),
        max_output_tokens:live.map_or(1000,|c|c.max_output_tokens),
        max_cost_usd_micros:live.map_or(10_000,|c|c.max_cost),
    };
    let source=serde_json::to_vec(&generation_input).unwrap();
    let source_hash=owner_content_hash(&source);
    let command_hash=owner_content_hash(b"{}");
    let tariff=live.map_or_else(||OpenAiEditorialTariffV1{
        model:generation_input.model.clone(),max_context_tokens:2000,
        input_usd_micros_per_million_tokens:1_000_000,
        output_usd_micros_per_million_tokens:2_000_000,
    },|c|c.tariff.clone());
    let admit=|observation:&editorial_core::admission::EditorialEvidenceObservationV1| {
        prepare_editorial_admission(&source,b"{}",&generation_scope,commit_context,
            &source_hash,&command_hash,observation,&tariff)
    };
    let admission=admit(&evidence).unwrap();
    let maximum_cost=i64::try_from(admission.request.maximum_cost()).unwrap();
    assert_eq!(admission.request.maximum_cost(),live.map_or(4000,|c|c.max_cost));
    let prepared=PreparedEditorialGeneration::prepare(generation_input.clone(),&generation_scope).unwrap();
    if live.is_none(){
        // A deterministic wire response exercises only the strict response
        // parser, cost reconciliation and renderer. It is not a paid call or
        // evidence of provider availability, SQL admission or successful Start.
        let response_content=serde_json::json!({
            "claims":{"fees":[{"support_ref":row.support_ref,"text":"Консульский сбор за эту визу составляет 35 EUR."}]},
            "metadata":{"title":"Консульский сбор","description":"Официальные сведения о консульском сборе за визу."}
        });
        let response=serde_json::json!({
            "id":"chatcmpl-ci-evidence","object":"chat.completion","model":"ci-fixture-model",
            "service_tier":"default","choices":[{"index":0,"finish_reason":"stop",
                "message":{"role":"assistant","content":response_content.to_string()}}],
            "usage":{"prompt_tokens":123,"completion_tokens":456,"total_tokens":579}
        });
        let raw=serde_json::to_vec(&response).unwrap();
        let validated=admission.request.validate_response(&prepared,&raw).unwrap();
        assert_eq!(validated.actual_cost_usd_micros,1035);
        let draft=decode_editorial_draft_result(&validated.draft_bytes,&validated.draft_content_hash).unwrap();
        assert_eq!(draft.page_node_key,editorial_page);
        assert_eq!(draft.draft.truth_snapshot_ref,generation_input.truth_snapshot_ref);
        assert!(draft.draft.body_markdown.contains("35"));
        let forged=String::from_utf8(raw).unwrap().replace("35 EUR","36 EUR");
        assert!(admission.request.validate_response(&prepared,forged.as_bytes()).is_err());
    }
    let mut changed=evidence.clone();
    changed.support[0].support.fragment_text="Forged evidence".into();
    assert!(admit(&changed).is_err());


    // Exercise the real guarded issuance transaction, using the same
    // immutable plan/hash and independent LOGINs as a real paid request.
    // Mandatory CI has no credential. Only the explicit ignored test
    // supplies the bounded independent live configuration.
    let generation_contract=GenerateEditorialDraft::contract();
    let mut generation_catalog=ContractCatalog::default();
    generation_catalog.register_contract(generation_contract.clone()).unwrap();
    let generation_plan=ExecutionPlan{
        schema_revision:PLAN_SCHEMA_REVISION,scope:generation_scope.clone(),
        allowed_effects:generation_contract.effects.clone(),
        external_artifacts:BTreeMap::from([("source".into(),ExternalArtifact{
            schema:generation_contract.inputs[&"input".into()].clone(),
            scope:generation_scope.clone(),provenance:"ci:independent-editorial-evidence".into(),
        })]),
        pinned_contracts:Vec::new(),
        nodes:vec![OperationNode{
            instance:"one_step".into(),operation:generation_contract.reference.clone(),
            inputs:BTreeMap::from([("input".into(),ArtifactBinding::External{artifact:"source".into()})]),
            outputs:BTreeMap::from([("output".into(),"draft".into())]),
            after:BTreeSet::new(),permitted_effects:generation_contract.effects.clone(),
        }],hash:PlanHash(String::new()),
    }.seal(&generation_catalog).unwrap();
    let generation_run=Uuid::parse_str(&generation_scope.run_id).unwrap();
    let generation_parent=operation_dag_parent_workflow_id_v2(&generation_scope.run_id);
    let generation_grant=Uuid::new_v4();
    let generation_authorization=Uuid::new_v4();
    let generation_nonce=Uuid::new_v4();
    let generation_principal="ci-editorial-requester";
    let generation_policy="ci-editorial-single-request";
    let generation_limits=serde_json::json!({
        "max_admitted_source_bytes":65536,"max_effect_dispatches":1,
        "max_provider_requests":1,"max_charge_minor_units":live.map_or(1,|c|(c.max_cost+9999)/10000),"currency_code":"USD",
    }).to_string();
    let generation_expected=serde_json::json!({
        "schema_revision":1,"plan_hash":generation_plan.hash.as_str(),
        "command_hashes":{"one_step":command_hash},
        "source_payload_hashes":{"source":source_hash},
    }).to_string();
    for (table,role) in [
        ("pipeline.operation_dag_one_step_principal_policies_v1",&approver),
        ("pipeline.operation_dag_one_step_start_principals_v1",&starter),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO {table}(role_name,context_key,tenant_id,principal_id,policy_id,max_limits)
             VALUES($1::name,$2,$3,$4,$5,$6::jsonb)")))
            .bind(role).bind(commit_context).bind(tenant).bind(generation_principal)
            .bind(generation_policy).bind(&generation_limits).execute(&pg.pool).await.unwrap();
    }
    sqlx::query("INSERT INTO pipeline.operation_dag_business_runs_v1
        (run_id,tenant_id,context_key,plan_hash,parent_workflow_id,expires_at)
        VALUES($1,$2,$3,$4,$5,clock_timestamp()+interval '8 minutes')")
        .bind(generation_run).bind(tenant).bind(commit_context).bind(generation_plan.hash.as_str())
        .bind(&generation_parent).execute(&business_pool).await.unwrap();
    for (table,pool,lifetime) in [
        ("pipeline.operation_dag_one_step_request_approvals_v1",&approver_pool,300_i32),
        ("pipeline.operation_dag_one_step_request_grants_v1",&issuer_pool,240_i32),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO {table}(authorization_event_id,request_id,run_id,tenant_id,
             principal_id,policy_id,context_key,operation_id,operation_revision,parent_workflow_id,
             plan_hash,expected_start,limits,expires_at)
             VALUES($1,$2,$3,$4,$5,$6,$7,'editorial.draft.generate',1,$8,$9,$10::jsonb,$11::jsonb,
                 clock_timestamp()+make_interval(secs=>$12))")))
            .bind(generation_authorization).bind(generation_grant).bind(generation_run).bind(tenant)
            .bind(generation_principal).bind(generation_policy).bind(commit_context)
            .bind(&generation_parent).bind(generation_plan.hash.as_str()).bind(&generation_expected)
            .bind(&generation_limits).bind(f64::from(lifetime)).execute(pool).await.unwrap();
    }
    let reserve_generation=||sqlx::query_scalar::<_,bool>(
        "SELECT pipeline.reserve_operation_dag_one_step_request_v1($1,$2,$3,$4,$5,$6,$7,$8)")
        .bind(generation_grant).bind(generation_run).bind(tenant).bind(generation_principal)
        .bind(generation_policy).bind(commit_context).bind(generation_plan.hash.as_str())
        .bind(generation_nonce);
    assert!(!reserve_generation().fetch_one(&starter_pool).await.unwrap(),
        "a generic grant must not authorize ED-02 before the independent admission");
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "GRANT EXECUTE ON FUNCTION pipeline.read_editorial_generation_issuance_v1(uuid),
          pipeline.issue_editorial_generation_admission_v1(uuid,bytea,bytea,text,text,text,jsonb,text,bigint,integer,bigint,bigint,bigint)
         TO {commit_reader},{curator},{issuer}"
    ))).execute(&pg.pool).await.unwrap();
    let read_generation=||sqlx::query_as::<_,(Uuid,String,String,String,String,String,String)>(
        "SELECT * FROM pipeline.read_editorial_generation_issuance_v1($1)").bind(generation_grant);
    assert!(read_generation().fetch_one(&curator_pool).await.is_err());
    assert!(read_generation().fetch_one(&issuer_pool).await.is_err());
    assert!(read_generation().fetch_one(&pg.pool).await.is_err());
    assert_eq!(read_generation().fetch_one(&commit_reader_pool).await.unwrap(),
        (generation_run,tenant.clone(),commit_context.clone(),"one_step".into(),"source".into(),
         source_hash.clone(),command_hash.clone()));
    let billing_quote=admission.request.quote();
    let issue_generation=|hash:&str,observation:&str,cost:i64| {
        sqlx::query_scalar::<_,Uuid>(
            "SELECT pipeline.issue_editorial_generation_admission_v1(
              $1,$2,$3,$4,$5,$6,$7::jsonb,$8,$9,$10,$11,$12,$13)")
            .bind(generation_grant).bind(&source).bind(admission.request.body())
            .bind(&billing_quote.prompt_hash).bind(hash.to_owned()).bind(&command_hash)
            .bind(observation.to_owned()).bind(&billing_quote.model)
            .bind(i64::try_from(billing_quote.max_billable_input_tokens).unwrap())
            .bind(i32::try_from(billing_quote.max_billable_output_tokens).unwrap())
            .bind(i64::try_from(billing_quote.input_usd_micros_per_million_tokens).unwrap())
            .bind(i64::try_from(billing_quote.output_usd_micros_per_million_tokens).unwrap()).bind(cost)
    };
    let forged_observation=serde_json::to_string(&changed).unwrap();
    for (hash,observation,cost) in [
        ("0".repeat(64),observed.clone(),maximum_cost),
        (source_hash.clone(),forged_observation,maximum_cost),
        (source_hash.clone(),observed.clone(),maximum_cost+1),
    ] {
        assert!(issue_generation(&hash,&observation,cost).fetch_one(&commit_reader_pool).await.is_err());
    }
    assert!(issue_generation(&source_hash,&observed,maximum_cost).fetch_one(&curator_pool).await.is_err());
    assert!(issue_generation(&source_hash,&observed,maximum_cost).fetch_one(&issuer_pool).await.is_err());
    let absent:i64=sqlx::query_scalar("SELECT count(*) FROM pipeline.editorial_generation_admissions_v1 WHERE grant_id=$1")
        .bind(generation_grant).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(absent,0);
    assert_eq!(issue_generation(&source_hash,&observed,maximum_cost).fetch_one(&commit_reader_pool).await.unwrap(),generation_grant);
    let (stored_source,stored_body,stored_cost,stored_issuer):(Vec<u8>,Vec<u8>,i64,String)=sqlx::query_as(
        "SELECT source_bytes,request_body,max_cost,issued_by::text FROM pipeline.editorial_generation_admissions_v1 WHERE grant_id=$1")
        .bind(generation_grant).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(stored_source,source);
    assert_eq!(stored_body,admission.request.body());
    assert_eq!(stored_cost,maximum_cost);
    assert_eq!(stored_issuer,commit_reader);
    assert!(issue_generation(&source_hash,&observed,maximum_cost).fetch_one(&commit_reader_pool).await.is_err(),
        "a second issuance must not replace an immutable admission");
    assert!(reserve_generation().fetch_one(&starter_pool).await.unwrap());
    assert!(!reserve_generation().fetch_one(&starter_pool).await.unwrap(),
        "a second reservation must not create another Start permission");
    let matches_generation_evidence=||sqlx::query_scalar::<_,bool>(
        "SELECT pipeline.editorial_generation_evidence_matches_v1($1,$2,$3,$4::jsonb)")
        .bind(tenant).bind(commit_context).bind(&source).bind(&observed);
    assert!(matches_generation_evidence().fetch_one(&pg.pool).await.unwrap());


    // Exercise the admitted independent Start with the exact native owner.
    // Default CI refuses an empty bearer BEFORE SQL preclaim; explicit live
    // acceptance supplies only the operator-mounted key. No endpoint override.
    let editorial_role=format!("ed_native_{marker}");
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE ROLE {editorial_role} LOGIN NOINHERIT PASSWORD '{password}';
         GRANT USAGE ON SCHEMA pipeline TO {editorial_role};
         GRANT EXECUTE ON FUNCTION
           pipeline.begin_editorial_generation_v1(uuid,text,text,text,bytea,bytea,bytea,text,text,text),
           pipeline.confirm_editorial_generation_v1(uuid,uuid,text,bytea,bytea,bigint,integer,bigint),
           pipeline.read_editorial_generation_admission_v1(uuid,text,bytea,bytea),
           pipeline.read_editorial_generation_receipt_v1(uuid,text,text,text)
         TO {editorial_role};"
    ))).execute(&pg.pool).await.unwrap();
    sqlx::query("INSERT INTO pipeline.tenant_role_ownership(role_name,tenant_id) VALUES($1::name,$2)")
        .bind(&editorial_role).bind(tenant).execute(&pg.pool).await.unwrap();
    let editorial_dsn=dsn(&editorial_role);
    let _editorial_worker=ChildGuard {child:Command::new(&editorial_bin)
        .env("ALEGRIA_ENABLE_EDITORIAL_PROVIDER_OWNER_V1","true")
        .env("EDITORIAL_PROVIDER_DATABASE_URL",&editorial_dsn)
        .env("EDITORIAL_PROVIDER_OPENAI_API_KEY",live.map_or("",|c|c.api_key.as_str()))
        .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH",&files.catalog)
        .env("WORKER_BUILD_ID",&build).env("TEMPORAL_URL",&temporal.temporal_url)
        .env("TEMPORAL_NAMESPACE",&temporal.namespace).env_remove("DATABASE_URL").spawn().unwrap()};
    let generation_external=generation_plan.external_artifacts[&"source".into()].clone();
    let generation_workflow=OperationDagRunV6{
        schema_revision:OPERATION_DAG_RUN_SCHEMA_REVISION_V6,plan:generation_plan,
        admitted:BTreeMap::from([("source".into(),AdmittedArtifactV1{
            schema:generation_external.schema,scope:generation_external.scope,
            provenance:generation_external.provenance,payload:source.clone(),
        })]),
        owner_commands:BTreeMap::from([("one_step".into(),OwnerCommandWireV1{
            operation:generation_contract.reference.clone(),owner:generation_contract.owner.clone(),
            contract_hash:generation_contract.fingerprint().unwrap(),command_bytes:b"{}".to_vec(),
        })]),pinned_routes:vec![editorial_route],
    };
    assert!(sqlx::query_scalar::<_,bool>(
        "SELECT pipeline.mark_operation_dag_one_step_start_unknown_v1($1,$2)")
        .bind(generation_grant).bind(generation_nonce).fetch_one(&starter_pool).await.unwrap());
    let generation_handle=client.start_workflow(UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
        RawValue::from_value(&generation_workflow,&PayloadConverter::serde_json()),
        WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2,&generation_parent).build())
        .await.unwrap();
    let generation_parent_run=generation_handle.describe(WorkflowDescribeOptions::builder().build())
        .await.unwrap().run_id().to_owned();
    let events=generation_handle.fetch_history(WorkflowFetchHistoryOptions::builder().build())
        .into_events().await.unwrap();
    let starts=events.iter().filter_map(|event|match &event.attributes{
        Some(Attributes::WorkflowExecutionStartedEventAttributes(a))=>Some(a),_=>None,
    }).collect::<Vec<_>>();
    assert_eq!(starts.len(),1);
    let payloads=&starts[0].input.as_ref().unwrap().payloads;
    assert_eq!(payloads.len(),1);
    let generation_start=&payloads[0].data;
    assert_eq!(*generation_start,serde_json::to_vec(&generation_workflow).unwrap());
    let generation_sha:String=sqlx::query_scalar("SELECT encode(public.digest($1::bytea,'sha256'),'hex')")
        .bind(generation_start).fetch_one(&pg.pool).await.unwrap();
    sqlx::query("INSERT INTO pipeline.operation_dag_run_governance_v2
        (canonical_run_id,tenant_id,context_key,parent_workflow_id,parent_workflow_run_id,
         parent_workflow_type,parent_task_queue,plan_hash,parent_start_sha256,expires_at)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,clock_timestamp()+interval '3 minutes')")
        .bind(generation_run).bind(tenant).bind(commit_context).bind(&generation_parent)
        .bind(&generation_parent_run).bind(OPERATION_DAG_PARENT_TYPE_V2).bind(OPERATION_DAG_PARENT_QUEUE_V2)
        .bind(generation_workflow.plan.hash.as_str()).bind(&generation_sha)
        .execute(&governance_pool).await.unwrap();
    assert!(sqlx::query_scalar::<_,bool>(
        "SELECT pipeline.confirm_operation_dag_one_step_start_v1($1,$2,$3,$4)")
        .bind(generation_grant).bind(generation_nonce).bind(&generation_parent_run)
        .bind(&generation_sha).fetch_one(&starter_pool).await.unwrap());
    let completed=timeout(Duration::from_secs(if live.is_some(){240}else{90}),
        generation_handle.get_result(WorkflowGetResultOptions::default()))
        .await.expect("admitted Editorial native Start timed out; do not retry an uncertain paid request");
    if live.is_none(){assert!(completed.is_err(),"empty credential must refuse the admitted operation");}
    let events=generation_handle.fetch_history(WorkflowFetchHistoryOptions::builder().build())
        .into_events().await.unwrap();
    assert_eq!(events.iter().filter(|e|matches!(&e.attributes,
        Some(Attributes::ChildWorkflowExecutionCompletedEventAttributes(_)))).count(),if live.is_some(){2}else{1});
    assert_eq!(events.iter().filter(|e|matches!(&e.attributes,
        Some(Attributes::ChildWorkflowExecutionFailedEventAttributes(_)))).count(),if live.is_some(){0}else{1});
    let children=events.iter().filter_map(|event|{
        let Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(a))=&event.attributes
        else{return None;};
        a.workflow_execution.as_ref().map(|x|x.workflow_id.clone())
    }).collect::<Vec<_>>();
    assert_eq!(children.len(),2);
    let validation_history=gate_a_validation_history(&client,&generation_workflow,&generation_parent_run,&children[0]).await;
    let child=client.get_workflow_handle::<UntypedWorkflow>(children[1].clone());
    let execution_history=child.fetch_history(WorkflowFetchHistoryOptions::builder().build())
        .to_json().await.unwrap();
    assert_eq!(scheduled_temporal_activities(&execution_history),
        vec!["generate_editorial_owner_v1".to_string()]);

    if let Some(config)=live {
        let receipt:OperationDagReceiptV1=completed
            .expect("authorized Editorial generation failed; do not resubmit").to_value(&PayloadConverter::serde_json());
        let output=&receipt.artifacts[&"draft".into()];
        assert_eq!(output.schema,generation_contract.outputs[&"output".into()]);
        assert_eq!(output.scope,generation_scope);
        let owner=&receipt.owner_results[&"one_step".into()];
        let (raw,stored_bytes,stored_sha,input_tokens,output_tokens,cost,dispatch,parent_run,child_run):
            (Vec<u8>,Vec<u8>,String,i64,i32,i64,String,String,String)=sqlx::query_as(
            "SELECT r.provider_response,r.result_bytes,r.result_sha256,r.input_tokens,r.output_tokens,
                    r.actual_cost,t.dispatch_key,t.parent_run,t.child_run
             FROM pipeline.editorial_generation_receipts_v1 r
             JOIN pipeline.editorial_generation_attempts_v1 t USING(grant_id) WHERE r.grant_id=$1")
            .bind(generation_grant).fetch_one(&pg.pool).await.unwrap();
        let validated=admission.request.validate_response(&prepared,&raw).unwrap();
        assert_eq!(stored_bytes,output.payload);
        assert_eq!(validated.draft_bytes,output.payload);
        let draft=decode_editorial_draft_result(&stored_bytes,&validated.draft_content_hash).unwrap();
        assert_eq!(draft.page_node_key,editorial_page);
        assert_eq!(draft.draft.truth_snapshot_ref,generation_input.truth_snapshot_ref);
        assert!(draft.draft.body_markdown.contains("35"));
        assert_eq!(u64::try_from(input_tokens).unwrap(),validated.usage.billable_input_tokens);
        assert_eq!(u32::try_from(output_tokens).unwrap(),validated.usage.billable_output_tokens);
        assert_eq!(u64::try_from(cost).unwrap(),validated.actual_cost_usd_micros);
        assert!((1..=config.max_cost).contains(&validated.actual_cost_usd_micros));
        assert_eq!(dispatch,owner.dispatch_execution_key);
        assert_eq!(parent_run,generation_parent_run);
        assert_eq!(child_run,child.describe(WorkflowDescribeOptions::builder().build())
            .await.unwrap().run_id());
        let encoded=editorial_core::operation_owner_schema_json::encode_editorial_generation_receipt(
            &generation_grant.to_string(),&dispatch,&config.tariff.model,&stored_sha,&validated).unwrap();
        assert_eq!(encoded,owner.receipt_bytes);
        gate_a_pg_child_readback(&client,&generation_contract.reference,&receipt).await;
    }else{
        let history_text=std::str::from_utf8(&execution_history).unwrap();
        assert!(history_text.contains("editorial.generation.transport_unavailable"),
            "admitted native execution must reach the transport configuration boundary");
        assert!(!history_text.contains("editorial.generation.admission_denied"));
        assert!(!history_text.contains("editorial.generation.admission_mismatch"));
        assert!(!history_text.contains("editorial.generation.history_unverified"));
        assert!(!history_text.contains("editorial.generation.outcome_unknown"));
    }
    let (state,attempts,receipts):(String,i64,i64)=sqlx::query_as(
        "SELECT state,(SELECT count(*) FROM pipeline.editorial_generation_attempts_v1 WHERE grant_id=$1),
          (SELECT count(*) FROM pipeline.editorial_generation_receipts_v1 WHERE grant_id=$1)
         FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE request_id=$1")
        .bind(generation_grant).fetch_one(&pg.pool).await.unwrap();
    let expected_effect_count=if live.is_some(){1_i64}else{0_i64};
    assert_eq!((state.as_str(),attempts,receipts),("start_confirmed",expected_effect_count,expected_effect_count));
    for history in [validation_history,execution_history]{
        fs::write(&files.history,history).unwrap();
        let replay=Command::new(&editorial_bin).arg("--replay-history").arg(&files.history)
            .env_remove("EDITORIAL_PROVIDER_DATABASE_URL").env_remove("EDITORIAL_PROVIDER_OPENAI_API_KEY")
            .env("TEMPORAL_URL","http://127.0.0.1:1").output().unwrap();
        assert!(replay.status.success(),"admitted native Editorial replay failed: {}",
            String::from_utf8_lossy(&replay.stderr));
        assert!(String::from_utf8_lossy(&replay.stdout).contains("CI_TEMPORAL_EDITORIAL_PROVIDER_OWNER_REPLAY=PASS"));
    }
    if live.is_some(){
        gate_a_pg_evidence(&generation_contract.reference,"real_paid_editorial_sql_child_both_replays");
    }else{
        gate_a_pg_evidence(&generation_contract.reference,"admitted_editorial_transport_refused_no_send_both_replays");
    }

    // Independent one-node reads: the verified row is fixture data,
    // not a required predecessor in the read plan.
    let support_input=VerifiedSupportScopeV1 {
        tenant_id:tenant.clone(),context_key:commit_context.clone(),
        market:"ci-site".into(),locale:"ru-RU".into(),country_code:country.clone(),
        visa_type:family.clone(),applicant_profile:"standard".into(),
    };
    let support_payload=serde_json::to_vec(&support_input).unwrap();
    let mut support_catalog=ContractCatalog::default();
    support_catalog.register_contract(support_contract.clone()).unwrap();
    for revoked_source in [false,true] {
        if revoked_source {
            let revoked:bool=sqlx::query_scalar("SELECT pipeline.revoke_truth_source_policy_v1($1,$2,$3)")
                .bind(tenant).bind(commit_context).bind(confirmation).fetch_one(&curator_pool).await.unwrap();
            assert!(revoked);
            let current=observe(tenant).fetch_one(&commit_reader_pool).await.unwrap();
            let current=decode_editorial_evidence_observation(current.as_bytes()).unwrap();
            assert!(current.support.is_empty());
            assert!(admit(&current).is_err(),"revoked Truth evidence must not authorize old request");
            assert!(!matches_generation_evidence().fetch_one(&pg.pool).await.unwrap(),
                "the same SQL evidence predicate used at first send must reject revoked evidence");
            let (attempts,receipts):(i64,i64)=sqlx::query_as(
                "SELECT (SELECT count(*) FROM pipeline.editorial_generation_attempts_v1),
                        (SELECT count(*) FROM pipeline.editorial_generation_receipts_v1)")
                .fetch_one(&pg.pool).await.unwrap();
            assert_eq!((attempts,receipts),(expected_effect_count,expected_effect_count));
            if live.is_none(){
                eprintln!("CI_GATE_A_OPERATION=editorial.draft.generate@1 evidence=pg_exact_admission_reservation_revoked_evidence_no_send");
                eprintln!("CI_GATE_A_OPERATION=editorial.draft.generate@1 evidence=pg_evidence_quote_response_fixture_no_provider");
            }
        }
        let support_run_id=Uuid::new_v4();
        let support_scope=RunScope{tenant_id:tenant.clone(),run_id:support_run_id.to_string()};
        let support_parent_id=operation_dag_parent_workflow_id_v2(&support_scope.run_id);
        let external=ExternalArtifact {
            schema:support_contract.inputs[&"scope".into()].clone(),
            scope:support_scope.clone(),provenance:"ci:independent-support-scope".into(),
        };
        let support_plan=ExecutionPlan {
            schema_revision:PLAN_SCHEMA_REVISION,scope:support_scope.clone(),
            allowed_effects:support_contract.effects.clone(),
            external_artifacts:BTreeMap::from([("source".into(),external.clone())]),
            pinned_contracts:Vec::new(),
            nodes:vec![OperationNode{
                instance:"read".into(),operation:support_contract.reference.clone(),
                inputs:BTreeMap::from([("scope".into(),ArtifactBinding::External{artifact:"source".into()})]),
                outputs:BTreeMap::from([("support".into(),"result".into())]),
                after:BTreeSet::new(),permitted_effects:support_contract.effects.clone(),
            }],hash:PlanHash(String::new()),
        }.seal(&support_catalog).unwrap();
        let support_run=OperationDagRunV6 {
            schema_revision:OPERATION_DAG_RUN_SCHEMA_REVISION_V6,plan:support_plan,
            admitted:BTreeMap::from([("source".into(),AdmittedArtifactV1{
                schema:external.schema,scope:support_scope.clone(),
                provenance:external.provenance,payload:support_payload.clone(),
            })]),
            owner_commands:BTreeMap::from([("read".into(),OwnerCommandWireV1{
                operation:support_contract.reference.clone(),owner:support_contract.owner.clone(),
                contract_hash:support_contract.fingerprint().unwrap(),command_bytes:b"{}".to_vec(),
            })]),pinned_routes:vec![support_route.clone()],
        };
        sqlx::query("INSERT INTO pipeline.operation_dag_business_runs_v1
            (run_id,tenant_id,context_key,plan_hash,parent_workflow_id,expires_at)
            VALUES($1,$2,$3,$4,$5,clock_timestamp()+interval '3 minutes')")
            .bind(support_run_id).bind(tenant).bind(commit_context)
            .bind(support_run.plan.hash.as_str()).bind(&support_parent_id)
            .execute(&business_pool).await.unwrap();
        let support_parent=client.start_workflow(UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
            RawValue::from_value(&support_run,&PayloadConverter::serde_json()),
            WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2,&support_parent_id).build())
            .await.unwrap();
        let support_parent_run=support_parent.describe(WorkflowDescribeOptions::builder().build())
            .await.unwrap().run_id().to_owned();
        let events=support_parent.fetch_history(WorkflowFetchHistoryOptions::builder().build())
            .into_events().await.unwrap();
        let support_start=events.iter().find_map(|e|match &e.attributes {
            Some(Attributes::WorkflowExecutionStartedEventAttributes(a))=>Some(a),_=>None,
        }).unwrap().input.as_ref().unwrap().payloads[0].data.clone();
        assert_eq!(support_start,serde_json::to_vec(&support_run).unwrap());
        sqlx::query("INSERT INTO pipeline.operation_dag_run_governance_v2
            (canonical_run_id,tenant_id,context_key,parent_workflow_id,parent_workflow_run_id,
             parent_workflow_type,parent_task_queue,plan_hash,parent_start_sha256,expires_at)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8,encode(public.digest($9,'sha256'),'hex'),
                   clock_timestamp()+interval '3 minutes')")
            .bind(support_run_id).bind(tenant).bind(commit_context).bind(&support_parent_id)
            .bind(&support_parent_run).bind(OPERATION_DAG_PARENT_TYPE_V2).bind(OPERATION_DAG_PARENT_QUEUE_V2)
            .bind(support_run.plan.hash.as_str()).bind(&support_start)
            .execute(&governance_pool).await.unwrap();
        let result=timeout(Duration::from_secs(90),
            support_parent.get_result(WorkflowGetResultOptions::default()))
            .await.expect("native support read timeout").expect("native support read failed");
        let read_dag:OperationDagReceiptV1=result.to_value(&PayloadConverter::serde_json());
        let artifact=&read_dag.artifacts[&"result".into()];
        assert_eq!(artifact.scope,support_scope);
        let support:VerifiedSupportResultV1=serde_json::from_slice(&artifact.payload).unwrap();
        support.validate_for(&support_input).unwrap();
        if revoked_source {
            assert!(support.facts.is_empty());
        } else {
            assert_eq!(support.facts.len(),1);
            assert_eq!(support.facts[0].fragment_text,quote);
        }
        let child=client.get_workflow_handle::<UntypedWorkflow>(
            read_dag.produced_evidence[&"result".into()].child_workflow_id.clone());
        let read_history=child.fetch_history(WorkflowFetchHistoryOptions::builder().build())
            .to_json().await.unwrap();
        assert_eq!(scheduled_temporal_activities(&read_history),
            vec!["read_verified_support_owner_v1".to_string()]);
        fs::write(&files.history,read_history).unwrap();
        let replay=Command::new(&worker_bin).arg("--replay-owner-history").arg(&files.history)
            .env_remove("PG_VERIFIED_SUPPORT_READER_DATABASE_URL_FILE")
            .env_remove("PG_EFFECT_WORKER_DATABASE_URL")
            .env("TEMPORAL_URL","http://127.0.0.1:1").output().unwrap();
        assert!(replay.status.success(),"native support SDK replay failed: {}",
            String::from_utf8_lossy(&replay.stderr));
        assert!(String::from_utf8_lossy(&replay.stdout).contains("CI_TEMPORAL_PG_OWNER_REPLAY=PASS"));
        gate_a_pg_child_readback(&client, &support_contract.reference, &read_dag).await;
        verify_truth_pg_validation(&client,&support_run,&support_parent_run,None,&worker_bin,&files.history).await;
        gate_a_pg_evidence(&support_contract.reference, "native_read_scope_and_execution_replay");
    }
    eprintln!("CI_TEMPORAL_PG_VERIFIED_SUPPORT_INDEPENDENT=PASS");
    assert_eq!(read_scope(tenant,&country).fetch_one(&commit_reader_pool).await.unwrap(),
        Some(Vec::<String>::new()));
    eprintln!("CI_PG_VERIFIED_SUPPORT_READ_SCOPE=PASS");
    let mut tx=commit_reader_pool.begin().await.unwrap();
    assert!(postgres_store::verified_truth_commit::prepare_verified_truth_commit_in_tx(
        &mut tx,tenant,commit_context).await.is_err());
    tx.rollback().await.unwrap();
    // Historical exact receipt remains stable after source revocation, with
    // no second mutation and no authority to make a new commit.
    assert_eq!(replay(commit_source).fetch_one(&commit_pool).await.unwrap(),
        (stored_id,Some(stored_bytes)));
    let child=client.get_workflow_handle::<UntypedWorkflow>(
        dag.produced_evidence[&"commit".into()].child_workflow_id.clone());
    let history=child.fetch_history(WorkflowFetchHistoryOptions::builder().build()).to_json().await.unwrap();
    assert_eq!(scheduled_temporal_activities(&history),vec!["execute_verified_truth_commit_owner_v1".to_string()]);
    fs::write(&files.history,history).unwrap();
    let replay=Command::new(&worker_bin).arg("--replay-owner-history").arg(&files.history)
        .env_remove("PG_VERIFIED_TRUTH_COMMIT_DATABASE_URL_FILE")
        .env_remove("PG_EFFECT_WORKER_DATABASE_URL")
        .env("TEMPORAL_URL","http://127.0.0.1:1").output().unwrap();
    assert!(replay.status.success(),"native Verified Truth replay failed: {}",String::from_utf8_lossy(&replay.stderr));
    assert!(String::from_utf8_lossy(&replay.stdout).contains("CI_TEMPORAL_PG_OWNER_REPLAY=PASS"));
    gate_a_pg_child_readback(&client, &commit_contract.reference, &dag).await;
    gate_a_pg_evidence(&commit_contract.reference, "sql_receipt_readback_and_execution_replay");
    verify_truth_pg_validation(&client,&commit_run,&commit_parent_run,None,&worker_bin,&files.history).await;
    eprintln!("CI_TEMPORAL_PG_VERIFIED_TRUTH_COMMIT=PASS");
}

#[cfg(unix)]
async fn verify_truth_pg_validation(
    client:&Client,run:&operation_protocol::OperationDagRunV6,parent_run:&str,
    failure:Option<&str>,worker_bin:&std::path::Path,history_path:&std::path::Path,
) {
    let parent=client.get_workflow_handle::<UntypedWorkflow>(
        operation_protocol::operation_dag_parent_workflow_id_v2(&run.plan.scope.run_id));
    let events=parent.fetch_history(WorkflowFetchHistoryOptions::builder().build()).into_events().await.unwrap();
    let children=events.iter().filter_map(|e|match &e.attributes {
        Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(a))=>a.workflow_execution.as_ref().map(|x|x.workflow_id.clone()),
        _=>None,
    }).collect::<Vec<_>>();
    assert_eq!(children.len(),if failure.is_some() {1} else {2});
    assert!(children[0].starts_with("alegria-owner-validate-v1-"));
    let operation=&run.plan.nodes[0].operation;
    let history=if let Some(code)=failure {
        assert!(!events.iter().any(|e|matches!(&e.attributes,
            Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(a))
                if a.workflow_id.starts_with("alegria-owner-operation-v2-"))));
        let child=client.get_workflow_handle::<UntypedWorkflow>(children[0].clone());
        let history=child.fetch_history(WorkflowFetchHistoryOptions::builder().build()).to_json().await.unwrap();
        assert!(scheduled_temporal_activities(&history).is_empty());
        assert_owner_failure_code(&history,code);
        history
    } else {
        assert!(children[1].starts_with("alegria-owner-operation-v2-"));
        gate_a_validation_history(client,run,parent_run,&children[0]).await
    };
    fs::write(history_path,history).unwrap();
    let replay=Command::new(worker_bin).arg("--replay-owner-history").arg(history_path)
        .env_remove("PG_TRUTH_REVIEW_REQUEST_DATABASE_URL_FILE")
        .env_remove("PG_TRUTH_REVIEW_SUBMIT_DATABASE_URL_FILE")
        .env_remove("PG_VERIFIED_TRUTH_COMMIT_DATABASE_URL_FILE")
        .env_remove("PG_VERIFIED_SUPPORT_READER_DATABASE_URL_FILE")
        .env_remove("PG_EFFECT_WORKER_DATABASE_URL").env_remove("DATABASE_URL")
        .env("TEMPORAL_URL","http://127.0.0.1:1").output().unwrap();
    assert!(replay.status.success(),"Truth validation replay failed: {}",String::from_utf8_lossy(&replay.stderr));
    assert!(String::from_utf8_lossy(&replay.stdout).contains("CI_TEMPORAL_PG_OWNER_REPLAY=PASS"));
    gate_a_pg_evidence(operation,"validate_only_readback_and_replay");
    if failure.is_some() {
        gate_a_pg_evidence(operation,"invalid_input_validate_only_no_execution");
        gate_a_pg_evidence(operation,"typed_owner_diagnostic_readback");
    }
}

#[cfg(not(unix))]
async fn pg_v3_native_exact_review_request(_pg: &PostgresHarness, _live:Option<&AuthorizedEditorialAcceptance>) {
    panic!("native Review request requires existing trusted catalog Unix fence");
}
