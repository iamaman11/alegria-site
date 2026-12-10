//! Authored CMS I/O on the existing restricted PG owner, not a new worker.
use editorial_core::cms_content::{
    CmsContentCommitV1, CmsContentFailureV1, CmsContentHistoryPageV1, CmsContentHistoryV1,
    CmsContentReadV1, CmsContentReceiptV1, CmsContentStateV1,
};
use operation_protocol::{Operation, OperationContract};
use postgres_store::knowledge_schema_store::KnowledgeSchemaRun;
use sha2::{Digest, Sha256};
use sqlx::{types::Json, PgPool};
use truth_domain::{
    knowledge_schema_store::KnowledgeSchemaFailureV1 as Failure,
    verified_support_contract::contract,
};

pub(crate) struct CommitCmsContent;

impl Operation for CommitCmsContent {
    type Input = CmsContentCommitV1;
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

pub(crate) async fn commit_content(
    pool: &PgPool,
    request: &CmsContentCommitV1,
    run: KnowledgeSchemaRun<'_>,
    dispatch: &str,
) -> Result<CmsContentReceiptV1, Failure> {
    request.validate(run.tenant_id).map_err(content_failure)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let receipt: Json<CmsContentReceiptV1> =
        sqlx::query_scalar("SELECT pipeline.commit_cms_content_v1($1,$2,$3,$4,$5,$6)")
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
        .0
        .validate_for(request, dispatch, &sha256(run.input_bytes))
        .map_err(content_failure)?;
    tx.commit().await.map_err(|_| Failure::OutcomeUnknown)?;
    Ok(receipt.0)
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
