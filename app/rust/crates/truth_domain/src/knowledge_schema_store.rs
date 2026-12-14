//! Typed schema persistence vocabulary. Actual authority is checked by the
//! existing PostgreSQL owner, not inferred from a caller's schema.

use operation_protocol::{Operation, OperationContract};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::fmt;

use crate::knowledge_model::{assess_schema, KnowledgeSchemaV1, KnowledgeScopeV1};
use crate::site_scope::TopicContextIdentity;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum KnowledgeSchemaFailureV1 {
    InvalidInput,
    AdmissionDenied,
    GovernancePending,
    RevisionConflict,
    PersistenceUnavailable,
    ReceiptInvalid,
    OutcomeUnknown,
    WireInvalid,
    ResultTooLarge,
    OwnerNotInstalled,
}

impl operation_protocol::OwnerFailureSchema for KnowledgeSchemaFailureV1 {
    const SCHEMA_ID: &'static str = "knowledge.schema_store.failure";
    const SCHEMA_REVISION: u32 = 1;
}

fn valid_revision(revision: u64) -> bool {
    (1..=i64::MAX as u64).contains(&revision)
}

fn valid_dispatch(key: &str) -> bool {
    key.len() == 64
        && key
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KnowledgeSchemaCommitRequestV1 {
    pub expected_revision: u64,
    pub schema: KnowledgeSchemaV1,
}

impl KnowledgeSchemaCommitRequestV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), KnowledgeSchemaFailureV1> {
        if !self.schema.scope.valid_for(tenant) {
            return Err(KnowledgeSchemaFailureV1::AdmissionDenied);
        }
        if !valid_revision(self.schema.revision)
            || self.expected_revision.checked_add(1) != Some(self.schema.revision)
            || !assess_schema(&self.schema, tenant).is_valid()
        {
            return Err(KnowledgeSchemaFailureV1::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KnowledgeSchemaCommitReceiptV1 {
    pub schema: KnowledgeSchemaV1,
    pub dispatch_key: String,
    pub previous_revision: u64,
}

impl KnowledgeSchemaCommitReceiptV1 {
    pub fn validate_for(
        &self,
        request: &KnowledgeSchemaCommitRequestV1,
        dispatch_key: &str,
    ) -> Result<(), KnowledgeSchemaFailureV1> {
        if !valid_dispatch(dispatch_key)
            || self.dispatch_key != dispatch_key
            || self.schema != request.schema
            || self.previous_revision != request.expected_revision
        {
            return Err(KnowledgeSchemaFailureV1::ReceiptInvalid);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum KnowledgeSchemaVersionV1 {
    Current,
    Exact { revision: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KnowledgeSchemaReadRequestV1 {
    pub scope: KnowledgeScopeV1,
    pub schema_key: String,
    pub version: KnowledgeSchemaVersionV1,
}

impl KnowledgeSchemaReadRequestV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), KnowledgeSchemaFailureV1> {
        if !self.scope.valid_for(tenant) {
            return Err(KnowledgeSchemaFailureV1::AdmissionDenied);
        }
        if TopicContextIdentity::new(&self.schema_key, "schema").is_err()
            || matches!(self.version, KnowledgeSchemaVersionV1::Exact { revision }
                if !valid_revision(revision))
        {
            return Err(KnowledgeSchemaFailureV1::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum KnowledgeSchemaReadResultV1 {
    Found { schema: KnowledgeSchemaV1 },
    NotFound,
}

impl KnowledgeSchemaReadResultV1 {
    pub fn validate_for(
        &self,
        request: &KnowledgeSchemaReadRequestV1,
    ) -> Result<(), KnowledgeSchemaFailureV1> {
        if let Self::Found { schema } = self {
            if schema.scope != request.scope
                || schema.schema_key != request.schema_key
                || !valid_revision(schema.revision)
                || matches!(request.version, KnowledgeSchemaVersionV1::Exact { revision }
                    if revision != schema.revision)
                || !assess_schema(schema, &request.scope.tenant_id).is_valid()
            {
                return Err(KnowledgeSchemaFailureV1::ReceiptInvalid);
            }
        }
        Ok(())
    }
}

impl KnowledgeSchemaFailureV1 {
    pub fn retryable(self) -> bool {
        matches!(self, Self::GovernancePending | Self::PersistenceUnavailable)
    }
}

impl operation_protocol::owner_failure_diagnostic::PublicOwnerFailure for KnowledgeSchemaFailureV1 {
    fn public_code(&self) -> &'static str {
        match self {
            Self::InvalidInput => "knowledge.schema.invalid_input",
            Self::AdmissionDenied => "knowledge.schema.admission_denied",
            Self::GovernancePending => "knowledge.schema.governance_pending",
            Self::RevisionConflict => "knowledge.schema.revision_conflict",
            Self::PersistenceUnavailable => "knowledge.schema.persistence_unavailable",
            Self::ReceiptInvalid => "knowledge.schema.receipt_invalid",
            Self::OutcomeUnknown => "knowledge.schema.outcome_unknown",
            Self::WireInvalid => "knowledge.schema.wire_invalid",
            Self::ResultTooLarge => "knowledge.schema.result_too_large",
            Self::OwnerNotInstalled => "knowledge.schema.owner_not_installed",
        }
    }
}

impl fmt::Display for KnowledgeSchemaFailureV1 {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        use operation_protocol::owner_failure_diagnostic::PublicOwnerFailure;
        formatter.write_str(self.public_code())
    }
}

impl std::error::Error for KnowledgeSchemaFailureV1 {}

pub struct CommitKnowledgeSchema;

impl Operation for CommitKnowledgeSchema {
    type Input = KnowledgeSchemaCommitRequestV1;
    type Output = KnowledgeSchemaCommitReceiptV1;
    type Failure = KnowledgeSchemaFailureV1;

    fn contract() -> OperationContract {
        crate::verified_support_contract::contract(
            "knowledge.schema.commit",
            "postgres_store",
            &[("input", "knowledge.schema_commit_request")],
            ("output", "knowledge.schema_commit_receipt"),
            Some("postgres.knowledge.schema.commit"),
        )
    }
}

pub struct ReadKnowledgeSchema;

impl Operation for ReadKnowledgeSchema {
    type Input = KnowledgeSchemaReadRequestV1;
    type Output = KnowledgeSchemaReadResultV1;
    type Failure = KnowledgeSchemaFailureV1;

    fn contract() -> OperationContract {
        crate::verified_support_contract::contract(
            "knowledge.schema.read",
            "postgres_store",
            &[("input", "knowledge.schema_read_request")],
            ("output", "knowledge.schema_read_result"),
            Some("postgres.knowledge.schema.read"),
        )
    }
}
