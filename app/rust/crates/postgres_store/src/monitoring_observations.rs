//! SQL adapter for immutable monitoring measurements and scoped history.
use planning_contracts::monitoring::{
    DataForSeoProjectionRequestV1, MonitoringFailureV1 as Failure, MonitoringObservationPageV1,
    MonitoringPersistReceiptV1, MonitoringPersistRequestV1, MonitoringQueryRequestV1,
    MonitoringRevisionObservationV1, MonitoringRevisionRequestV1,
};
use sqlx::{types::Json, PgPool};
use uuid::Uuid;

pub struct MonitoringRun<'a> {
    pub run_id: Uuid,
    pub instance: &'a str,
    pub parent_run: &'a str,
    pub parent_start: &'a [u8],
    pub input_bytes: &'a [u8],
    pub dispatch_key: &'a str,
}

pub async fn persist(
    pool: &PgPool,
    request: &MonitoringPersistRequestV1,
    run: MonitoringRun<'_>,
) -> Result<MonitoringPersistReceiptV1, Failure> {
    request.validate(&request.scope.tenant_id)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let result: Json<MonitoringPersistReceiptV1> =
        sqlx::query_scalar("SELECT pipeline.persist_monitoring_observations_v2($1,$2,$3,$4,$5,$6)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.dispatch_key)
            .bind(run.instance)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
    result.0.validate_for(request, run.dispatch_key)?;
    tx.commit().await.map_err(db_error)?;
    Ok(result.0)
}

pub async fn project_dataforseo(
    pool: &PgPool,
    request: &DataForSeoProjectionRequestV1,
    run: MonitoringRun<'_>,
) -> Result<MonitoringPersistRequestV1, Failure> {
    request.validate(&request.scope.tenant_id)?;
    let result: Json<MonitoringPersistRequestV1> =
        sqlx::query_scalar("SELECT pipeline.project_monitoring_dataforseo_v1($1,$2,$3,$4,$5)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
    request.validate_output(&result.0)?;
    Ok(result.0)
}

pub async fn project_dataforseo_fresh(
    pool: &PgPool,
    request: &DataForSeoProjectionRequestV1,
    run: MonitoringRun<'_>,
    observation: &[u8],
) -> Result<MonitoringPersistRequestV1, Failure> {
    request.validate(&request.scope.tenant_id)?;
    let result: Json<MonitoringPersistRequestV1> = sqlx::query_scalar(
        "SELECT pipeline.project_monitoring_dataforseo_fresh_v1($1,$2,$3,$4,$5,$6)",
    )
    .bind(run.run_id)
    .bind(run.parent_run)
    .bind(run.parent_start)
    .bind(run.input_bytes)
    .bind(observation)
    .bind(run.instance)
    .fetch_one(pool)
    .await
    .map_err(db_error)?;
    request.validate_output(&result.0)?;
    Ok(result.0)
}

pub async fn resolve_revision(
    pool: &PgPool,
    request: &MonitoringRevisionRequestV1,
    run: MonitoringRun<'_>,
) -> Result<MonitoringRevisionObservationV1, Failure> {
    request.validate(&request.scope.tenant_id)?;
    let result: Json<MonitoringRevisionObservationV1> =
        sqlx::query_scalar("SELECT pipeline.resolve_monitoring_revision_v1($1,$2,$3,$4,$5)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
    result.0.validate_for(request)?;
    Ok(result.0)
}

pub async fn query(
    pool: &PgPool,
    request: &MonitoringQueryRequestV1,
    run: MonitoringRun<'_>,
) -> Result<MonitoringObservationPageV1, Failure> {
    request.validate(&request.scope.tenant_id)?;
    let result: Json<MonitoringObservationPageV1> =
        sqlx::query_scalar("SELECT pipeline.query_monitoring_observations_v2($1,$2,$3,$4,$5,$6)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.dispatch_key)
            .bind(run.instance)
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
    result.0.validate_for(request)?;
    Ok(result.0)
}

fn db_error(error: sqlx::Error) -> Failure {
    if let Some(db) = error.as_database_error() {
        return match db.code().as_deref() {
            Some("AV001" | "42501") => Failure::AdmissionDenied,
            Some("P0002") => Failure::GovernancePending,
            Some("AV005") => Failure::ConflictingMeasurement,
            Some("AV003") => Failure::EvidenceInvalid,
            Some("AV004") => Failure::ResultTooLarge,
            _ => Failure::DatabaseUnavailable,
        };
    }
    match error {
        sqlx::Error::Decode(_) | sqlx::Error::ColumnDecode { .. } => Failure::EvidenceInvalid,
        _ => Failure::DatabaseUnavailable,
    }
}
