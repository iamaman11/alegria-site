//! Typed schema persistence vocabulary. Actual authority is checked by the
//! existing PostgreSQL owner, not inferred from a caller's schema.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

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
