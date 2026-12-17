//! Shared restricted native observation transaction. No arbitrary SQL input.
use planning_contracts::site_state::{
    SiteOverview, SiteOverviewQuery, SiteStateRequestV1, SiteStateSnapshotV1,
};
use sqlx::{types::Json, PgPool, Postgres, Transaction};
use truth_domain::observation_contract::{
    KnowledgeEvidencePageV1, KnowledgeEvidenceQueryV1, ObservationFailureV1 as Failure,
};
use uuid::Uuid;

pub struct ObservationRun<'a> {
    pub run_id: Uuid,
    pub instance: &'a str,
    pub parent_run: &'a str,
    pub plan_hash: &'a str,
    pub parent_start: &'a [u8],
    pub input_bytes: &'a [u8],
}

async fn read_transaction(pool: &PgPool) -> Result<Transaction<'_, Postgres>, Failure> {
    let mut tx = pool.begin().await.map_err(read_error)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED READ WRITE")
        .execute(&mut *tx)
        .await
        .map_err(read_error)?;
    Ok(tx)
}

pub async fn read_site_state(
    pool: &PgPool,
    request: &SiteStateRequestV1,
    run: ObservationRun<'_>,
) -> Result<SiteStateSnapshotV1, Failure> {
    request.validate(&request.tenant_id)?;
    let context = request.context_key()?;
    let mut tx = read_transaction(pool).await?;
    let result: Json<SiteStateSnapshotV1> =
        sqlx::query_scalar("SELECT pipeline.read_site_state_for_run_v1($1,$2,$3,$4,$5,$6,$7,$8)")
            .bind(run.run_id)
            .bind(run.instance)
            .bind(&request.tenant_id)
            .bind(context.as_deref())
            .bind(run.parent_run)
            .bind(run.plan_hash)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .fetch_one(&mut *tx)
            .await
            .map_err(read_error)?;
    result.0.validate_for(request)?;
    tx.commit().await.map_err(read_error)?;
    Ok(result.0)
}

pub async fn read_site_overview(
    pool: &PgPool,
    request: &SiteOverviewQuery,
    run: ObservationRun<'_>,
) -> Result<SiteOverview, Failure> {
    let context = request.context(&request.tenant_id)?;
    let mut tx = read_transaction(pool).await?;
    let statement = if request.topic_key.is_none() {
        "SELECT pipeline.read_site_identity_for_run_v1($1,$2,$3,$4,$5,$6,$7,$8)"
    } else {
        "SELECT pipeline.read_site_state_for_run_v1($1,$2,$3,$4,$5,$6,$7,$8)"
    };
    let Json(result): Json<SiteOverview> = sqlx::query_scalar(statement)
        .bind(run.run_id)
        .bind(run.instance)
        .bind(&request.tenant_id)
        .bind(context)
        .bind(run.parent_run)
        .bind(run.plan_hash)
        .bind(run.parent_start)
        .bind(run.input_bytes)
        .fetch_one(&mut *tx)
        .await
        .map_err(read_error)?;
    let mut seen = std::collections::BTreeSet::new();
    if result.request != *request
        || result.project.as_ref().is_some_and(|s| {
            request.topic_key.is_some()
                || !s.matches_site(&request.tenant_id, &request.site_key)
                || Some(s.revision) != result.project_revision
        })
        || (request.topic_key.is_none()
            && (result.project_revision.is_none()
                || result.topic_revision.is_some()
                || !result.attempts.is_empty()))
        || !result.history_required
        || result.historical_coverage_complete
        || result.observed_at.is_empty()
        || result.attempts.len() > usize::from(request.page.limit)
        || result.attempts.iter().any(|a| {
            Uuid::parse_str(&a.request_id).is_err()
                || !seen.insert(&a.request_id)
                || a.operations.is_empty()
                || a.operations.len() > 64
                || request
                    .object
                    .as_ref()
                    .is_some_and(|k| a.object.as_ref() != Some(k))
                || request
                    .operation
                    .as_ref()
                    .is_some_and(|id| !a.operations.iter().any(|r| r.id.as_str() == id))
        })
        || result
            .next_after
            .as_ref()
            .is_some_and(|cursor| result.attempts.last().map(|r| &r.request_id) != Some(cursor))
    {
        return Err(Failure::EvidenceInvalid);
    }
    tx.commit().await.map_err(read_error)?;
    Ok(result)
}

pub async fn query_knowledge_evidence(
    pool: &PgPool,
    request: &KnowledgeEvidenceQueryV1,
    run: ObservationRun<'_>,
) -> Result<KnowledgeEvidencePageV1, Failure> {
    request.validate(&request.scope.tenant_id)?;
    let mut tx = read_transaction(pool).await?;
    let result: Json<KnowledgeEvidencePageV1> = sqlx::query_scalar(
        "SELECT pipeline.read_knowledge_evidence_for_run_v1($1,$2,$3,$4,$5,$6,$7,$8)",
    )
    .bind(run.run_id)
    .bind(run.instance)
    .bind(&request.scope.tenant_id)
    .bind(&request.scope.context_key)
    .bind(run.parent_run)
    .bind(run.plan_hash)
    .bind(run.parent_start)
    .bind(run.input_bytes)
    .fetch_one(&mut *tx)
    .await
    .map_err(read_error)?;
    result.0.validate_for(request)?;
    tx.commit().await.map_err(read_error)?;
    Ok(result.0)
}

fn read_error(error: sqlx::Error) -> Failure {
    if let Some(db) = error.as_database_error() {
        return match db.code().as_deref() {
            Some("AV001" | "42501") => Failure::ReadDenied,
            Some("P0002") => Failure::GovernancePending,
            Some("AV002") => Failure::NotFound,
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
