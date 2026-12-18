use super::*;
use editorial_core::media_library::versions::*;
use operation_protocol::OperationRef;

pub(crate) struct RegisterMedia;
impl Operation for RegisterMedia {
    type Input = AuthorizedMediaRegistration;
    type Output = AssetVersionRef;
    type Failure = Failure;
    fn contract() -> OperationContract {
        let mut op = contract(
            "media.library.commit",
            "postgres_store",
            &[("input", "media.library.registration")],
            ("output", "media.library.version_ref"),
            Some("postgres.media.library.commit_v2"),
        );
        op.reference = OperationRef {
            id: "media.library.commit".into(),
            revision: 2,
        };
        op
    }
}
pub(crate) struct FilterMedia;
impl Operation for FilterMedia {
    type Input = MediaLibraryFilter;
    type Output = AssetPage;
    type Failure = Failure;
    fn contract() -> OperationContract {
        let mut op = contract(
            "media.library.list",
            "postgres_store",
            &[("input", "media.library.filter")],
            ("output", "media.library.asset_page"),
            Some("postgres.media.library.list_v2"),
        );
        op.reference = OperationRef {
            id: "media.library.list".into(),
            revision: 2,
        };
        op
    }
}
pub(crate) async fn filter_media(
    pool: &PgPool,
    request: &MediaLibraryFilter,
    run: KnowledgeSchemaRun<'_>,
) -> Result<AssetPage, Failure> {
    request.validate(run.tenant_id)?;
    let Json(page): Json<AssetPage> =
        sqlx::query_scalar("SELECT pipeline.list_media_library_v2($1,$2,$3,$4,$5)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
    page.validate_for(request)?;
    Ok(page)
}
pub(crate) struct LocateMedia;
impl Operation for LocateMedia {
    type Input = AssetVersionQuery;
    type Output = AssetUsagePage;
    type Failure = Failure;
    fn contract() -> OperationContract {
        let mut op = contract(
            "media.library.usage",
            "postgres_store",
            &[("input", "media.library.version_query")],
            ("output", "media.library.placement_page"),
            Some("postgres.media.library.usage_v2"),
        );
        op.reference = OperationRef {
            id: "media.library.usage".into(),
            revision: 2,
        };
        op
    }
}
pub(crate) async fn locate_media(
    pool: &PgPool,
    request: &AssetVersionQuery,
    run: KnowledgeSchemaRun<'_>,
) -> Result<AssetUsagePage, Failure> {
    request.validate(run.tenant_id)?;
    let Json(page): Json<AssetUsagePage> =
        sqlx::query_scalar("SELECT pipeline.read_media_usage_v2($1,$2,$3,$4,$5)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
    page.validate_for(request)?;
    Ok(page)
}

pub(crate) async fn register_media(
    pool: &PgPool,
    request: &AuthorizedMediaRegistration,
    run: KnowledgeSchemaRun<'_>,
    dispatch: &str,
) -> Result<AssetVersionRef, Failure> {
    request.validate(run.tenant_id)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let Json(receipt): Json<MediaLibraryReceiptV1> =
        sqlx::query_scalar("SELECT pipeline.commit_media_library_v2($1,$2,$3,$4,$5,$6)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(dispatch)
            .bind(run.instance)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
    receipt.validate()?;
    if receipt.asset.draft != request.draft
        || receipt.asset.original.manifest.inspection != request.inspection
        || receipt.dispatch_key != dispatch
        || receipt.input_sha256 != sha256(run.input_bytes)
    {
        return Err(Failure::ReceiptMismatch);
    }
    let asset = receipt.asset;
    tx.commit().await.map_err(|_| Failure::OutcomeUnknown)?;
    Ok(AssetVersionRef {
        site: asset.draft.site,
        asset_key: asset.draft.asset_key,
        revision: asset.revision,
        content_hash: asset.original.manifest.inspection.content_hash,
        dispatch_key: receipt.dispatch_key,
        input_sha256: receipt.input_sha256,
    })
}
