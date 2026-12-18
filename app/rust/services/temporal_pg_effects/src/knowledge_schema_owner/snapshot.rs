use editorial_core::astro_snapshot::pinned::{DraftSelection, SnapshotFailure as F, SnapshotRef};
use postgres_store::knowledge_schema_store::KnowledgeSchemaRun;
use sqlx::{types::Json, PgPool};

fn failure(error: sqlx::Error) -> F {
    match error.as_database_error().and_then(|e| e.code()).as_deref() {
        Some("AV001" | "42501") => F::AdmissionDenied,
        Some("P0002" | "40001" | "23505") => F::Pending,
        Some("AV004") => F::TooLarge,
        Some("AV005" | "AV006") => F::MissingRevision,
        _ => F::StorageUnavailable,
    }
}
pub(super) async fn pin(
    pool: &PgPool,
    request: &DraftSelection,
    run: KnowledgeSchemaRun<'_>,
    dispatch: &str,
) -> Result<SnapshotRef, F> {
    request.validate(run.tenant_id)?;
    let build = std::env::var("WORKER_BUILD_ID").map_err(|_| F::StorageUnavailable)?;
    let mut tx = pool.begin().await.map_err(failure)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await
        .map_err(failure)?;
    let Json(receipt): Json<SnapshotRef> =
        sqlx::query_scalar("SELECT pipeline.pin_astro_snapshot_v1($1,$2,$3,$4,$5,$6,$7)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(dispatch)
            .bind(run.instance)
            .bind(&build)
            .fetch_one(&mut *tx)
            .await
            .map_err(failure)?;
    if receipt.scope != request.scope
        || receipt.plan_revision != request.plan_revision
        || receipt.design_revision != request.design_revision
        || receipt.builder_source_sha != build
        || receipt.snapshot_key != dispatch
        || receipt.validate().is_err()
    {
        return Err(F::ReceiptInvalid);
    }
    tx.commit().await.map_err(failure)?;
    Ok(receipt)
}
