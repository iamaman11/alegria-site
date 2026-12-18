//! Expanded history is versioned independently of the original strict readers.
use super::*;
use editorial_core::cms_content::{
    batch::{ContentHistory, ReviewHistory},
    compare::{CompareSnapshots, ContentDiff, SavedPair, SnapshotPair},
};
use operation_protocol::{OperationRef, OwnerPureOperation};

async fn query<T: serde::de::DeserializeOwned + Send + Unpin + 'static>(
    pool: &PgPool,
    run: &KnowledgeSchemaRun<'_>,
    sql: &'static str,
) -> Result<T, Failure> {
    let Json(result): Json<T> = sqlx::query_scalar(sql)
        .bind(run.run_id)
        .bind(run.parent_run)
        .bind(run.parent_start)
        .bind(run.input_bytes)
        .bind(run.instance)
        .fetch_one(pool)
        .await
        .map_err(db_error)?;
    Ok(result)
}

pub(crate) struct ContentHistoryV2;
impl Operation for ContentHistoryV2 {
    type Input = CmsContentHistoryV1;
    type Output = ContentHistory;
    type Failure = Failure;
    fn contract() -> OperationContract {
        let mut op = contract(
            "cms.content.history",
            "postgres_store",
            &[("input", "cms.content.history_request")],
            ("output", "cms.content.history_with_origins"),
            Some("postgres.cms.content.history"),
        );
        op.reference = OperationRef {
            id: "cms.content.history".into(),
            revision: 2,
        };
        op
    }
}

pub(crate) async fn list_cms_content_history_v2(
    pool: &PgPool,
    request: &CmsContentHistoryV1,
    run: KnowledgeSchemaRun<'_>,
) -> Result<ContentHistory, Failure> {
    request.validate(run.tenant_id)?;
    let result: ContentHistory = query(
        pool,
        &run,
        "SELECT pipeline.list_cms_content_history_v2($1,$2,$3,$4,$5)",
    )
    .await?;
    result.history.validate_for(request)?;
    if result.origins.keys().any(|id| {
        !result
            .history
            .entries
            .iter()
            .any(|entry| &entry.revision_id == id)
    }) {
        return Err(Failure::ReceiptInvalid);
    }
    Ok(result)
}

pub(crate) struct ReviewHistoryV2;
impl Operation for ReviewHistoryV2 {
    type Input = CmsContentReviewHistoryV1;
    type Output = ReviewHistory;
    type Failure = Failure;
    fn contract() -> OperationContract {
        let mut op = contract(
            "cms.content.review_history",
            "postgres_store",
            &[("input", "cms.content.review_history_request")],
            ("output", "cms.content.history_with_contexts"),
            Some("postgres.cms.content.review_history"),
        );
        op.reference = OperationRef {
            id: "cms.content.review_history".into(),
            revision: 2,
        };
        op
    }
}

pub(crate) async fn list_cms_content_review_history_v2(
    pool: &PgPool,
    request: &CmsContentReviewHistoryV1,
    run: KnowledgeSchemaRun<'_>,
) -> Result<ReviewHistory, Failure> {
    request.validate(run.tenant_id)?;
    let result: ReviewHistory = query(
        pool,
        &run,
        "SELECT pipeline.list_cms_content_review_history_v2($1,$2,$3,$4,$5)",
    )
    .await?;
    result.history.validate_for(request)?;
    if result.contexts.keys().any(|id| {
        !result
            .history
            .entries
            .iter()
            .any(|entry| &entry.receipt.dispatch_key == id)
    }) {
        return Err(Failure::ReceiptInvalid);
    }
    Ok(result)
}

pub(crate) struct CompareSavedContent;
impl Operation for CompareSavedContent {
    type Input = SavedPair;
    type Output = ContentDiff;
    type Failure = Failure;
    fn contract() -> OperationContract {
        let mut op = contract(
            "cms.content.compare_saved",
            "postgres_store",
            &[("input", "cms.content.saved_pair")],
            ("output", "cms.content.diff"),
            Some("postgres.cms.content.compare_saved"),
        );
        op.reference.revision = 1;
        op
    }
}

pub(crate) async fn compare_saved_content_v1(
    pool: &PgPool,
    request: &SavedPair,
    run: KnowledgeSchemaRun<'_>,
) -> Result<ContentDiff, Failure> {
    request.validate(run.tenant_id)?;
    let pair: SnapshotPair = query(
        pool,
        &run,
        "SELECT pipeline.compare_saved_content_v1($1,$2,$3,$4,$5)",
    )
    .await?;
    request.check(&pair, run.tenant_id)?;
    CompareSnapshots::evaluate(&pair)
}
