//! Site design revisions on the existing restricted PostgreSQL owner.
use editorial_core::site_design::{
    design_reason_valid, design_revision_valid, DesignFontV2, DesignIssueCodeV2, DesignIssueV2,
    SiteDesignCommitV1, SiteDesignHistoryPageV1, SiteDesignHistoryV1, SiteDesignReadV1,
    SiteDesignRevisionV1, SiteDesignStateV1,
};
use operation_protocol::{owner_failure_diagnostic::OwnerFailureDiagnosticV1, Operation, OperationContract};
use postgres_store::knowledge_schema_store::{db_error, KnowledgeSchemaRun};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sqlx::{types::Json, PgPool};
use truth_domain::{
    knowledge_schema_store::KnowledgeSchemaFailureV1 as StorageFailure,
    verified_support_contract::contract,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum DesignFailureV1 {
    AdmissionDenied,
    InvalidInput,
    Structure { issue: DesignIssueV2 },
    MediaNotAdmitted,
    RevisionConflict,
    PersistenceUnavailable,
    ReceiptInvalid,
    OutcomeUnknown,
    GovernancePending,
    WireInvalid,
    ResultTooLarge,
    OwnerNotInstalled,
}

impl From<StorageFailure> for DesignFailureV1 {
    fn from(failure: StorageFailure) -> Self {
        match failure {
            StorageFailure::AdmissionDenied => Self::AdmissionDenied,
            StorageFailure::InvalidInput => Self::InvalidInput,
            StorageFailure::RevisionConflict => Self::RevisionConflict,
            StorageFailure::PersistenceUnavailable => Self::PersistenceUnavailable,
            StorageFailure::ReceiptInvalid => Self::ReceiptInvalid,
            StorageFailure::OutcomeUnknown => Self::OutcomeUnknown,
            StorageFailure::GovernancePending => Self::GovernancePending,
            StorageFailure::WireInvalid => Self::WireInvalid,
            StorageFailure::ResultTooLarge => Self::ResultTooLarge,
            StorageFailure::OwnerNotInstalled => Self::OwnerNotInstalled,
        }
    }
}

impl DesignFailureV1 {
    pub(crate) fn retryable(&self) -> bool {
        matches!(self, Self::GovernancePending | Self::PersistenceUnavailable)
    }

    pub(crate) fn diagnostic_message(&self) -> String {
        let code = match self {
            Self::AdmissionDenied => "admission_denied",
            Self::InvalidInput => "invalid_input",
            Self::MediaNotAdmitted => "media_not_admitted",
            Self::RevisionConflict => "revision_conflict",
            Self::PersistenceUnavailable => "persistence_unavailable",
            Self::ReceiptInvalid => "receipt_invalid",
            Self::OutcomeUnknown => "outcome_unknown",
            Self::GovernancePending => "governance_pending",
            Self::WireInvalid => "wire_invalid",
            Self::ResultTooLarge => "result_too_large",
            Self::OwnerNotInstalled => "owner_not_installed",
            Self::Structure { issue } => match issue.code {
                DesignIssueCodeV2::CollectionLimit => "structure.collection_limit",
                DesignIssueCodeV2::InvalidKey => "structure.invalid_key",
                DesignIssueCodeV2::InvalidFontAsset => "structure.invalid_font_asset",
                DesignIssueCodeV2::InvalidTokenValue => "structure.invalid_token_value",
                DesignIssueCodeV2::UnknownToken => "structure.unknown_token",
                DesignIssueCodeV2::InvalidTypography => "structure.invalid_typography",
                DesignIssueCodeV2::InsufficientContrast => "structure.insufficient_contrast",
                DesignIssueCodeV2::InvalidGrid => "structure.invalid_grid",
                DesignIssueCodeV2::MissingComponent => "structure.missing_component",
                DesignIssueCodeV2::UnknownTemplate => "structure.unknown_template",
            },
        };
        OwnerFailureDiagnosticV1 {
            code: format!("design.site_spec.{code}"),
            item_index: None,
        }
        .temporal_message()
    }
}

impl std::fmt::Display for DesignFailureV1 {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.diagnostic_message())
    }
}

