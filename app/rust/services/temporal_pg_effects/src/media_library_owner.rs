//! Existing PostgreSQL owner persists metadata only; publication owns bytes.
use editorial_core::media_library::{
    MediaAssetDraftV1, MediaLibraryFailureV1 as Failure, MediaLibraryListV1, MediaLibraryPageV1,
    MediaLibraryReadV1, MediaLibraryReceiptV1, MediaLibraryStateV1, MediaUsagePageV1,
    MediaUsageRequestV1,
};
use operation_protocol::{Operation, OperationContract};
use postgres_store::knowledge_schema_store::KnowledgeSchemaRun;
use sha2::{Digest, Sha256};
use sqlx::{types::Json, PgPool};
use truth_domain::verified_support_contract::contract;

pub(crate) struct CommitMediaLibrary;

impl Operation for CommitMediaLibrary {
    type Input = MediaAssetDraftV1;
    type Output = MediaLibraryReceiptV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        contract(
            "media.library.commit",
            "postgres_store",
            &[("input", "media.library.commit_request")],
            ("output", "media.library.revision"),
            Some("postgres.media.library.commit"),
        )
    }
}

pub(crate) struct ReadMediaLibrary;

impl Operation for ReadMediaLibrary {
    type Input = MediaLibraryReadV1;
    type Output = MediaLibraryStateV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        contract(
            "media.library.read",
            "postgres_store",
            &[("input", "media.library.read_request")],
            ("output", "media.library.state"),
            Some("postgres.media.library.read"),
        )
    }
}

pub(crate) struct ListMediaLibrary;

impl Operation for ListMediaLibrary {
    type Input = MediaLibraryListV1;
    type Output = MediaLibraryPageV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        contract(
            "media.library.list",
            "postgres_store",
            &[("input", "media.library.list_request")],
            ("output", "media.library.page"),
            Some("postgres.media.library.list"),
        )
    }
}

pub(crate) struct ReadMediaUsage;

impl Operation for ReadMediaUsage {
    type Input = MediaUsageRequestV1;
    type Output = MediaUsagePageV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        contract(
            "media.library.usage",
            "postgres_store",
            &[("input", "media.library.usage_request")],
            ("output", "media.library.usage_page"),
            Some("postgres.media.library.usage"),
        )
    }
}

fn db_error(error: sqlx::Error) -> Failure {
    if let Some(db) = error.as_database_error() {
        let code = db.code();
        eprintln!(
            "MEDIA_LIBRARY_SQLSTATE={}",
            code.as_deref().unwrap_or("unknown")
        );
        return match code.as_deref() {
            Some("AV001" | "42501") => Failure::ScopeDenied,
            Some("AV005" | "23505") => Failure::RevisionConflict,
            Some("AV003") => Failure::ReceiptMismatch,
            Some("AV004") => Failure::ResultTooLarge,
            Some("AV006") => Failure::InvalidMaterializationReference,
            Some("P0002") => Failure::GovernancePending,
            _ => Failure::PersistenceUnavailable,
        };
    }
    match error {
        sqlx::Error::Decode(_) | sqlx::Error::ColumnDecode { .. } => Failure::ReceiptMismatch,
        _ => Failure::PersistenceUnavailable,
    }
}

fn sha256(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut result = String::with_capacity(64);
    for &byte in Sha256::digest(bytes).iter() {
        result.push(char::from(HEX[usize::from(byte >> 4)]));
        result.push(char::from(HEX[usize::from(byte & 15)]));
    }
    result
}

pub(crate) async fn commit_media(
    pool: &PgPool,
    request: &MediaAssetDraftV1,
    run: KnowledgeSchemaRun<'_>,
    dispatch: &str,
) -> Result<MediaLibraryReceiptV1, Failure> {
    request.validate(run.tenant_id)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let Json(receipt): Json<MediaLibraryReceiptV1> =
        sqlx::query_scalar("SELECT pipeline.commit_media_library_v1($1,$2,$3,$4,$5,$6)")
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
    if receipt.asset.draft != *request
        || receipt.dispatch_key != dispatch
        || receipt.input_sha256 != sha256(run.input_bytes)
    {
        return Err(Failure::ReceiptMismatch);
    }
    tx.commit().await.map_err(|_| Failure::OutcomeUnknown)?;
    Ok(receipt)
}

pub(crate) async fn read_media(
    pool: &PgPool,
    request: &MediaLibraryReadV1,
    run: KnowledgeSchemaRun<'_>,
) -> Result<MediaLibraryStateV1, Failure> {
    request.validate(run.tenant_id)?;
    let Json(result): Json<MediaLibraryStateV1> =
        sqlx::query_scalar("SELECT pipeline.read_media_library_v1($1,$2,$3,$4,$5)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
    if result.site != request.site
        || result.asset_key != request.asset_key
        || result.latest_revision.is_some_and(|revision| revision == 0)
    {
        return Err(Failure::ReceiptMismatch);
    }
    if let Some(selected) = &result.selected {
        selected.validate()?;
        if selected.asset.draft.site != request.site
            || selected.asset.draft.asset_key != request.asset_key
            || Some(selected.asset.revision) != request.revision.or(result.latest_revision)
            || result
                .latest_revision
                .is_none_or(|latest| latest < selected.asset.revision)
        {
            return Err(Failure::ReceiptMismatch);
        }
    } else if request.revision.is_none() && result.latest_revision.is_some() {
        return Err(Failure::ReceiptMismatch);
    }
    Ok(result)
}

pub(crate) async fn list_media(
    pool: &PgPool,
    request: &MediaLibraryListV1,
    run: KnowledgeSchemaRun<'_>,
) -> Result<MediaLibraryPageV1, Failure> {
    request.validate(run.tenant_id)?;
    let Json(result): Json<MediaLibraryPageV1> =
        sqlx::query_scalar("SELECT pipeline.list_media_library_v1($1,$2,$3,$4,$5)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
    result.validate_for(request)?;
    Ok(result)
}

pub(crate) async fn read_media_usage(
    pool: &PgPool,
    request: &MediaUsageRequestV1,
    run: KnowledgeSchemaRun<'_>,
) -> Result<MediaUsagePageV1, Failure> {
    request.validate(run.tenant_id)?;
    let Json(result): Json<MediaUsagePageV1> =
        sqlx::query_scalar("SELECT pipeline.read_media_usage_v1($1,$2,$3,$4,$5)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
    result.validate_for(request)?;
    Ok(result)
}

pub(crate) mod versions;
