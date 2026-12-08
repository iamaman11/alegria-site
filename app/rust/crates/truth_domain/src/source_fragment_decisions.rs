//! Expert judgment about an exact source fragment, independent of candidates.

use operation_protocol::{Operation, OperationContract};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::knowledge_candidate_store::ExpertConclusionV1;
use crate::knowledge_model::{
    evidence_matches_section, key_valid, ClaimEvidenceV1, EvidenceSectionV1, KnowledgeScopeV1,
};
use crate::knowledge_schema_store::{
    KnowledgeSchemaFailureV1 as Failure, KnowledgeSchemaVersionV1,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceFragmentDecisionV1 {
    pub scope: KnowledgeScopeV1,
    pub decision_key: String,
    pub expected_revision: u64,
    pub revision: u64,
    pub evidence: ClaimEvidenceV1,
    pub conclusion: ExpertConclusionV1,
    pub reason: String,
}

impl SourceFragmentDecisionV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !self.scope.valid_for(tenant) {
            return Err(Failure::AdmissionDenied);
        }
        let source = &self.evidence.source;
        if !key_valid(&self.decision_key)
            || !(1..=i64::MAX as u64).contains(&self.revision)
            || self.expected_revision.checked_add(1) != Some(self.revision)
            || ![&source.source_key, &source.snapshot_ref, &source.section_id]
                .into_iter()
                .all(|value| {
                    !value.is_empty()
                        && value.len() <= 512
                        && value.trim() == value
                        && !value.chars().any(char::is_control)
                })
            || self.evidence.section_content_hash.len() != 64
            || !self
                .evidence
                .section_content_hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || self.evidence.quote.trim().is_empty()
            || self.evidence.quote.len() > 16_384
            || self.evidence.byte_start >= self.evidence.byte_end
            || self.evidence.byte_end > 262_144
            || self.evidence.byte_end - self.evidence.byte_start != self.evidence.quote.len()
            || self.reason.trim().is_empty()
            || self.reason.len() > 4096
            || self.reason.trim() != self.reason
            || self.reason.chars().any(char::is_control)
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }

    pub fn matches_section(&self, section: &EvidenceSectionV1) -> bool {
        self.scope == section.scope && evidence_matches_section(&self.evidence, section)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordedSourceFragmentDecisionV1 {
    pub decision: SourceFragmentDecisionV1,
    pub recorded_by: String,
    pub recorded_at_utc_seconds: u64,
    pub dispatch_key: String,
}

impl RecordedSourceFragmentDecisionV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        self.decision.validate(tenant)?;
        if self.recorded_by.trim().is_empty()
            || self.recorded_by.len() > 256
            || self.recorded_at_utc_seconds == 0
            || self.dispatch_key.len() != 64
            || !self
                .dispatch_key
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(Failure::ReceiptInvalid);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceFragmentDecisionResultV1 {
    Recorded {
        record: RecordedSourceFragmentDecisionV1,
    },
    SectionNotFound,
    EvidenceMismatch,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceFragmentDecisionReadV1 {
    pub scope: KnowledgeScopeV1,
    pub decision_key: String,
    pub version: KnowledgeSchemaVersionV1,
}

impl SourceFragmentDecisionReadV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !self.scope.valid_for(tenant) {
            return Err(Failure::AdmissionDenied);
        }
        if !key_valid(&self.decision_key)
            || matches!(self.version, KnowledgeSchemaVersionV1::Exact { revision }
                if !(1..=i64::MAX as u64).contains(&revision))
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceFragmentDecisionReadResultV1 {
    NotFound,
    Found {
        record: RecordedSourceFragmentDecisionV1,
    },
}

pub struct RecordSourceFragmentDecision;

impl Operation for RecordSourceFragmentDecision {
    type Input = SourceFragmentDecisionV1;
    type Output = SourceFragmentDecisionResultV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        crate::verified_support_contract::contract(
            "knowledge.source_fragment_decision.record",
            "postgres_store",
            &[("input", "knowledge.source_fragment_decision")],
            ("output", "knowledge.source_fragment_decision_result"),
            Some("postgres.knowledge.source_fragment_decision.record"),
        )
    }
}

pub struct ReadSourceFragmentDecision;

impl Operation for ReadSourceFragmentDecision {
    type Input = SourceFragmentDecisionReadV1;
    type Output = SourceFragmentDecisionReadResultV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        crate::verified_support_contract::contract(
            "knowledge.source_fragment_decision.read",
            "postgres_store",
            &[("input", "knowledge.source_fragment_decision_read")],
            ("output", "knowledge.source_fragment_decision_read_result"),
            Some("postgres.knowledge.source_fragment_decision.read"),
        )
    }
}
