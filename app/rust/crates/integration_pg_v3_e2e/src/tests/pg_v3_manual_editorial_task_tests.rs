// Native manual task ownership uses one real PostgreSQL inbox, not a second
// queue. This is a task-issuance fixture, not an ED-02 execution proof.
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
        include_str!("../../../../../db/migrations/20261203_0001_truth_source_policy_confirmation.sql"),
        include_str!("../../../../../db/migrations/20261203_0002_truth_run_context_observation.sql"),
        include_str!("../../../../../db/migrations/20261203_0003_manual_editorial_native_task_ownership.sql"),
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
    assert!(issue(issuer_pool, input).await.is_err());
}
