//! Existing PostgreSQL owner adapter. The native Temporal admission must
//! install the private SQL functions before any product action can use them.

use sqlx::{types::Json, PgPool};
use truth_domain::knowledge_schema_store::{
    KnowledgeSchemaCommitReceiptV1, KnowledgeSchemaCommitRequestV1,
    KnowledgeSchemaFailureV1 as Failure, KnowledgeSchemaReadRequestV1, KnowledgeSchemaReadResultV1,
};
use uuid::Uuid;

pub struct KnowledgeSchemaRun<'a> {
    pub run_id: Uuid,
    pub instance: &'a str,
    pub parent_run: &'a str,
    pub parent_start: &'a [u8],
    pub input_bytes: &'a [u8],
    pub tenant_id: &'a str,
}

pub async fn commit(
    pool: &PgPool,
    request: &KnowledgeSchemaCommitRequestV1,
    run: KnowledgeSchemaRun<'_>,
    dispatch_key: &str,
) -> Result<KnowledgeSchemaCommitReceiptV1, Failure> {
    request.validate(run.tenant_id)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let stored: Json<KnowledgeSchemaCommitReceiptV1> =
        sqlx::query_scalar("SELECT pipeline.commit_knowledge_schema_v2($1,$2,$3,$4,$5,$6)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(dispatch_key)
            .bind(run.instance)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
    stored.0.validate_for(request, dispatch_key)?;
    tx.commit().await.map_err(|_| Failure::OutcomeUnknown)?;
    Ok(stored.0)
}

pub async fn read(
    pool: &PgPool,
    request: &KnowledgeSchemaReadRequestV1,
    run: KnowledgeSchemaRun<'_>,
) -> Result<KnowledgeSchemaReadResultV1, Failure> {
    request.validate(run.tenant_id)?;
    let stored: Json<KnowledgeSchemaReadResultV1> =
        sqlx::query_scalar("SELECT pipeline.read_knowledge_schema_v2($1,$2,$3,$4,$5)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
    stored.0.validate_for(request)?;
    Ok(stored.0)
}

fn db_error(error: sqlx::Error) -> Failure {
    if let Some(db) = error.as_database_error() {
        return match db.code().as_deref() {
            Some("AV001" | "42501") => Failure::AdmissionDenied,
            Some("P0002") => Failure::GovernancePending,
            Some("AV005" | "23505") => Failure::RevisionConflict,
            Some("AV003") => Failure::ReceiptInvalid,
            _ => Failure::PersistenceUnavailable,
        };
    }
    match error {
        sqlx::Error::Decode(_) | sqlx::Error::ColumnDecode { .. } => Failure::ReceiptInvalid,
        _ => Failure::PersistenceUnavailable,
    }
}
