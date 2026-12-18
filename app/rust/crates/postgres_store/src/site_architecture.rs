//! Function-only PostgreSQL access. Validate receipts before committing.
use crate::knowledge_schema_store::{db_error, KnowledgeSchemaRun};
use planning_contracts::site_architecture::{
    InventoryPage, InventoryQuery, PlanChange, PlanRevision, PlanViewPage, PlanViewQuery,
    RouteChange, SnapshotRef,
};
use sqlx::{types::Json, PgPool};
use truth_domain::knowledge_schema_store::KnowledgeSchemaFailureV1 as Failure;

pub(super) fn check_receipt(
    receipt: &PlanRevision,
    tenant: &str,
    site: &str,
    base: u64,
    dispatch: &str,
) -> Result<(), Failure> {
    if receipt.tenant_id != tenant
        || receipt.site_key != site
        || receipt.revision != base + 1
        || receipt.dispatch_key != dispatch
        || receipt.checksum.len() != 64
        || !receipt.checksum.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(Failure::ReceiptInvalid);
    }
    Ok(())
}

pub async fn commit_site_plan_v2(
    pool: &PgPool,
    request: &PlanChange,
    run: KnowledgeSchemaRun<'_>,
    dispatch: &str,
) -> Result<PlanRevision, Failure> {
    let projection = request.projection(run.tenant_id)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let Json(receipt): Json<PlanRevision> =
        sqlx::query_scalar("SELECT pipeline.commit_site_plan_v2($1,$2,$3,$4,$5,$6,$7)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(dispatch)
            .bind(run.instance)
            .bind(Json(projection))
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
    check_receipt(
        &receipt,
        run.tenant_id,
        &request.site_key,
        request.expected_revision,
        dispatch,
    )?;
    if receipt.route.is_some() {
        return Err(Failure::ReceiptInvalid);
    }
    tx.commit().await.map_err(|_| Failure::OutcomeUnknown)?;
    Ok(receipt)
}

pub async fn commit_page_route_v2(
    pool: &PgPool,
    request: &RouteChange,
    run: KnowledgeSchemaRun<'_>,
    dispatch: &str,
) -> Result<PlanRevision, Failure> {
    request.validate(run.tenant_id)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let Json(receipt): Json<PlanRevision> =
        sqlx::query_scalar("SELECT pipeline.commit_page_route_v2($1,$2,$3,$4,$5,$6)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(dispatch)
            .bind(run.instance)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
    check_receipt(
        &receipt,
        run.tenant_id,
        &request.site_key,
        request.expected_revision,
        dispatch,
    )?;
    let route = receipt.route.as_ref().ok_or(Failure::ReceiptInvalid)?;
    if route.page_key != request.page_key
        || route.old_path != request.expected_path
        || route.content_revision != request.expected_content_revision
        || route.action != request.action
    {
        return Err(Failure::ReceiptInvalid);
    }
    tx.commit().await.map_err(|_| Failure::OutcomeUnknown)?;
    Ok(receipt)
}

fn check_page(
    snapshot: &SnapshotRef,
    expected: Option<&SnapshotRef>,
    offset: u32,
    limit: u16,
    total: u64,
    count: usize,
    next: Option<u32>,
) -> Result<(), Failure> {
    let end = u64::from(offset) + count as u64;
    if snapshot.checksum.len() != 64
        || !snapshot.checksum.bytes().all(|b| b.is_ascii_hexdigit())
        || expected.is_some_and(|s| s != snapshot)
        || count > usize::from(limit)
        || end > total
        || (end < total && count == 0)
        || next != (end < total).then_some(end as u32)
    {
        return Err(Failure::ReceiptInvalid);
    }
    Ok(())
}

pub async fn read_site_plan_v2(
    pool: &PgPool,
    request: &PlanViewQuery,
    run: KnowledgeSchemaRun<'_>,
) -> Result<PlanViewPage, Failure> {
    request.validate(run.tenant_id)?;
    let Json(page): Json<PlanViewPage> =
        sqlx::query_scalar("SELECT pipeline.read_site_plan_v2($1,$2,$3,$4,$5)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
    if page.tenant_id != run.tenant_id
        || page.site_key != request.site_key
        || request
            .revision
            .is_some_and(|r| page.snapshot.revision != r)
    {
        return Err(Failure::ReceiptInvalid);
    }
    let count = page.pages.len() + page.assignments.len() + page.routes.len() + page.history.len();
    check_page(
        &page.snapshot,
        request.snapshot.as_ref(),
        request.offset,
        request.limit,
        page.total,
        count,
        page.next_offset,
    )?;
    Ok(page)
}

pub async fn read_site_inventory_v2(
    pool: &PgPool,
    request: &InventoryQuery,
    run: KnowledgeSchemaRun<'_>,
) -> Result<InventoryPage, Failure> {
    request.validate(run.tenant_id)?;
    let Json(page): Json<InventoryPage> =
        sqlx::query_scalar("SELECT pipeline.read_site_inventory_v2($1,$2,$3,$4,$5)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
    if page.tenant_id != run.tenant_id
        || page.site_key != request.site_key
        || page.items.iter().any(|row| {
            request
                .topic_key
                .as_ref()
                .is_some_and(|v| v != &row.topic_key)
                || request.locale.as_ref().is_some_and(|v| v != &row.locale)
                || request.market.as_ref().is_some_and(|v| v != &row.market)
        })
    {
        return Err(Failure::ReceiptInvalid);
    }
    check_page(
        &page.snapshot,
        request.snapshot.as_ref(),
        request.offset,
        request.limit,
        page.total,
        page.items.len(),
        page.next_offset,
    )?;
    Ok(page)
}
