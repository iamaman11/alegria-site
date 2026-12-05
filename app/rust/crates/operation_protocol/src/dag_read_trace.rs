//! Bounded, provider-free views of Temporal History for run-status readers.
use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    owner_dispatch::OWNER_CHILD_WORKFLOW_ID_PREFIX_V2, OperationInstanceId, OperationRef,
    DAG_MAX_NODES,
};

pub const DAG_READ_TRACE_SCHEMA_REVISION_V1: u16 = 1;
pub const DAG_READ_TRACE_SCHEMA_REVISION_V2: u16 = 2;
pub const DAG_READ_MAX_REPLY_BYTES: usize = 64 * 1024;
pub const DAG_READ_PROGRESS_SCHEMA_REVISION_V1: u16 = 1;

// UUIDs in observed Temporal History are wire strings. This keeps the MCP
// JSON Schema exact without activating a new optional Cargo dependency.
#[cfg(feature = "mcp-schema")]
fn mcp_uuid_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({"type": "string", "format": "uuid"})
}

/// Observed parent events for an incomplete run. In particular, a completed
/// Child event by itself does not attest the Child's result or any effect.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "mcp-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct OperationDagReadProgressV1 {
    pub schema_revision: u16,
    pub steps: Vec<OperationDagReadProgressStepV1>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "mcp-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct OperationDagReadProgressStepV1 {
    pub instance: OperationInstanceId,
    pub operation: OperationRef,
    pub validation: OperationDagReadChildProgressV1,
    pub execution: OperationDagReadChildProgressV1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "mcp-schema", derive(schemars::JsonSchema))]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum OperationDagReadChildProgressV1 {
    NotObserved,
    Initiated {
        event_id: i64,
    },
    Running {
        event_id: i64,
    },
    Completed {
        event_id: i64,
    },
    /// A completed ValidateOnly Child returned a bound negative decision.
    Rejected {
        event_id: i64,
    },
    /// The observed completed Child result cannot be consumed by the parent.
    InvalidResult {
        event_id: i64,
    },
    StartFailed {
        event_id: i64,
    },
    Failed {
        event_id: i64,
    },
    Canceled {
        event_id: i64,
    },
    TimedOut {
        event_id: i64,
    },
    Terminated {
        event_id: i64,
    },
}

/// A compact, read-only projection for the operator UI and MCP. It is never
/// persisted in Temporal History and cannot attest an owner/provider effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "mcp-schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ObservedStepState {
    WaitingForValidation,
    Validating,
    ValidationFailed,
    WaitingForExecution,
    Executing,
    ExecutionFailed,
    ExecutionCompletedReceiptNotObserved,
    CompletedOwnerUnverified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "mcp-schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ObservedFailureKind {
    ValidationRejected,
    InvalidResult,
    StartFailed,
    Failed,
    Canceled,
    TimedOut,
    Terminated,
}

/// Only facts already observed in the server's bounded Temporal projection.
/// A digest is a locator for later independent receipt verification, not proof
/// that external billing, data, source authentication or owner effects passed.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "mcp-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ObservedStepOutcome {
    pub operation: OperationRef,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance: Option<OperationInstanceId>,
    pub state: ObservedStepState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure_kind: Option<ObservedFailureKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed_event_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receipt_blake3: Option<String>,
    pub next_action: &'static str,
}

fn failure_kind(progress: OperationDagReadChildProgressV1) -> Option<ObservedFailureKind> {
    match progress {
        OperationDagReadChildProgressV1::Rejected { .. } => {
            Some(ObservedFailureKind::ValidationRejected)
        }
        OperationDagReadChildProgressV1::InvalidResult { .. } => {
            Some(ObservedFailureKind::InvalidResult)
        }
        OperationDagReadChildProgressV1::StartFailed { .. } => {
            Some(ObservedFailureKind::StartFailed)
        }
        OperationDagReadChildProgressV1::Failed { .. } => Some(ObservedFailureKind::Failed),
        OperationDagReadChildProgressV1::Canceled { .. } => Some(ObservedFailureKind::Canceled),
        OperationDagReadChildProgressV1::TimedOut { .. } => Some(ObservedFailureKind::TimedOut),
        OperationDagReadChildProgressV1::Terminated { .. } => Some(ObservedFailureKind::Terminated),
        _ => None,
    }
}

