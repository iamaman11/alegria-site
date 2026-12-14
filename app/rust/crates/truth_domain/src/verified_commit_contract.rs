//! Independent verified Truth commit. Expected digests are compare-and-commit
//! conditions, not authority to mark a fact verified.
use std::collections::{BTreeMap, BTreeSet};

use operation_protocol::{
    ArtifactSchema, ArtifactTypeId, EffectId, IdempotencyPolicy, Operation, OperationContract,
    OperationRef, PortId,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const OPERATION_ID: &str = "truth.verified.commit";

/// The owner must independently authenticate and revalidate the complete
/// durable candidate set and authoritative adjudication under its locks.
/// The conditional adjudication preview is not this artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VerifiedTruthCommitInputV1 {
    pub context_key: String,
    pub candidate_set_sha256: String,
    pub adjudication_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VerifiedTruthCommitReceiptV1 {
    pub receipt_id: String,
    pub context_key: String,
    pub candidate_set_sha256: String,
    pub adjudication_sha256: String,
    pub verified_rule_count: u32,
    pub demoted_rule_count: u32,
    pub changed_truth_keys: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VerifiedTruthCommitFailureV1 {
    InvalidInput,
    InvalidEnvelope,
    HistoryUnverified,
    AdmissionDenied,
    CandidateSetChanged,
    AdjudicationChanged,
    SourceAuthorityChanged,
    StaleRun,
    ReviewRequired,
    ProjectionIntentMissing,
    PersistenceDenied,
    ReceiptConflict,
    OutcomeUnknown,
    ResultTooLarge,
}

impl operation_protocol::OwnerFailureSchema for VerifiedTruthCommitFailureV1 {
    const SCHEMA_ID: &'static str = "truth.verified_commit_failure";
    const SCHEMA_REVISION: u32 = 1;
}

impl VerifiedTruthCommitFailureV1 {
    pub const fn code(self) -> &'static str {
        match self {
            Self::InvalidInput => "truth.verified_commit.invalid_input",
            Self::InvalidEnvelope => "truth.verified_commit.invalid_envelope",
            Self::HistoryUnverified => "truth.verified_commit.history_unverified",
            Self::AdmissionDenied => "truth.verified_commit.admission_denied",
            Self::CandidateSetChanged => "truth.verified_commit.candidate_set_changed",
            Self::AdjudicationChanged => "truth.verified_commit.adjudication_changed",
            Self::SourceAuthorityChanged => "truth.verified_commit.source_authority_changed",
            Self::StaleRun => "truth.verified_commit.stale_run",
            Self::ReviewRequired => "truth.verified_commit.review_required",
            Self::ProjectionIntentMissing => "truth.verified_commit.projection_intent_missing",
            Self::PersistenceDenied => "truth.verified_commit.persistence_denied",
            Self::ReceiptConflict => "truth.verified_commit.receipt_conflict",
            Self::OutcomeUnknown => "truth.verified_commit.outcome_unknown",
            Self::ResultTooLarge => "truth.verified_commit.result_too_large",
        }
    }
}

impl operation_protocol::owner_failure_diagnostic::PublicOwnerFailure
    for VerifiedTruthCommitFailureV1
{
    fn public_code(&self) -> &'static str {
        self.code()
    }
}

impl std::fmt::Display for VerifiedTruthCommitFailureV1 {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.code())
    }
}

impl std::error::Error for VerifiedTruthCommitFailureV1 {}

fn valid_text(value: &str, max_bytes: usize) -> bool {
    !value.is_empty()
        && value.len() <= max_bytes
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

fn sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

impl VerifiedTruthCommitInputV1 {
    pub fn is_well_formed(&self) -> bool {
        valid_text(&self.context_key, 512)
            && sha256(&self.candidate_set_sha256)
            && sha256(&self.adjudication_sha256)
    }
}

impl VerifiedTruthCommitReceiptV1 {
    pub fn matches_request(&self, input: &VerifiedTruthCommitInputV1) -> bool {
        input.is_well_formed()
            && self.context_key == input.context_key
            && self.candidate_set_sha256 == input.candidate_set_sha256
            && self.adjudication_sha256 == input.adjudication_sha256
            && uuid::Uuid::parse_str(&self.receipt_id)
                .is_ok_and(|id| !id.is_nil() && id.to_string() == self.receipt_id)
            && self
                .verified_rule_count
                .checked_add(self.demoted_rule_count)
                .is_some_and(|count| count as usize == self.changed_truth_keys.len())
            && self
                .changed_truth_keys
                .windows(2)
                .all(|pair| pair[0] < pair[1])
            && self.changed_truth_keys.iter().all(|key| {
                key.strip_prefix("verified.rule_instance:")
                    .is_some_and(|id| valid_text(id, 512))
            })
    }
}

pub struct CommitVerifiedTruthV1;

impl Operation for CommitVerifiedTruthV1 {
    type Input = VerifiedTruthCommitInputV1;
    type Output = VerifiedTruthCommitReceiptV1;
    type Failure = VerifiedTruthCommitFailureV1;

    fn contract() -> OperationContract {
        OperationContract {
            reference: OperationRef {
                id: OPERATION_ID.into(),
                revision: 1,
            },
            owner: "postgres_store".into(),
            inputs: BTreeMap::from([(
                PortId::from("decision"),
                ArtifactSchema {
                    id: "truth.adjudication".into(),
                    revision: 1,
                },
            )]),
            outputs: BTreeMap::from([(
                PortId::from("receipt"),
                ArtifactSchema {
                    id: "truth.verified_write_receipt".into(),
                    revision: 1,
                },
            )]),
            invalidates: BTreeSet::from([
                ArtifactTypeId::from("knowledge.verified_support"),
                ArtifactTypeId::from("truth.review_queue_snapshot"),
            ]),
            effects: BTreeSet::from([EffectId::from(OPERATION_ID)]),
            idempotency: IdempotencyPolicy::AtMostOnce,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_commit_receipt_binds_snapshot_and_unique_changed_keys() {
        let contract = CommitVerifiedTruthV1::contract();
        assert_eq!(contract.owner.as_str(), "postgres_store");
        assert_eq!(
            contract.inputs[&PortId::from("decision")].id.as_str(),
            "truth.adjudication"
        );
        let mut input = VerifiedTruthCommitInputV1 {
            context_key: "context".into(),
            candidate_set_sha256: "a".repeat(64),
            adjudication_sha256: "b".repeat(64),
        };
        let mut receipt = VerifiedTruthCommitReceiptV1 {
            receipt_id: "00000000-0000-4000-8000-000000000001".into(),
            context_key: input.context_key.clone(),
            candidate_set_sha256: input.candidate_set_sha256.clone(),
            adjudication_sha256: input.adjudication_sha256.clone(),
            verified_rule_count: 1,
            demoted_rule_count: 1,
            changed_truth_keys: vec![
                "verified.rule_instance:a".into(),
                "verified.rule_instance:b".into(),
            ],
        };
        assert!(receipt.matches_request(&input));
        receipt.changed_truth_keys.swap(0, 1);
        assert!(!receipt.matches_request(&input));
        receipt.changed_truth_keys.swap(0, 1);
        receipt.changed_truth_keys[1] = receipt.changed_truth_keys[0].clone();
        assert!(!receipt.matches_request(&input));
        receipt.changed_truth_keys[1] = "verified.rule_instance:b".into();
        input.adjudication_sha256 = "c".repeat(64);
        assert!(!receipt.matches_request(&input));
        input.candidate_set_sha256 = "not-a-digest".into();
        assert!(!input.is_well_formed());
    }
}
