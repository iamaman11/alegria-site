//! Authored CMS I/O on the existing restricted PG owner, not a new worker.
use editorial_core::cms_content::{
    CmsContentCommitV1, CmsContentCompareV1, CmsContentComparisonV1, CmsContentFailureV1,
    CmsContentHistoryPageV1, CmsContentHistoryV1, CmsContentReadV1, CmsContentReceiptV1,
    CmsContentReviewHistoryPageV1, CmsContentReviewHistoryV1, CmsContentReviewReceiptV1,
    CmsContentReviewV1, CmsContentStateV1, CmsContentWriteV1, ContentBlockBodyV1,
    ContentEvidenceV1, PageContentV1,
};
use operation_protocol::{owner_content_hash, Operation, OperationContract};
use postgres_store::knowledge_schema_store::{
    verified_record, FragmentMaterial, KnowledgeSchemaRun, VerifiedReadState,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use sqlx::{types::Json, PgPool};
use truth_domain::{
    knowledge_model::KnowledgeScopeV1,
    knowledge_schema_store::KnowledgeSchemaFailureV1 as Failure,
    operations::FactSourceV1,
    verified_knowledge_read::{VerifiedKnowledgeReadV1, VerifiedKnowledgeSelectionV1},
    verified_support_contract::contract,
};

pub(crate) struct CommitCmsContent;

impl Operation for CommitCmsContent {
    type Input = CmsContentWriteV1;
    type Output = CmsContentReceiptV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        contract(
            "cms.content.commit",
            "postgres_store",
            &[("input", "cms.content.commit_request")],
            ("output", "cms.content.receipt"),
            Some("postgres.cms.content.commit"),
        )
    }
}

pub(crate) struct ReadCmsContent;

impl Operation for ReadCmsContent {
    type Input = CmsContentReadV1;
    type Output = CmsContentStateV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        contract(
            "cms.content.read",
            "postgres_store",
            &[("input", "cms.content.read_request")],
            ("output", "cms.content.state"),
            Some("postgres.cms.content.read"),
        )
    }
}

pub(crate) struct ListCmsContentHistory;

impl Operation for ListCmsContentHistory {
    type Input = CmsContentHistoryV1;
    type Output = CmsContentHistoryPageV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        contract(
            "cms.content.history",
            "postgres_store",
            &[("input", "cms.content.history_request")],
            ("output", "cms.content.history_page"),
            Some("postgres.cms.content.history"),
        )
    }
}

pub(crate) struct ReviewCmsContent;

impl Operation for ReviewCmsContent {
    type Input = CmsContentReviewV1;
    type Output = CmsContentReviewReceiptV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        contract(
            "cms.content.review",
            "postgres_store",
            &[("input", "cms.content.review_request")],
            ("output", "cms.content.review_receipt"),
            Some("postgres.cms.content.review"),
        )
    }
}

pub(crate) struct CompareCmsContent;

impl Operation for CompareCmsContent {
    type Input = CmsContentCompareV1;
    type Output = CmsContentComparisonV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        contract(
            "cms.content.compare",
            "postgres_store",
            &[("input", "cms.content.compare_request")],
            ("output", "cms.content.comparison"),
            Some("postgres.cms.content.compare"),
        )
    }
}

pub(crate) struct ListCmsReviewHistory;

impl Operation for ListCmsReviewHistory {
    type Input = CmsContentReviewHistoryV1;
    type Output = CmsContentReviewHistoryPageV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        contract(
            "cms.content.review_history",
            "postgres_store",
            &[("input", "cms.content.review_history_request")],
            ("output", "cms.content.review_history_page"),
            Some("postgres.cms.content.review_history"),
        )
    }
}

pub(crate) fn content_failure(error: CmsContentFailureV1) -> Failure {
    eprintln!("CMS_CONTENT_FAILURE={error}");
    match error {
        CmsContentFailureV1::AdmissionDenied => Failure::AdmissionDenied,
        CmsContentFailureV1::InvalidInput | CmsContentFailureV1::Structure { .. } => {
            Failure::InvalidInput
        }
        CmsContentFailureV1::RevisionConflict => Failure::RevisionConflict,
        CmsContentFailureV1::ReceiptInvalid => Failure::ReceiptInvalid,
        CmsContentFailureV1::PersistenceUnavailable => Failure::PersistenceUnavailable,
        CmsContentFailureV1::OutcomeUnknown => Failure::OutcomeUnknown,
    }
}