impl std::error::Error for DesignFailureV1 {}

use DesignFailureV1 as Failure;

// The shared DTO is provider-free; its owner-local input wrapper adds the
// installed tenant and media admission checks without a second wire shape.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub(crate) struct CommitDesignInput(SiteDesignCommitV1);

impl CommitDesignInput {
    pub(crate) fn validate(&self, tenant: &str) -> Result<(), Failure> {
        let input = &self.0;
        if !input.scope.valid_for(tenant) {
            return Err(Failure::AdmissionDenied);
        }
        if !input.expected_revision.checked_add(1).is_some_and(design_revision_valid)
            || !design_reason_valid(&input.reason)
        {
            return Err(Failure::InvalidInput);
        }
        input.design.validate().map_err(|issue| Failure::Structure { issue })?;
        // Until media rights are independently admitted, do not persist a
        // design claiming an arbitrary private font locator.
        if input.design.fonts.values().any(|font| matches!(font, DesignFontV2::Asset { .. })) {
            return Err(Failure::MediaNotAdmitted);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub(crate) struct ReadDesignInput(SiteDesignReadV1);

impl ReadDesignInput {
    pub(crate) fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !self.0.scope.valid_for(tenant) {
            return Err(Failure::AdmissionDenied);
        }
        if self.0.revision.is_some_and(|revision| !design_revision_valid(revision)) {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub(crate) struct HistoryDesignInput(SiteDesignHistoryV1);

impl HistoryDesignInput {
    pub(crate) fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !self.0.scope.valid_for(tenant) {
            return Err(Failure::AdmissionDenied);
        }
        if !(1..=50).contains(&self.0.limit)
            || self.0.before_revision.is_some_and(|revision| !design_revision_valid(revision))
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}

pub(crate) struct CommitSiteDesign;

impl Operation for CommitSiteDesign {
    type Input = CommitDesignInput;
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
    type Input = ReadDesignInput;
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
    type Input = HistoryDesignInput;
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
    request: &CommitDesignInput,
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
    if receipt.scope != request.0.scope
        || receipt.design != request.0.design
        || receipt.summary.reason != request.0.reason
        || receipt.summary.revision != request.0.expected_revision + 1
        || receipt.summary.dispatch_key != dispatch
    {
        return Err(Failure::ReceiptInvalid);
    }
    tx.commit().await.map_err(|_| Failure::OutcomeUnknown)?;
    Ok(receipt)
}

pub(crate) async fn read_design(
    pool: &PgPool,
    request: &ReadDesignInput,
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
    if result.scope != request.0.scope
        || result.latest_revision.is_some_and(|revision| !design_revision_valid(revision))
    {
        return Err(Failure::ReceiptInvalid);
    }
    if let Some(selected) = &result.selected {
        validate_revision(selected)?;
        if selected.scope != result.scope
            || Some(selected.summary.revision) != request.0.revision.or(result.latest_revision)
            || result.latest_revision.is_none_or(|latest| latest < selected.summary.revision)
        {
            return Err(Failure::ReceiptInvalid);
        }
    } else if request.0.revision.is_none() && result.latest_revision.is_some() {
        return Err(Failure::ReceiptInvalid);
    }
    Ok(result)
}

pub(crate) async fn list_design_history(
    pool: &PgPool,
    request: &HistoryDesignInput,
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
    let mut previous = request.0.before_revision;
    if result.scope != request.0.scope || result.entries.len() > usize::from(request.0.limit) {
        return Err(Failure::ReceiptInvalid);
    }
    for entry in &result.entries {
        if !entry.valid() || previous.is_some_and(|revision| revision <= entry.revision) {
            return Err(Failure::ReceiptInvalid);
        }
        previous = Some(entry.revision);
    }
    if result.next_before_revision.is_some()
        && (result.entries.len() != usize::from(request.0.limit)
            || result.next_before_revision != previous)
    {
        return Err(Failure::ReceiptInvalid);
    }
    Ok(result)
}
