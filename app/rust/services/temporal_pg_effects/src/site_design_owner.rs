//! Site design revisions on the existing restricted PostgreSQL owner.
use editorial_core::site_design::{
    design_revision_valid, DesignFailureV1 as Failure, SiteDesignCommitV1, SiteDesignHistoryPageV1,
    SiteDesignHistoryV1, SiteDesignReadV1, SiteDesignRevisionV1, SiteDesignStateV1,
};
use operation_protocol::{Operation, OperationContract};
use postgres_store::knowledge_schema_store::KnowledgeSchemaRun;
use sha2::{Digest, Sha256};
use sqlx::{types::Json, PgPool};
use truth_domain::verified_support_contract::contract;

fn sha256(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut result = String::with_capacity(64);
    for &byte in Sha256::digest(bytes).iter() {
        result.push(char::from(HEX[usize::from(byte >> 4)]));
        result.push(char::from(HEX[usize::from(byte & 15)]));
    }
    result
}

fn db_error(error: sqlx::Error) -> Failure {
    if let Some(db) = error.as_database_error() {
        let code = db.code();
        eprintln!("DESIGN_SQLSTATE={}", code.as_deref().unwrap_or("unknown"));
        return match code.as_deref() {
            Some("AV001" | "42501") => Failure::AdmissionDenied,
            Some("P0002") => Failure::GovernancePending,
            Some("AV005" | "23505") => Failure::RevisionConflict,
            Some("AV003") => Failure::ReceiptInvalid,
            Some("AV004") => Failure::ResultTooLarge,
            Some("AV007") => Failure::MediaNotAdmitted,
            _ => Failure::PersistenceUnavailable,
        };
    }
    match error {
        sqlx::Error::Decode(_) | sqlx::Error::ColumnDecode { .. } => Failure::ReceiptInvalid,
        _ => Failure::PersistenceUnavailable,
    }
}

pub(crate) struct CommitSiteDesign;

impl Operation for CommitSiteDesign {
    type Input = SiteDesignCommitV1;
    type Output = SiteDesignRevisionV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        contract(
            "design.site_spec.commit",
            "postgres_store",
            &[("input", "design.site_spec.commit_request")],
            ("output", "design.site_spec.revision"),
            Some("postgres.design.site_spec.commit"),
        )
    }
}

pub(crate) struct ReadSiteDesign;

impl Operation for ReadSiteDesign {
    type Input = SiteDesignReadV1;
    type Output = SiteDesignStateV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        contract(
            "design.site_spec.read",
            "postgres_store",
            &[("input", "design.site_spec.read_request")],
            ("output", "design.site_spec.state"),
            Some("postgres.design.site_spec.read"),
        )
    }
}

pub(crate) struct ListSiteDesignHistory;

impl Operation for ListSiteDesignHistory {
    type Input = SiteDesignHistoryV1;
    type Output = SiteDesignHistoryPageV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        contract(
            "design.site_spec.history",
            "postgres_store",
            &[("input", "design.site_spec.history_request")],
            ("output", "design.site_spec.history_page"),
            Some("postgres.design.site_spec.history"),
        )
    }
}

fn validate_revision(revision: &SiteDesignRevisionV1) -> Result<(), Failure> {
    if !revision.summary.valid() || revision.design.validate().is_err() {
        return Err(Failure::ReceiptInvalid);
    }
    Ok(())
}

pub(crate) async fn commit_design(
    pool: &PgPool,
    request: &SiteDesignCommitV1,
    run: KnowledgeSchemaRun<'_>,
    dispatch: &str,
) -> Result<SiteDesignRevisionV1, Failure> {
    request.validate(run.tenant_id)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let Json(receipt): Json<SiteDesignRevisionV1> =
        sqlx::query_scalar("SELECT pipeline.commit_site_design_v1($1,$2,$3,$4,$5,$6)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(dispatch)
            .bind(run.instance)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
    validate_revision(&receipt)?;
    if receipt.scope != request.scope
        || receipt.design != request.design
        || receipt.summary.reason != request.reason
        || receipt.summary.revision != request.expected_revision + 1
        || receipt.summary.dispatch_key != dispatch
        || receipt.summary.input_sha256 != sha256(run.input_bytes)
    {
        return Err(Failure::ReceiptInvalid);
    }
    tx.commit().await.map_err(|_| Failure::OutcomeUnknown)?;
    Ok(receipt)
}

pub(crate) async fn read_design(
    pool: &PgPool,
    request: &SiteDesignReadV1,
    run: KnowledgeSchemaRun<'_>,
) -> Result<SiteDesignStateV1, Failure> {
    request.validate(run.tenant_id)?;
    let Json(result): Json<SiteDesignStateV1> =
        sqlx::query_scalar("SELECT pipeline.read_site_design_v1($1,$2,$3,$4,$5)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
    if result.scope != request.scope
        || result
            .latest_revision
            .is_some_and(|revision| !design_revision_valid(revision))
    {
        return Err(Failure::ReceiptInvalid);
    }
    if let Some(selected) = &result.selected {
        validate_revision(selected)?;
        if selected.scope != result.scope
            || Some(selected.summary.revision) != request.revision.or(result.latest_revision)
            || result
                .latest_revision
                .is_none_or(|latest| latest < selected.summary.revision)
        {
            return Err(Failure::ReceiptInvalid);
        }
    } else if request.revision.is_none() && result.latest_revision.is_some() {
        return Err(Failure::ReceiptInvalid);
    }
    Ok(result)
}

pub(crate) async fn list_design_history(
    pool: &PgPool,
    request: &SiteDesignHistoryV1,
    run: KnowledgeSchemaRun<'_>,
) -> Result<SiteDesignHistoryPageV1, Failure> {
    request.validate(run.tenant_id)?;
    let Json(result): Json<SiteDesignHistoryPageV1> =
        sqlx::query_scalar("SELECT pipeline.list_site_design_history_v1($1,$2,$3,$4,$5)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
    let mut previous = request.before_revision;
    if result.scope != request.scope || result.entries.len() > usize::from(request.limit) {
        return Err(Failure::ReceiptInvalid);
    }
    for entry in &result.entries {
        if !entry.valid() || previous.is_some_and(|revision| revision <= entry.revision) {
            return Err(Failure::ReceiptInvalid);
        }
        previous = Some(entry.revision);
    }
    if result.next_before_revision.is_some()
        && (result.entries.len() != usize::from(request.limit)
            || result.next_before_revision != previous)
    {
        return Err(Failure::ReceiptInvalid);
    }
    Ok(result)
}

mod assignments;
pub(crate) use assignments::*;
