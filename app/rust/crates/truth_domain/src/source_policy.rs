//! Scoped versioned source policy, not an assertion that a fact is true.
//! Authority is an explicit recorded decision; supplied material alone never
//! confers trust. Both authored and captured sources use the same policy type.

use operation_protocol::{Operation, OperationContract};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::knowledge_model::{key_valid, KnowledgeScopeV1};
use crate::knowledge_schema_store::{
    KnowledgeSchemaFailureV1 as Failure, KnowledgeSchemaVersionV1,
};
use crate::operations::{source_key_valid, FactSourcePolicyV1};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PolicySourceV1 {
    Authored { key: String },
    Captured { key: String },
}

fn bounded(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

impl PolicySourceV1 {
    fn valid(&self) -> bool {
        match self {
            Self::Authored { key } => key_valid(key),
            Self::Captured { key } => source_key_valid(key) && key.starts_with("https://"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SourcePolicyStatusV1 {
    Enabled,
    Withdrawn,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourcePolicyV1 {
    pub scope: KnowledgeScopeV1,
    pub source: PolicySourceV1,
    pub revision: u64,
    pub status: SourcePolicyStatusV1,
    pub authority: FactSourcePolicyV1,
    pub freshness_ttl_days: u32,
    pub reason: String,
}

impl SourcePolicyV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !self.scope.valid_for(tenant) {
            return Err(Failure::AdmissionDenied);
        }
        if !self.source.valid()
            || !(1..=i64::MAX as u64).contains(&self.revision)
            || self.authority.trust_level > 5
            || self
                .authority
                .independence_group_key
                .as_ref()
                .is_some_and(|group| !bounded(group, 512))
            || (self.status == SourcePolicyStatusV1::Enabled
                && self.authority.independence_group_key.is_none())
            || self.freshness_ttl_days == 0
            || !bounded(&self.reason, 4096)
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourcePolicyCommitV1 {
    pub expected_revision: u64,
    pub policy: SourcePolicyV1,
}

impl SourcePolicyCommitV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        self.policy.validate(tenant)?;
        if self.expected_revision.checked_add(1) != Some(self.policy.revision) {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}

/// Principal and time are supplied only by the durable owner, never the DTO
/// used to request the decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordedSourcePolicyV1 {
    pub policy: SourcePolicyV1,
    pub recorded_by: String,
    pub recorded_at_utc_seconds: u64,
}

impl RecordedSourcePolicyV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if self.policy.validate(tenant).is_err()
            || !bounded(&self.recorded_by, 256)
            || self.recorded_at_utc_seconds == 0
        {
            return Err(Failure::ReceiptInvalid);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourcePolicyReceiptV1 {
    pub recorded: RecordedSourcePolicyV1,
    pub dispatch_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourcePolicyReadV1 {
    pub scope: KnowledgeScopeV1,
    pub source: PolicySourceV1,
    pub version: KnowledgeSchemaVersionV1,
}

impl SourcePolicyReadV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !self.scope.valid_for(tenant) {
            return Err(Failure::AdmissionDenied);
        }
        if !self.source.valid()
            || matches!(self.version, KnowledgeSchemaVersionV1::Exact { revision }
                if !(1..=i64::MAX as u64).contains(&revision))
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }

    pub fn matches(&self, record: &RecordedSourcePolicyV1) -> bool {
        record.policy.scope == self.scope
            && record.policy.source == self.source
            && !matches!(self.version, KnowledgeSchemaVersionV1::Exact { revision }
                if revision != record.policy.revision)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourcePolicyReadResultV1 {
    NotFound,
    Found { recorded: RecordedSourcePolicyV1 },
}

pub struct CommitSourcePolicy;

impl Operation for CommitSourcePolicy {
    type Input = SourcePolicyCommitV1;
    type Output = SourcePolicyReceiptV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        crate::verified_support_contract::contract(
            "evidence.source_policy.commit",
            "postgres_store",
            &[("input", "evidence.source_policy_commit")],
            ("output", "evidence.source_policy_receipt"),
            Some("postgres.evidence.source_policy.commit"),
        )
    }
}

pub struct ReadSourcePolicy;

impl Operation for ReadSourcePolicy {
    type Input = SourcePolicyReadV1;
    type Output = SourcePolicyReadResultV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        crate::verified_support_contract::contract(
            "evidence.source_policy.read",
            "postgres_store",
            &[("input", "evidence.source_policy_read")],
            ("output", "evidence.source_policy_read_result"),
            Some("postgres.evidence.source_policy.read"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operations::FactAuthorityClassV1;

    fn request() -> SourcePolicyCommitV1 {
        SourcePolicyCommitV1 {
            expected_revision: 0,
            policy: SourcePolicyV1 {
                scope: KnowledgeScopeV1 {
                    tenant_id: "tenant".into(),
                    site_key: "catalog".into(),
                    topic_key: "furniture".into(),
                },
                source: PolicySourceV1::Authored {
                    key: "interviews".into(),
                },
                revision: 1,
                status: SourcePolicyStatusV1::Enabled,
                authority: FactSourcePolicyV1 {
                    authority_class: FactAuthorityClassV1::Unknown,
                    trust_level: 0,
                    independence_group_key: Some("interview-1".into()),
                },
                freshness_ttl_days: 30,
                reason: "Customer input is not product certification".into(),
            },
        }
    }

    #[test]
    fn captured_source_references_share_the_catalog_boundary() {
        use crate::operations::{FactSourceV1, MAX_SOURCE_KEY_BYTES};
        use crate::source_catalog::SourceSnapshotRefV1;

        let mut request = request();
        let prefix = "https://example.test/";
        let key = format!(
            "{prefix}{}",
            "x".repeat(MAX_SOURCE_KEY_BYTES - prefix.len())
        );
        let snapshot = SourceSnapshotRefV1 {
            source_key: key.clone(),
            snapshot_ref: "snapshot".into(),
        };
        let mut reference: FactSourceV1 = snapshot.fragment("0".into());
        assert!(snapshot.valid());
        assert!(reference.reference_valid());
        request.policy.source = PolicySourceV1::Captured { key: key.clone() };
        assert_eq!(request.validate("tenant"), Ok(()));
        let read = SourcePolicyReadV1 {
            scope: request.policy.scope.clone(),
            source: request.policy.source.clone(),
            version: KnowledgeSchemaVersionV1::Current,
        };
        assert_eq!(read.validate("tenant"), Ok(()));

        let oversized = format!("{key}x");
        reference.source_key = oversized.clone();
        assert!(!reference.reference_valid());
        request.policy.source = PolicySourceV1::Captured { key: oversized };
        assert_eq!(request.validate("tenant"), Err(Failure::InvalidInput));
    }

    #[test]
    fn policy_is_scoped_explicit_and_versioned() {
        let mut request = request();
        assert_eq!(request.validate("tenant"), Ok(()));
        assert_eq!(request.validate("foreign"), Err(Failure::AdmissionDenied));
        request.expected_revision = 1;
        assert_eq!(request.validate("tenant"), Err(Failure::InvalidInput));
        request.policy.revision = 2;
        request.policy.authority.independence_group_key = None;
        assert_eq!(request.validate("tenant"), Err(Failure::InvalidInput));
        request.policy.status = SourcePolicyStatusV1::Withdrawn;
        assert_eq!(request.validate("tenant"), Ok(()));
        request.policy.source = PolicySourceV1::Captured {
            key: "https://example.test/spec".into(),
        };
        assert_eq!(request.validate("tenant"), Ok(()));
        request.policy.freshness_ttl_days = 0;
        assert_eq!(request.validate("tenant"), Err(Failure::InvalidInput));
    }
}
