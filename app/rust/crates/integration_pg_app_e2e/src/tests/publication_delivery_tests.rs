// A17 is now a database cutover guard. The complete physical publication
// proof lives in the signed Astro PG/Temporal fixture, not a second renderer.
#[cfg(feature = "e2e")]
#[tokio::test]
#[serial]
async fn publishing_a17_retired_page_writers_absent_and_history_preserved() {
    let pg = PostgresHarness::start().await.unwrap();
    let pool = &pg.pool;
    // The small app harness deliberately does not install all post-baseline
    // migrations. Exercise the exact historical writer schema, then the
    // cutover migration. The full Astro owner test applies the same cutover
    // after the complete site schema and checks the five active writers.
    for migration in [
        include_str!("../../../../../db/migrations/20261204_0013_native_cms_review_transactions.sql"),
        include_str!("../../../../../db/migrations/20261204_0015_native_publishing_admission.sql"),
    ] {
        sqlx::raw_sql(migration).execute(pool).await.unwrap();
    }
    let before: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_proc p JOIN pg_namespace n ON n.oid=p.pronamespace
         WHERE n.nspname='pipeline' AND p.proname IN (
           'record_publishing_admission_v1','finalize_publishing_release_v1',
           'require_publishing_rollback_v1','reserve_publishing_rollback_v1',
           'record_publishing_rollback_v1')")
        .fetch_one(pool).await.unwrap();
    assert_eq!(before, 5);
    sqlx::raw_sql(include_str!("../../../../../db/migrations/20261211_0010_retire_page_publication.sql"))
        .execute(pool).await.unwrap();
    let retired: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_proc p JOIN pg_namespace n ON n.oid=p.pronamespace
         WHERE n.nspname='pipeline' AND p.proname IN (
           'record_publishing_admission_v1','finalize_publishing_release_v1',
           'require_publishing_rollback_v1','reserve_publishing_rollback_v1',
           'record_publishing_rollback_v1')")
        .fetch_one(pool).await.unwrap();
    assert_eq!(retired, 0);
    let lock_retained: bool = sqlx::query_scalar(
        "SELECT to_regprocedure('pipeline.lock_publishing_cms_state_v1(text,text)') IS NOT NULL")
        .fetch_one(pool).await.unwrap();
    assert!(lock_retained, "shared CMS transactional row lock must remain");
    for table in [
        "pipeline.publishing_release_admissions_v1",
        "pipeline.publishing_delivery_attempts_v1",
        "pipeline.publishing_delivery_receipts_v1",
        "pipeline.publishing_verification_receipts_v1",
        "pipeline.publishing_finalizations_v1",
        "pipeline.publishing_rollback_attempts_v1",
        "pipeline.publishing_rollback_receipts_v1",
    ] {
        let exists: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
            .bind(table).fetch_one(pool).await.unwrap();
        assert!(exists, "historical ledger missing: {table}");
    }
    eprintln!("CI_ASTRO_LEGACY_WRITERS_REMOVED=PASS historical_ledgers_retained");
}