impl OperationDagReadProgressStepV1 {
    /// Derive one understandable state without claiming a successful receipt
    /// from a mere ChildCompleted event. Call only after has_valid_shape.
    pub fn observed_outcome(&self) -> ObservedStepOutcome {
        use OperationDagReadChildProgressV1 as P;
        let (state, failure, event_id, next_action) = if self.execution.failed() {
            (
                ObservedStepState::ExecutionFailed,
                failure_kind(self.execution),
                self.execution.event_id(),
                if matches!(self.execution, P::InvalidResult { .. }) {
                    "Inspect the completed execution result contract and reconcile any external effect before retrying."
                } else {
                    "Inspect the execution Child event and reconcile any external effect before retrying."
                },
            )
        } else if self.validation.failed() {
            (
                ObservedStepState::ValidationFailed,
                failure_kind(self.validation),
                self.validation.event_id(),
                match self.validation {
                    P::Rejected { .. } => {
                        "The owner rejected ValidateOnly; inspect the exact operation input before a new authorized Start."
                    }
                    P::InvalidResult { .. } => {
                        "Inspect the invalid ValidateOnly result binding and owner build; no execution is authorized by this result."
                    }
                    _ => {
                        "Correct the operation input or owner configuration before a new authorized Start."
                    }
                },
            )
        } else {
            match self.execution {
                P::Completed { event_id } => (
                    ObservedStepState::ExecutionCompletedReceiptNotObserved,
                    None,
                    Some(event_id),
                    "Read the parent completion and independently verify the owner receipt.",
                ),
                P::Initiated { event_id } | P::Running { event_id } => (
                    ObservedStepState::Executing,
                    None,
                    Some(event_id),
                    "Wait for the same execution Child; do not start it again.",
                ),
                _ => match self.validation {
                    P::Completed { event_id } => (
                        ObservedStepState::WaitingForExecution,
                        None,
                        Some(event_id),
                        "Wait for the admitted execution Child on this run.",
                    ),
                    P::Initiated { event_id } | P::Running { event_id } => (
                        ObservedStepState::Validating,
                        None,
                        Some(event_id),
                        "Wait for the native owner ValidateOnly Child on this run.",
                    ),
                    _ => (
                        ObservedStepState::WaitingForValidation,
                        None,
                        None,
                        "Wait for the native owner ValidateOnly Child on this run.",
                    ),
                },
            }
        };
        ObservedStepOutcome {
            operation: self.operation.clone(),
            instance: Some(self.instance.clone()),
            state,
            failure_kind: failure,
            observed_event_id: event_id,
            receipt_blake3: None,
            next_action,
        }
    }
}

impl OperationDagReadStepV1 {
    /// The parent completed and emitted the child's result digest; the owner
    /// receipt and provider effects still require independent verification.
    pub fn observed_outcome(&self) -> ObservedStepOutcome {
        completed_step_outcome(&self.operation, &self.receipt_blake3)
    }
}

fn completed_step_outcome(operation: &OperationRef, receipt_blake3: &str) -> ObservedStepOutcome {
    ObservedStepOutcome {
        operation: operation.clone(),
        instance: None,
        state: ObservedStepState::CompletedOwnerUnverified,
        failure_kind: None,
        observed_event_id: None,
        receipt_blake3: Some(receipt_blake3.to_owned()),
        next_action: "Independently verify the owner receipt and source before using the output.",
    }
}

impl OperationDagReadChildProgressV1 {
    pub fn event_id(self) -> Option<i64> {
        match self {
            Self::NotObserved => None,
            Self::Initiated { event_id }
            | Self::Running { event_id }
            | Self::Completed { event_id }
            | Self::Rejected { event_id }
            | Self::InvalidResult { event_id }
            | Self::StartFailed { event_id }
            | Self::Failed { event_id }
            | Self::Canceled { event_id }
            | Self::TimedOut { event_id }
            | Self::Terminated { event_id } => Some(event_id),
        }
    }

