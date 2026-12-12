// A17 is now a database cutover guard. The complete physical publication
// proof lives in the signed Astro PG/Temporal fixture, not a second renderer.
#[cfg(feature = "e2e")]
#[tokio::test]
#[serial]
async fn publishing_a17_retired_page_writers_absent_and_history_preserved() {
    let pg = PostgresHarness::start().await.unwrap();
    let pool = &pg.pool;
    let retired: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_proc p JOIN pg_namespace n ON n.oid=p.pronamespace
         WHERE n.nspname='pipeline' AND p.proname IN (
           'record_publishing_admission_v1','finalize_publishing_release_v1',
           'require_publishing_rollback_v1','reserve_publishing_rollback_v1',
           'record_publishing_rollback_v1','lock_publishing_cms_state_v1')")
        .fetch_one(pool).await.unwrap();
    assert_eq!(retired, 0);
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
    let site_writers: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_proc p JOIN pg_namespace n ON n.oid=p.pronamespace
         WHERE n.nspname='pipeline' AND p.proname IN (
           'record_astro_publishing_admission_v1','reserve_publishing_delivery_v1',
           'record_publishing_delivery_v1','record_publishing_verification_v1',
           'finalize_astro_publishing_release_v1')")
        .fetch_one(pool).await.unwrap();
    assert_eq!(site_writers, 5);
    eprintln!("CI_ASTRO_ONLY_PUBLICATION_WRITERS=PASS historical_ledgers_retained");
}
