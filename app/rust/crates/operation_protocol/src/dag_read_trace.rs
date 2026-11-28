//! Bounded, provider-free view of a completed Temporal DAG for run-status readers.
use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{owner_dispatch::OWNER_CHILD_WORKFLOW_ID_PREFIX_V2, OperationRef, DAG_MAX_NODES};

pub const DAG_READ_TRACE_SCHEMA_REVISION_V1: u16 = 1;
pub const DAG_READ_TRACE_SCHEMA_REVISION_V2: u16 = 2;
pub const DAG_READ_MAX_REPLY_BYTES: usize = 64 * 1024;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OperationDagReadTraceV1 {
    pub schema_revision: u16,
    /// Canonical execution order of the sealed plan, with zero-based indices.
    pub steps: Vec<OperationDagReadStepV1>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OperationDagReadStepV1 {
    pub operation: OperationRef,
    /// Producers of typed inputs, as indices into `steps`.
    pub input_steps: Vec<usize>,
    pub child_workflow_id: String,
    pub child_run_id: Uuid,
    pub receipt_blake3: String,
}

/// An additive, observational view of a *completed* native V2 child. These
/// fields come from independently matched Temporal server events, not the
/// caller's recipe, a provider receipt or a guessed application clock.
/// The original V1 trace is kept unchanged for existing status consumers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationDagReadChildPhaseV2 {
    ServerCompletedOwnerUnverified,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OperationDagReadStepV2 {
    pub operation: OperationRef,
    pub input_steps: Vec<usize>,
    pub child_workflow_id: String,
    pub child_run_id: Uuid,
    pub receipt_blake3: String,
    pub child_phase: OperationDagReadChildPhaseV2,
    /// Server-recorded parent ChildStarted/ChildCompleted event timestamps.
    /// Both are omitted when the server did not supply a complete valid pair.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed_started_unix_millis: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed_completed_unix_millis: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed_duration_millis: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OperationDagReadTraceV2 {
    pub schema_revision: u16,
    /// The proof only covers native Temporal parent/child Histories. A child
    /// completion is never promoted to an independently verified provider
    /// effect, billed cost or durable owner receipt.
    pub effect_receipt_attestation: OperationDagReadEffectAttestationV2,
    pub steps: Vec<OperationDagReadStepV2>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationDagReadEffectAttestationV2 {
    NotIndependentlyVerified,
}

impl OperationDagReadTraceV2 {
    pub fn has_valid_shape(&self, expected_steps: usize) -> bool {
        if self.schema_revision != DAG_READ_TRACE_SCHEMA_REVISION_V2
            || self.effect_receipt_attestation
                != OperationDagReadEffectAttestationV2::NotIndependentlyVerified
        {
            return false;
        }
        // Reuse exactly the existing V1 identity, ordering and digest checks
        // rather than introducing a competing validation algorithm.
        let identity = OperationDagReadTraceV1 {
            schema_revision: DAG_READ_TRACE_SCHEMA_REVISION_V1,
            steps: self
                .steps
                .iter()
                .map(|step| OperationDagReadStepV1 {
                    operation: step.operation.clone(),
                    input_steps: step.input_steps.clone(),
                    child_workflow_id: step.child_workflow_id.clone(),
                    child_run_id: step.child_run_id,
                    receipt_blake3: step.receipt_blake3.clone(),
                })
                .collect(),
        };
        identity.has_valid_shape(expected_steps)
            && self.steps.iter().all(|step| {
                step.child_phase == OperationDagReadChildPhaseV2::ServerCompletedOwnerUnverified
                    && match (
                        step.observed_started_unix_millis,
                        step.observed_completed_unix_millis,
                        step.observed_duration_millis,
                    ) {
                        (None, None, None) => true,
                        (Some(start), Some(end), Some(duration)) => {
                            start >= 0
                                && end >= start
                                && u64::try_from(end - start).ok() == Some(duration)
                        }
                        _ => false,
                    }
            })
    }
}

impl OperationDagReadTraceV1 {
    /// Check wire shape before rendering. This is separate from fetching and
    /// proving the corresponding server Histories.
    pub fn has_valid_shape(&self, expected_steps: usize) -> bool {
        let is_hex_digest = |value: &str| {
            value.len() == 64
                && value
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        };
        let mut workflow_ids = BTreeSet::new();
        let mut run_ids = BTreeSet::new();
        self.schema_revision == DAG_READ_TRACE_SCHEMA_REVISION_V1
            && (1..=DAG_MAX_NODES).contains(&expected_steps)
            && self.steps.len() == expected_steps
            && self.steps.iter().enumerate().all(|(index, step)| {
                let operation = step.operation.id.as_str();
                !operation.is_empty()
                    && operation.len() <= 256
                    && operation
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
                    && step.operation.revision > 0
                    && step.input_steps.iter().all(|&producer| producer < index)
                    && step.input_steps.windows(2).all(|pair| pair[0] < pair[1])
                    && step
                        .child_workflow_id
                        .strip_prefix(OWNER_CHILD_WORKFLOW_ID_PREFIX_V2)
                        .is_some_and(is_hex_digest)
                    && workflow_ids.insert(step.child_workflow_id.as_str())
                    && !step.child_run_id.is_nil()
                    && run_ids.insert(step.child_run_id)
                    && is_hex_digest(&step.receipt_blake3)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::OperationId;

    fn valid_trace() -> OperationDagReadTraceV2 {
        OperationDagReadTraceV2 {
            schema_revision: DAG_READ_TRACE_SCHEMA_REVISION_V2,
            effect_receipt_attestation:
                OperationDagReadEffectAttestationV2::NotIndependentlyVerified,
            steps: vec![OperationDagReadStepV2 {
                operation: OperationRef {
                    id: OperationId::from("acquisition.classify_source_page"),
                    revision: 1,
                },
                input_steps: vec![],
                child_workflow_id: format!(
                    "{}{}",
                    OWNER_CHILD_WORKFLOW_ID_PREFIX_V2,
                    "a".repeat(64)
                ),
                child_run_id: Uuid::new_v4(),
                receipt_blake3: "b".repeat(64),
                child_phase: OperationDagReadChildPhaseV2::ServerCompletedOwnerUnverified,
                observed_started_unix_millis: Some(1_700_000_000_000),
                observed_completed_unix_millis: Some(1_700_000_001_250),
                observed_duration_millis: Some(1_250),
            }],
        }
    }

    #[test]
    fn v2_adds_timing_without_changing_v1_shape_or_claiming_provider_receipt() {
        let trace = valid_trace();
        assert!(trace.has_valid_shape(1));
        let wire = serde_json::to_string(&trace).unwrap();
        assert!(wire.contains("server_completed_owner_unverified"));
        assert!(wire.contains("not_independently_verified"));
        assert!(!wire.contains("provider_success"));
        assert!(!wire.contains("receipt_bytes"));
        assert!(wire.contains("observed_duration_millis"));
    }

    #[test]
    fn v2_rejects_invented_or_contradictory_timing_and_duplicate_evidence() {
        let mut trace = valid_trace();
        trace.steps[0].observed_duration_millis = Some(1_251);
        assert!(!trace.has_valid_shape(1));
        trace.steps[0].observed_duration_millis = None;
        assert!(!trace.has_valid_shape(1));
        trace.steps[0].observed_started_unix_millis = None;
        trace.steps[0].observed_completed_unix_millis = None;
        assert!(trace.has_valid_shape(1));
        trace.steps.push(trace.steps[0].clone());
        assert!(!trace.has_valid_shape(2));
        trace.steps.pop();
        trace.steps[0].receipt_blake3 = "not-a-digest".to_owned();
        assert!(!trace.has_valid_shape(1));
    }
}
