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
                               content_hash,tenant_id,final_url)
         VALUES ($1,'example.test','html',200,$2,$3,$4,$5,$1) RETURNING id",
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
        "INSERT INTO raw.sections(page_id,content_md,content_hash,tenant_id)
         VALUES ($1,$2,$3,$4) RETURNING id",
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
