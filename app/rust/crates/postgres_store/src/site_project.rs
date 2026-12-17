//! Site metadata on the existing restricted PostgreSQL owner.
use crate::knowledge_schema_store::{db_error, KnowledgeSchemaRun};
use planning_contracts::page_route::{
    PageRouteCommitV1, PageRouteReceiptV1, PageRouteSelectorV1, PageRouteStateV1,
};
use planning_contracts::site_identity::{SiteIdentitySpec, SiteSettingsPatch, SiteSnapshot};
use planning_contracts::site_inventory::{SiteInventoryPageV1, SiteInventoryRequestV1};
use planning_contracts::site_project::{
    SiteProjectCommitV1, SiteProjectListV1, SiteProjectPageV1, SiteProjectReceiptV1,
    SiteTopicCommitV1, SiteTopicListV1, SiteTopicPageV1, SiteTopicReceiptV1, SiteTopicRevision,
    TopicRevisionPatch,
};
use planning_contracts::{site_plan_read::SitePlanReadV1, SiteSnapshotV1};
use sqlx::{types::Json, PgPool};
use truth_domain::knowledge_schema_store::KnowledgeSchemaFailureV1 as Failure;

pub async fn create_site_project(
    pool: &PgPool,
    request: &SiteIdentitySpec,
    run: KnowledgeSchemaRun<'_>,
    dispatch: &str,
) -> Result<SiteSnapshot, Failure> {
    request.validate(run.tenant_id)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let Json(snapshot): Json<SiteSnapshot> =
        sqlx::query_scalar("SELECT pipeline.create_site_project_v1($1,$2,$3,$4,$5,$6)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(dispatch)
            .bind(run.instance)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
    request.check_snapshot(&snapshot)?;
    tx.commit().await.map_err(|_| Failure::OutcomeUnknown)?;
    Ok(snapshot)
}

pub async fn edit_site_project(
    pool: &PgPool,
    request: &SiteSettingsPatch,
    run: KnowledgeSchemaRun<'_>,
    dispatch: &str,
) -> Result<SiteSnapshot, Failure> {
    request.validate(run.tenant_id)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let Json(snapshot): Json<SiteSnapshot> =
        sqlx::query_scalar("SELECT pipeline.commit_site_project_v2($1,$2,$3,$4,$5,$6)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(dispatch)
            .bind(run.instance)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
    request.check_snapshot(&snapshot)?;
    tx.commit().await.map_err(|_| Failure::OutcomeUnknown)?;
    Ok(snapshot)
}

pub async fn commit_site_project(
    pool: &PgPool,
    request: &SiteProjectCommitV1,
    run: KnowledgeSchemaRun<'_>,
    dispatch: &str,
) -> Result<SiteProjectReceiptV1, Failure> {
    request.validate(run.tenant_id)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let receipt: Json<SiteProjectReceiptV1> =
        sqlx::query_scalar("SELECT pipeline.commit_site_project_v1($1,$2,$3,$4,$5,$6)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(dispatch)
            .bind(run.instance)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
    receipt.0.validate_for(request, dispatch)?;
    tx.commit().await.map_err(|_| Failure::OutcomeUnknown)?;
    Ok(receipt.0)
}

pub async fn list_site_projects(
    pool: &PgPool,
    request: &SiteProjectListV1,
    run: KnowledgeSchemaRun<'_>,
) -> Result<SiteProjectPageV1, Failure> {
    request.validate(run.tenant_id)?;
    let result: Json<SiteProjectPageV1> =
        sqlx::query_scalar("SELECT pipeline.list_site_projects_v1($1,$2,$3,$4,$5)")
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
pub async fn commit_site_topic(
    pool: &PgPool,
    request: &SiteTopicCommitV1,
    run: KnowledgeSchemaRun<'_>,
    dispatch: &str,
) -> Result<SiteTopicReceiptV1, Failure> {
    request.validate(run.tenant_id)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let receipt: Json<SiteTopicReceiptV1> =
        sqlx::query_scalar("SELECT pipeline.commit_site_topic_v1($1,$2,$3,$4,$5,$6)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(dispatch)
            .bind(run.instance)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
    receipt.0.validate_for(request, dispatch)?;
    tx.commit().await.map_err(|_| Failure::OutcomeUnknown)?;
    Ok(receipt.0)
}

pub async fn commit_site_topic_v2(
    pool: &PgPool,
    request: &TopicRevisionPatch,
    run: KnowledgeSchemaRun<'_>,
    dispatch: &str,
) -> Result<SiteTopicRevision, Failure> {
    request.validate(run.tenant_id)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let receipt: Json<SiteTopicRevision> =
        sqlx::query_scalar("SELECT pipeline.commit_site_topic_v2($1,$2,$3,$4,$5,$6)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(dispatch)
            .bind(run.instance)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
    receipt.0.validate_for(request, dispatch)?;
    tx.commit().await.map_err(|_| Failure::OutcomeUnknown)?;
    Ok(receipt.0)
}

pub async fn list_site_topics(
    pool: &PgPool,
    request: &SiteTopicListV1,
    run: KnowledgeSchemaRun<'_>,
) -> Result<SiteTopicPageV1, Failure> {
    request.validate(run.tenant_id)?;
    let result: Json<SiteTopicPageV1> =
        sqlx::query_scalar("SELECT pipeline.list_site_topics_v1($1,$2,$3,$4,$5)")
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

pub async fn read_site_plan(
    pool: &PgPool,
    request: &SitePlanReadV1,
    run: KnowledgeSchemaRun<'_>,
) -> Result<SiteSnapshotV1, Failure> {
    request.validate(run.tenant_id)?;
    let result: Json<SiteSnapshotV1> =
        sqlx::query_scalar("SELECT pipeline.read_site_plan_v1($1,$2,$3,$4,$5)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
    request.validate_snapshot(&result.0)?;
    Ok(result.0)
}

pub async fn read_site_inventory(
    pool: &PgPool,
    request: &SiteInventoryRequestV1,
    run: KnowledgeSchemaRun<'_>,
) -> Result<SiteInventoryPageV1, Failure> {
    request.validate(run.tenant_id)?;
    let result: Json<SiteInventoryPageV1> =
        sqlx::query_scalar("SELECT pipeline.read_site_inventory_v1($1,$2,$3,$4,$5)")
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

pub async fn commit_page_route(
    pool: &PgPool,
    request: &PageRouteCommitV1,
    run: KnowledgeSchemaRun<'_>,
    dispatch: &str,
) -> Result<PageRouteReceiptV1, Failure> {
    request.validate(run.tenant_id)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let receipt: Json<PageRouteReceiptV1> =
        sqlx::query_scalar("SELECT pipeline.commit_page_route_v1($1,$2,$3,$4,$5,$6)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(dispatch)
            .bind(run.instance)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
    receipt.0.validate_for(request, dispatch)?;
    tx.commit().await.map_err(|_| Failure::OutcomeUnknown)?;
    Ok(receipt.0)
}

pub async fn read_page_route(
    pool: &PgPool,
    request: &PageRouteSelectorV1,
    run: KnowledgeSchemaRun<'_>,
) -> Result<PageRouteStateV1, Failure> {
    request.validate(run.tenant_id)?;
    let result: Json<PageRouteStateV1> =
        sqlx::query_scalar("SELECT pipeline.read_page_route_v1($1,$2,$3,$4,$5)")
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
