//! Independent, typed PostgreSQL Truth review actions. The existing
//! exact transaction adapters own the domain effects; neither contract
//! establishes tenant authority or authenticates a human reviewer.
use std::collections::{BTreeMap, BTreeSet};

use operation_protocol::{
    ArtifactSchema, ArtifactTypeId, EffectId, IdempotencyPolicy, Operation, OperationContract,
    OperationRef, PortId,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::review_decisions::{
    TruthReviewRecordedV1, TruthReviewRequestInputV1, TruthReviewTaskIdentityV1,
    TruthReviewerDecisionInputV1,
};

pub const REQUEST_ID: &str = "truth.review.request";
pub const SUBMIT_ID: &str = "truth.review.submit";
pub const OWNER_ID: &str = "postgres_store";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TruthReviewWriteFailureV1 {
    InvalidInput,
    InvalidEnvelope,
    HistoryUnverified,
    AdmissionDenied,
    ReviewerNotAuthenticated,
    ClaimChanged,
    ReviewNotActionable,
    PersistenceDenied,
    ReceiptConflict,
    OutcomeUnknown,
    ResultTooLarge,
}

impl operation_protocol::OwnerFailureSchema for TruthReviewWriteFailureV1 {
    const SCHEMA_ID: &'static str = "truth.review_write_failure";
    const SCHEMA_REVISION: u32 = 1;
}

impl TruthReviewWriteFailureV1 {
    pub const fn code(self) -> &'static str {
        match self {
            Self::InvalidInput => "truth.review.invalid_input",
            Self::InvalidEnvelope => "truth.review.invalid_envelope",
            Self::HistoryUnverified => "truth.review.history_unverified",
            Self::AdmissionDenied => "truth.review.admission_denied",
            Self::ReviewerNotAuthenticated => "truth.review.reviewer_not_authenticated",
            Self::ClaimChanged => "truth.review.claim_changed",
            Self::ReviewNotActionable => "truth.review.not_actionable",
            Self::PersistenceDenied => "truth.review.persistence_denied",
            Self::ReceiptConflict => "truth.review.receipt_conflict",
            Self::OutcomeUnknown => "truth.review.outcome_unknown",
            Self::ResultTooLarge => "truth.review.result_too_large",
        }
    }
}

impl operation_protocol::owner_failure_diagnostic::PublicOwnerFailure
    for TruthReviewWriteFailureV1
{
    fn public_code(&self) -> &'static str {
        self.code()
    }
}

impl std::fmt::Display for TruthReviewWriteFailureV1 {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.code())
    }
}

impl std::error::Error for TruthReviewWriteFailureV1 {}

/// Data only: the native PG owner must obtain the reviewer's identity
/// separately from the independently authenticated admission. The caller
/// cannot supply an actor role or confer Verified via this request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TruthReviewSubmitPortsV1 {
    pub task: TruthReviewTaskIdentityV1,
    pub decision: TruthReviewerDecisionInputV1,
}

fn schema(id: &str) -> ArtifactSchema {
    ArtifactSchema {
        id: ArtifactTypeId::from(id),
        revision: 1,
    }
}

fn contract(
    id: &str,
    inputs: BTreeMap<PortId, ArtifactSchema>,
    output: (PortId, ArtifactSchema),
) -> OperationContract {
    OperationContract {
        reference: OperationRef {
            id: id.into(),
            revision: 1,
        },
        owner: OWNER_ID.into(),
        inputs,
        outputs: BTreeMap::from([output]),
        invalidates: BTreeSet::from([ArtifactTypeId::from("truth.review_queue_snapshot")]),
        effects: BTreeSet::from([EffectId::from(id)]),
        // Do not assume safe redelivery until an exact atomic receipt has
        // been implemented and proven on the native owner.
        idempotency: IdempotencyPolicy::AtMostOnce,
    }
}

pub struct RequestTruthReviewV1;

impl Operation for RequestTruthReviewV1 {
    type Input = TruthReviewRequestInputV1;
    type Output = TruthReviewTaskIdentityV1;
    type Failure = TruthReviewWriteFailureV1;

    fn contract() -> OperationContract {
        contract(
            REQUEST_ID,
            BTreeMap::from([(PortId::from("case"), schema("truth.review_case"))]),
            (PortId::from("task"), schema("truth.review_task")),
        )
    }
}

pub struct SubmitTruthReviewV1;

impl Operation for SubmitTruthReviewV1 {
    type Input = TruthReviewSubmitPortsV1;
    type Output = TruthReviewRecordedV1;
    type Failure = TruthReviewWriteFailureV1;

    fn contract() -> OperationContract {
        contract(
            SUBMIT_ID,
            BTreeMap::from([
                (PortId::from("task"), schema("truth.review_task")),
                (PortId::from("decision"), schema("truth.reviewer_decision")),
            ]),
            (PortId::from("receipt"), schema("truth.review_receipt")),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_review_ports_match_without_requiring_a_preceding_operation() {
        let request = RequestTruthReviewV1::contract();
        let submit = SubmitTruthReviewV1::contract();
        assert_ne!(request.reference, submit.reference);
        assert!(request.effects.is_disjoint(&submit.effects));
        assert_eq!(
            request.outputs[&PortId::from("task")],
            submit.inputs[&PortId::from("task")]
        );
        assert_eq!(request.inputs.len(), 1);
        assert_eq!(submit.inputs.len(), 2);
        assert_eq!(request.idempotency, IdempotencyPolicy::AtMostOnce);
        assert_eq!(submit.idempotency, IdempotencyPolicy::AtMostOnce);
    }
}