    pub fn failed(self) -> bool {
        matches!(
            self,
            Self::Rejected { .. }
                | Self::InvalidResult { .. }
                | Self::StartFailed { .. }
                | Self::Failed { .. }
                | Self::Canceled { .. }
                | Self::TimedOut { .. }
                | Self::Terminated { .. }
        )
    }
}

fn safe_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

impl OperationDagReadProgressV1 {
    pub fn has_valid_shape(&self, expected_steps: usize) -> bool {
        let mut instances = BTreeSet::new();
        let mut events = BTreeSet::new();
        self.schema_revision == DAG_READ_PROGRESS_SCHEMA_REVISION_V1
            && (1..=DAG_MAX_NODES).contains(&expected_steps)
            && self.steps.len() == expected_steps
            && self.steps.iter().all(|step| {
                safe_identifier(step.instance.as_str())
                    && instances.insert(step.instance.as_str())
                    && safe_identifier(step.operation.id.as_str())
                    && step.operation.revision > 0
                    && !matches!(
                        step.execution,
                        OperationDagReadChildProgressV1::Rejected { .. }
                    )
                    && [step.validation, step.execution]
                        .into_iter()
                        .filter_map(OperationDagReadChildProgressV1::event_id)
                        .all(|id| id > 0 && events.insert(id))
            })
            && self
                .steps
                .iter()
                .filter_map(|step| step.execution.event_id())
                .min()
                .is_none_or(|first_execution| {
                    self.steps.iter().all(|step| {
                        matches!(
                            step.validation,
                            OperationDagReadChildProgressV1::Completed { event_id }
                                if event_id < first_execution
                        )
                    })
                })
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[cfg_attr(feature = "mcp-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct OperationDagReadTraceV1 {
    pub schema_revision: u16,
    /// Canonical execution order of the sealed plan, with zero-based indices.
    pub steps: Vec<OperationDagReadStepV1>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "mcp-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct OperationDagReadStepV1 {
    pub operation: OperationRef,
    /// Producers of typed inputs, as indices into `steps`.
    pub input_steps: Vec<usize>,
    pub child_workflow_id: String,
    #[cfg_attr(feature = "mcp-schema", schemars(schema_with = "mcp_uuid_schema"))]
    pub child_run_id: Uuid,
    pub receipt_blake3: String,
}

/// An additive, observational view of a *completed* native V2 child. These
/// fields come from independently matched Temporal server events, not the
/// caller's recipe, a provider receipt or a guessed application clock.
/// The original V1 trace is kept unchanged for existing status consumers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "mcp-schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum OperationDagReadChildPhaseV2 {
    ServerCompletedOwnerUnverified,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "mcp-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct OperationDagReadStepV2 {
    pub operation: OperationRef,
    pub input_steps: Vec<usize>,
    pub child_workflow_id: String,
    #[cfg_attr(feature = "mcp-schema", schemars(schema_with = "mcp_uuid_schema"))]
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
#[cfg_attr(feature = "mcp-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct OperationDagReadTraceV2 {
    pub schema_revision: u16,
    /// The proof only covers native Temporal parent/child Histories. A child
    /// completion is never promoted to an independently verified provider
    /// effect, billed cost or durable owner receipt.
    pub effect_receipt_attestation: OperationDagReadEffectAttestationV2,
    pub steps: Vec<OperationDagReadStepV2>,
}

impl OperationDagReadStepV2 {
    pub fn observed_outcome(&self) -> ObservedStepOutcome {
        completed_step_outcome(&self.operation, &self.receipt_blake3)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "mcp-schema", derive(schemars::JsonSchema))]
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
                safe_identifier(operation)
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

    #[test]
    fn observed_step_projects_failure_stage_and_kind_without_owner_claims() {
        let mut step = OperationDagReadProgressStepV1 {
            instance: OperationInstanceId::from("extract"),
            operation: valid_trace().steps[0].operation.clone(),
            validation: OperationDagReadChildProgressV1::NotObserved,
            execution: OperationDagReadChildProgressV1::NotObserved,
        };
        let waiting = step.observed_outcome();
        assert_eq!(waiting.state, ObservedStepState::WaitingForValidation);
        assert_eq!(waiting.failure_kind, None);
        assert!(waiting.receipt_blake3.is_none());

        step.validation = OperationDagReadChildProgressV1::TimedOut { event_id: 12 };
        let failed = step.observed_outcome();
        assert_eq!(failed.state, ObservedStepState::ValidationFailed);
        assert_eq!(failed.failure_kind, Some(ObservedFailureKind::TimedOut));
        assert_eq!(failed.observed_event_id, Some(12));
        assert!(failed.receipt_blake3.is_none());

        step.validation = OperationDagReadChildProgressV1::Completed { event_id: 12 };
        step.execution = OperationDagReadChildProgressV1::Canceled { event_id: 20 };
        let failed = step.observed_outcome();
        assert_eq!(failed.state, ObservedStepState::ExecutionFailed);
        assert_eq!(failed.failure_kind, Some(ObservedFailureKind::Canceled));
        assert_eq!(failed.observed_event_id, Some(20));
        assert!(failed.next_action.contains("reconcile"));
    }

    #[test]
    fn completed_child_result_refusal_is_not_waiting_for_execution() {
        let mut step = OperationDagReadProgressStepV1 {
            instance: OperationInstanceId::from("extract"),
            operation: valid_trace().steps[0].operation.clone(),
            validation: OperationDagReadChildProgressV1::Rejected { event_id: 4 },
            execution: OperationDagReadChildProgressV1::NotObserved,
        };
        let rejected = step.observed_outcome();
        assert_eq!(rejected.state, ObservedStepState::ValidationFailed);
        assert_eq!(
            rejected.failure_kind,
            Some(ObservedFailureKind::ValidationRejected)
        );
        assert_eq!(rejected.observed_event_id, Some(4));
        assert!(rejected.receipt_blake3.is_none());
        let mut progress = OperationDagReadProgressV1 {
            schema_revision: DAG_READ_PROGRESS_SCHEMA_REVISION_V1,
            steps: vec![step.clone()],
        };
        assert!(progress.has_valid_shape(1));
        progress.steps[0].execution = OperationDagReadChildProgressV1::Running { event_id: 9 };
        assert!(!progress.has_valid_shape(1));

        step.validation = OperationDagReadChildProgressV1::InvalidResult { event_id: 4 };
        assert_eq!(
            step.observed_outcome().failure_kind,
            Some(ObservedFailureKind::InvalidResult)
        );
        step.validation = OperationDagReadChildProgressV1::Completed { event_id: 4 };
        step.execution = OperationDagReadChildProgressV1::InvalidResult { event_id: 9 };
        let invalid = step.observed_outcome();
        assert_eq!(invalid.state, ObservedStepState::ExecutionFailed);
        assert_eq!(
            invalid.failure_kind,
            Some(ObservedFailureKind::InvalidResult)
        );
        assert!(invalid.next_action.contains("reconcile"));
        progress.steps[0] = step;
        assert!(progress.has_valid_shape(1));
        progress.steps[0].execution = OperationDagReadChildProgressV1::Rejected { event_id: 9 };
        assert!(!progress.has_valid_shape(1));
    }

    #[test]
    fn child_completion_is_not_promoted_to_attested_owner_result() {
        let step = OperationDagReadProgressStepV1 {
            instance: OperationInstanceId::from("extract"),
            operation: valid_trace().steps[0].operation.clone(),
            validation: OperationDagReadChildProgressV1::Completed { event_id: 4 },
            execution: OperationDagReadChildProgressV1::Completed { event_id: 9 },
        };
        let incomplete = step.observed_outcome();
        assert_eq!(
            incomplete.state,
            ObservedStepState::ExecutionCompletedReceiptNotObserved
        );
        assert!(incomplete.receipt_blake3.is_none());

        let completed = valid_trace().steps[0].observed_outcome();
        assert_eq!(completed.state, ObservedStepState::CompletedOwnerUnverified);
        assert_eq!(completed.receipt_blake3, Some("b".repeat(64)));
        assert_eq!(completed.failure_kind, None);
        assert!(completed.instance.is_none());
        assert!(!completed.next_action.contains("provider_verified"));
    }
}
