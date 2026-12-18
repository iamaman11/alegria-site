use super::*;
use editorial_core::cms_content::batch::*;
use operation_protocol::OperationRef;

pub(crate) struct CommitContentBatch;
impl Operation for CommitContentBatch {
    type Input = ContentBatch;
    type Output = BatchReceipt;
    type Failure = Failure;
    fn contract() -> OperationContract {
        let mut op = contract(
            "cms.content.commit",
            "postgres_store",
            &[("input", "cms.content.batch")],
            ("output", "cms.content.batch_receipt"),
            Some("postgres.cms.content.commit_v2"),
        );
        op.reference = OperationRef {
            id: "cms.content.commit".into(),
            revision: 2,
        };
        op
    }
}

pub(crate) struct RequestContentReview;
impl Operation for RequestContentReview {
    type Input = RequestReview;
    type Output = EditorialReceipt;
    type Failure = Failure;
    fn contract() -> OperationContract {
        let mut op = contract(
            "cms.content.request_review",
            "postgres_store",
            &[("input", "cms.content.assessment")],
            ("output", "cms.content.editorial_receipt"),
            Some("postgres.cms.content.request_review"),
        );
        op.reference.revision = 1;
        op
    }
}

pub(crate) struct DecideContentReview;
impl Operation for DecideContentReview {
    type Input = ReviewDecision;
    type Output = EditorialReceipt;
    type Failure = Failure;
    fn contract() -> OperationContract {
        let mut op = contract(
            "cms.content.review",
            "postgres_store",
            &[("input", "cms.content.decision")],
            ("output", "cms.content.editorial_receipt"),
            Some("postgres.cms.content.review_v2"),
        );
        op.reference = OperationRef {
            id: "cms.content.review".into(),
            revision: 2,
        };
        op
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedItem {
    outcome: ItemReceipt,
    reused: bool,
    evidence: Option<Vec<ResolvedEvidence>>,
}

pub(crate) async fn commit_content_batch(
    pool: &PgPool,
    request: &ContentBatch,
    run: KnowledgeSchemaRun<'_>,
    dispatch: &str,
) -> Result<BatchReceipt, Failure> {
    request.validate(run.tenant_id)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let stmt = "SELECT pipeline.commit_cms_content_v2($1,$2,$3,$4,$5,$6,$7)";
    let Json(bases): Json<Vec<Option<PageContentV1>>> = {
        sqlx::query_scalar(stmt)
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(dispatch)
            .bind(run.instance)
            // Prepare immutable bases under the same ordered locks as the write.
            .bind(None::<Json<Vec<Option<PageContentV1>>>>)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?
    };
    if bases.len() != request.items.len() {
        return Err(Failure::ReceiptInvalid);
    }
    let mut docs = Vec::new();
    for (item, base) in request.items.iter().zip(bases) {
        docs.push(match (&item.change, base) {
            (CmsContentWriteV1::Full(full), None) => Some(full.clone()),
            (CmsContentWriteV1::Patch(patch), Some(doc)) => {
                Some(patch.materialize(&doc, run.tenant_id)?)
            }
            (CmsContentWriteV1::Patch(_), None) => None,
            _ => return Err(Failure::ReceiptInvalid),
        });
    }
    let derived: Vec<_> = request
        .items
        .iter()
        .zip(&docs)
        .map(|(item, doc)| match item.change {
            CmsContentWriteV1::Full(_) => None,
            CmsContentWriteV1::Patch(_) => doc.as_ref().map(|d| &d.content),
        })
        .collect();
    let Json(rows): Json<Vec<SavedItem>> = sqlx::query_scalar(stmt)
        .bind(run.run_id)
        .bind(run.parent_run)
        .bind(run.parent_start)
        .bind(run.input_bytes)
        .bind(dispatch)
        .bind(run.instance)
        .bind(Json(derived))
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
    if rows.len() != request.items.len() {
        return Err(Failure::ReceiptInvalid);
    }
    let mut items = Vec::new();
    for ((item, doc), row) in request.items.iter().zip(docs).zip(rows) {
        let receipt = row.outcome;
        if item.page().page_key != receipt.page_key
            || receipt.item_sha256.len() != 64
            || !receipt.item_sha256.bytes().all(|b| b.is_ascii_hexdigit())
            || (receipt.outcome == Outcome::Saved && !row.reused) != row.evidence.is_some()
            || receipt.outcome == Outcome::Saved
                && (receipt.revision_id.is_none() || receipt.revision_id.as_deref() == item.base())
            || receipt.outcome == Outcome::Excluded && item.context.manual
        {
            return Err(Failure::ReceiptInvalid);
        }
        if let Some(evidence) = row.evidence {
            let commit = doc.ok_or(Failure::ReceiptInvalid)?;
            if receipt.outcome != Outcome::Saved || commit.reason != receipt.reason {
                return Err(Failure::ReceiptInvalid);
            }
            verify_evidence(&commit, evidence, run.tenant_id, false)?;
        }
        items.push(receipt);
    }
    tx.commit().await.map_err(|_| Failure::OutcomeUnknown)?;
    Ok(BatchReceipt {
        tenant_id: request.tenant_id.clone(),
        site_key: request.site_key.clone(),
        batch_id: request.batch_id.clone(),
        items,
    })
}

async fn process_review(
    pool: &PgPool,
    request: CmsContentReviewV1,
    context: ReviewContext,
    run: KnowledgeSchemaRun<'_>,
    dispatch: &str,
    stmt: &'static str,
) -> Result<EditorialReceipt, Failure> {
    let mut tx = pool.begin().await.map_err(db_error)?;
    let Json(result): Json<EditorialReceipt> = sqlx::query_scalar(stmt)
        .bind(run.run_id)
        .bind(run.parent_run)
        .bind(run.parent_start)
        .bind(run.input_bytes)
        .bind(dispatch)
        .bind(run.instance)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
    result
        .receipt
        .validate_for(&request, dispatch, &sha256(run.input_bytes))?;
    if result.context != context {
        return Err(Failure::ReceiptInvalid);
    }
    tx.commit().await.map_err(|_| Failure::OutcomeUnknown)?;
    Ok(result)
}

pub(crate) async fn request_content_review(
    pool: &PgPool,
    request: &RequestReview,
    run: KnowledgeSchemaRun<'_>,
    dispatch: &str,
) -> Result<EditorialReceipt, Failure> {
    request.validate(run.tenant_id)?;
    process_review(
        pool,
        request.review(),
        ReviewContext {
            authorized_role: "requester".into(),
            assessment_refs: request.assessment_refs.clone(),
            comments: request.comments.clone(),
            previous_event: None,
        },
        run,
        dispatch,
        "SELECT pipeline.request_cms_review_v1($1,$2,$3,$4,$5,$6)",
    )
    .await
}

pub(crate) async fn decide_content_review(
    pool: &PgPool,
    request: &ReviewDecision,
    run: KnowledgeSchemaRun<'_>,
    dispatch: &str,
) -> Result<EditorialReceipt, Failure> {
    request.validate(run.tenant_id)?;
    process_review(
        pool,
        request.review(),
        ReviewContext {
            authorized_role: "reviewer".into(),
            assessment_refs: vec![],
            comments: vec![],
            previous_event: Some(request.previous_event.clone()),
        },
        run,
        dispatch,
        "SELECT pipeline.review_cms_content_v2($1,$2,$3,$4,$5,$6)",
    )
    .await
}