fn db_error(error: sqlx::Error) -> Failure {
    if let Some(db) = error.as_database_error() {
        let code = db.code();
        eprintln!(
            "CMS_CONTENT_SQLSTATE={}",
            code.as_deref().unwrap_or("unknown")
        );
        return match code.as_deref() {
            Some("AV001" | "42501") => Failure::AdmissionDenied,
            Some("P0002") => Failure::GovernancePending,
            Some("AV005" | "23505") => Failure::RevisionConflict,
            Some("AV003") => Failure::ReceiptInvalid,
            Some("AV004") => Failure::ResultTooLarge,
            _ => Failure::PersistenceUnavailable,
        };
    }
    match error {
        sqlx::Error::Decode(_) | sqlx::Error::ColumnDecode { .. } => Failure::ReceiptInvalid,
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

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum EvidenceMaterial {
    Knowledge(Box<VerifiedReadState>),
    Source(Box<FragmentMaterial>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResolvedEvidence {
    reference: ContentEvidenceV1,
    scope: KnowledgeScopeV1,
    material: EvidenceMaterial,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CommitState {
    receipt: CmsContentReceiptV1,
    evidence: Vec<ResolvedEvidence>,
}

fn verify_evidence(
    request: &CmsContentCommitV1,
    resolved: Vec<ResolvedEvidence>,
    tenant: &str,
) -> Result<(), Failure> {
    let mut expected = request.content.evidence_references();
    if expected.len() != resolved.len() {
        return Err(Failure::ReceiptInvalid);
    }
    for item in resolved {
        if !expected.remove(&item.reference)
            || !item.scope.valid_for(tenant)
            || item.scope.site_key != request.page.site_key
        {
            return Err(Failure::ReceiptInvalid);
        }
        let context = format!("topic|{}|{}", item.scope.site_key, item.scope.topic_key);
        match (&item.reference, item.material) {
            (
                ContentEvidenceV1::Knowledge {
                    context_key,
                    claim_key,
                    revision,
                    receipt_hash,
                },
                EvidenceMaterial::Knowledge(state),
            ) if *context_key == context => {
                let read = VerifiedKnowledgeReadV1 {
                    scope: item.scope,
                    claim_key: claim_key.clone(),
                    selection: VerifiedKnowledgeSelectionV1::Exact {
                        revision: *revision,
                    },
                };
                read.validate(tenant)?;
                let record = verified_record(&read, *state, tenant)?;
                let bytes =
                    serde_json::to_vec(&record.receipt).map_err(|_| Failure::WireInvalid)?;
                // Historical confirmation is not current publication eligibility.
                if record.evidence.is_none() || owner_content_hash(&bytes) != *receipt_hash {
                    return Err(Failure::ReceiptInvalid);
                }
            }
            (
                ContentEvidenceV1::Source {
                    context_key,
                    source_key,
                    snapshot_ref,
                    section_id,
                    section_content_hash,
                },
                EvidenceMaterial::Source(material),
            ) if *context_key == context => {
                let identity = FactSourceV1 {
                    source_key: source_key.clone(),
                    snapshot_ref: snapshot_ref.clone(),
                    section_id: section_id.clone(),
                };
                if !identity.reference_valid() {
                    return Err(Failure::InvalidInput);
                }
                let section = material
                    .resolve(&item.scope, &identity, tenant)?
                    .ok_or(Failure::ReceiptInvalid)?;
                if owner_content_hash(section.text.as_bytes()) != *section_content_hash {
                    return Err(Failure::ReceiptInvalid);
                }
                for block in &request.content.blocks {
                    if let ContentBlockBodyV1::Quote { text, source } = &block.body {
                        if source == &item.reference && !section.text.contains(text.as_str()) {
                            return Err(Failure::ReceiptInvalid);
                        }
                    }
                }
            }
            _ => return Err(Failure::ReceiptInvalid),
        }
    }
    Ok(())
}

pub(crate) async fn commit_content(
    pool: &PgPool,
    request: &CmsContentWriteV1,
    run: KnowledgeSchemaRun<'_>,
    dispatch: &str,
) -> Result<CmsContentReceiptV1, Failure> {
    request.validate(run.tenant_id).map_err(content_failure)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let query = "SELECT pipeline.commit_cms_content_v1($1,$2,$3,$4,$5,$6,$7,$8)";
    let materialized = match request {
        CmsContentWriteV1::Full(full) => full.clone(),
        CmsContentWriteV1::Patch(patch) => {
            let Json(base): Json<PageContentV1> = sqlx::query_scalar(query)
                .bind(run.run_id)
                .bind(run.parent_run)
                .bind(run.parent_start)
                .bind(run.input_bytes)
                .bind(dispatch)
                .bind(run.instance)
                .bind(true)
                .bind(None::<Json<PageContentV1>>)
                .fetch_one(&mut *tx)
                .await
                .map_err(db_error)?;
            patch
                .materialize(&base, run.tenant_id)
                .map_err(content_failure)?
        }
    };
    let derived =
        matches!(request, CmsContentWriteV1::Patch(_)).then_some(Json(&materialized.content));
    let Json(state): Json<CommitState> = sqlx::query_scalar(query)
        .bind(run.run_id)
        .bind(run.parent_run)
        .bind(run.parent_start)
        .bind(run.input_bytes)
        .bind(dispatch)
        .bind(run.instance)
        .bind(false)
        .bind(derived)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
    state
        .receipt
        .validate_for(&materialized, dispatch, &sha256(run.input_bytes))
        .map_err(content_failure)?;
    verify_evidence(&materialized, state.evidence, run.tenant_id)?;
    tx.commit().await.map_err(|_| Failure::OutcomeUnknown)?;
    Ok(state.receipt)
}

pub(crate) async fn read_content(
    pool: &PgPool,
    request: &CmsContentReadV1,
    run: KnowledgeSchemaRun<'_>,
) -> Result<CmsContentStateV1, Failure> {
    request.validate(run.tenant_id).map_err(content_failure)?;
    let result: Json<CmsContentStateV1> =
        sqlx::query_scalar("SELECT pipeline.read_cms_content_v1($1,$2,$3,$4,$5)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
    result.0.validate_for(request).map_err(content_failure)?;
    Ok(result.0)
}

pub(crate) async fn list_content_history(
    pool: &PgPool,
    request: &CmsContentHistoryV1,
    run: KnowledgeSchemaRun<'_>,
) -> Result<CmsContentHistoryPageV1, Failure> {
    request.validate(run.tenant_id).map_err(content_failure)?;
    let result: Json<CmsContentHistoryPageV1> =
        sqlx::query_scalar("SELECT pipeline.list_cms_content_history_v1($1,$2,$3,$4,$5)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
    result.0.validate_for(request).map_err(content_failure)?;
    Ok(result.0)
}

pub(crate) async fn review_content(
    pool: &PgPool,
    request: &CmsContentReviewV1,
    run: KnowledgeSchemaRun<'_>,
    dispatch: &str,
) -> Result<CmsContentReviewReceiptV1, Failure> {
    request.validate(run.tenant_id).map_err(content_failure)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let Json(receipt): Json<CmsContentReviewReceiptV1> =
        sqlx::query_scalar("SELECT pipeline.review_cms_content_v1($1,$2,$3,$4,$5,$6)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(dispatch)
            .bind(run.instance)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
    receipt
        .validate_for(request, dispatch, &sha256(run.input_bytes))
        .map_err(content_failure)?;
    tx.commit().await.map_err(|_| Failure::OutcomeUnknown)?;
    Ok(receipt)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ComparisonState {
    request: CmsContentCompareV1,
    from_content: PageContentV1,
    to_content: PageContentV1,
}

pub(crate) async fn compare_content(
    pool: &PgPool,
    request: &CmsContentCompareV1,
    run: KnowledgeSchemaRun<'_>,
) -> Result<CmsContentComparisonV1, Failure> {
    request.validate(run.tenant_id).map_err(content_failure)?;
    let Json(state): Json<ComparisonState> =
        sqlx::query_scalar("SELECT pipeline.read_cms_content_comparison_v1($1,$2,$3,$4,$5)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
    if &state.request != request {
        return Err(Failure::ReceiptInvalid);
    }
    CmsContentComparisonV1::between(request, &state.from_content, &state.to_content)
        .map_err(content_failure)
}

pub(crate) async fn list_review_history(
    pool: &PgPool,
    request: &CmsContentReviewHistoryV1,
    run: KnowledgeSchemaRun<'_>,
) -> Result<CmsContentReviewHistoryPageV1, Failure> {
    request.validate(run.tenant_id).map_err(content_failure)?;
    let Json(result): Json<CmsContentReviewHistoryPageV1> =
        sqlx::query_scalar("SELECT pipeline.list_cms_content_review_history_v1($1,$2,$3,$4,$5)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
    result.validate_for(request).map_err(content_failure)?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_input_hash_matches_postgres_digest() {
        assert_eq!(
            sha256(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
