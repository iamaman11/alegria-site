//! Bounded native Temporal History adapter. Only server wire data is decoded
//! here; an observed parent receipt is never an independent owner attestation.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use futures_util::StreamExt;
use operation_protocol::owner_failure_diagnostic::OwnerFailureDiagnosticV1;
use operation_protocol::{
    operation_dag_parent_workflow_id_v2, owner_child_workflow_id_v2, owner_content_hash,
    ArtifactSchema, ExecutionPlan, OperationDagReceiptV1, OperationDagRunV6, OperationInstanceId,
    OperationRef, OwnerInvocationV1, OwnerValidationReportV1, OwnerValidationRequestV1,
    OwnerValidationResultV1, PlanHash, PortId, TemporalExecutionIdentityV4,
    OPERATION_DAG_PARENT_QUEUE_V2, OPERATION_DAG_PARENT_TYPE_V2,
    OPERATION_DAG_RUN_SCHEMA_REVISION_V6, OWNER_OPERATION_CHILD_TYPE_V1,
    OWNER_VALIDATION_CHILD_TYPE_V1, OWNER_VALIDATION_PARENT_TYPE_V1,
};
use prost::Message;
use serde::Serialize;
use temporalio_client::{
    Client, UntypedWorkflow, WorkflowCancelOptions, WorkflowDescribeOptions, WorkflowExecutionInfo,
    WorkflowFetchHistoryOptions,
};
use temporalio_common::protos::temporal::api::{
    common::v1::Payloads,
    failure::v1::Failure,
    history::v1::{history_event::Attributes, HistoryEvent},
};
use tokio::time::timeout;

use super::{PureApplicationError, TemporalConfig};
use crate::native_policy::NativePolicy;

const MAX_HISTORY_EVENTS: usize = 10_000;
const MAX_HISTORY_BYTES: usize = 16 * 1024 * 1024;
// Read all valid native execution results, using the same serialized
// receipt limit as the producer. Keep the existing separate validation
// and child Start decoding bounds.
const MAX_PARENT_START_BYTES: usize = operation_protocol::DAG_MAX_INPUT_BYTES;
const MAX_NATIVE_RECEIPT_BYTES: usize = operation_protocol::DAG_MAX_RESULT_BYTES;
const MAX_NATIVE_VALIDATION_BYTES: usize = 192 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum PureRunStatus {
    TemporalRunning,
    CompletedHistoryObservedOwnerUnverified,
    CompletedOwnerValidationObserved,
    TemporalFailed,
    TemporalCanceled,
    TemporalTerminated,
    TemporalTimedOut,
}

/// Copy-ready locator of one observed completed node. A consumer still
/// checks its own canonical receipt store, scope and operation identity.
#[derive(Debug, PartialEq, Eq, Serialize)]
struct ObservedDispatchReference {
    run_id: String,
    dispatch_key: String,
}

fn dispatch_references(
    request_id: &str,
    receipt: Option<&OperationDagReceiptV1>,
) -> BTreeMap<OperationInstanceId, ObservedDispatchReference> {
    receipt
        .into_iter()
        .flat_map(|receipt| &receipt.owner_results)
        .map(|(instance, result)| {
            (
                instance.clone(),
                ObservedDispatchReference {
                    run_id: request_id.to_owned(),
                    dispatch_key: result.dispatch_execution_key.clone(),
                },
            )
        })
        .collect()
}

// The authenticated History supplies these identities. DTOs, raw errors,
// provider URLs, tenant labels and artifact contents stay out of this view.
#[derive(Serialize)]
struct DiagnosticStep {
    instance: OperationInstanceId,
    operation: OperationRef,
    owner: operation_protocol::OperationOwnerId,
    contract_hash: operation_protocol::ContractHash,
    inputs: BTreeMap<PortId, operation_protocol::ArtifactId>,
    outputs: BTreeMap<PortId, operation_protocol::ArtifactId>,
}

#[derive(Serialize)]
struct HistoryTrace {
    plan_hash: PlanHash,
    history_span_ms: Option<u64>,
    steps: Vec<DiagnosticStep>,
}

fn history_trace(run: &OperationDagRunV6, events: &[HistoryEvent]) -> Result<HistoryTrace> {
    use operation_protocol::ArtifactBinding;
    let timestamp = |event: &HistoryEvent| {
        let t = event.event_time.as_ref()?;
        if !(0..1_000_000_000).contains(&t.nanos) {
            return None;
        }
        t.seconds
            .checked_mul(1000)?
            .checked_add(i64::from(t.nanos / 1_000_000))
    };
    let history_span_ms = events
        .first()
        .and_then(timestamp)
        .zip(events.last().and_then(timestamp))
        .and_then(|(start, end)| u64::try_from(end.checked_sub(start)?).ok());
    let mut steps = Vec::new();
    for node in &run.plan.nodes {
        let command = run
            .owner_commands
            .get(&node.instance)
            .context("missing owner command")?;
        ensure!(
            command.operation == node.operation,
            "incorrect diagnostic owner command"
        );
        let inputs = node
            .inputs
            .iter()
            .map(|(port, binding)| {
                let (ArtifactBinding::External { artifact }
                | ArtifactBinding::Produced { artifact, .. }) = binding;
                (port.clone(), artifact.clone())
            })
            .collect();
        steps.push(DiagnosticStep {
            instance: node.instance.clone(),
            operation: node.operation.clone(),
            owner: command.owner.clone(),
            contract_hash: command.contract_hash.clone(),
            inputs,
            outputs: node.outputs.clone(),
        });
    }
    Ok(HistoryTrace {
        plan_hash: run.plan.hash.clone(),
        history_span_ms,
        steps,
    })
}

#[derive(Serialize)]
pub(crate) struct PureRunObservation {
    status: PureRunStatus,
    request_id: String,
    parent_workflow_id: String,
    parent_workflow_run_id: String,
    history_event_count: usize,
    validation_children_initiated: usize,
    execution_children_initiated: usize,
    validation_children_started: usize,
    execution_children_started: usize,
    history_receipt_plan_consistency_verified: bool,
    owner_receipt_independently_verified: bool,
    receipt: Option<OperationDagReceiptV1>,
    dispatch_references: BTreeMap<OperationInstanceId, ObservedDispatchReference>,
    owner_validation_report: Option<OwnerValidationReportV1>,
    failure_observations: Vec<ObservedChildFailure>,
    run_kind: &'static str,
    #[serde(skip)]
    trace: HistoryTrace,
}

// Separate wire projection. An omitted receipt is never represented as a
// null result on the ordinary GetRun path.
#[derive(Serialize)]
struct DiagnosticView<'a> {
    view: &'static str,
    request_id: &'a str,
    parent_workflow_run_id: &'a str,
    run_kind: &'a str,
    status: PureRunStatus,
    history_event_count: usize,
    execution_children_initiated: usize,
    execution_children_started: usize,
    validation_children_started: usize,
    failure_observations: &'a [ObservedChildFailure],
    history_receipt_plan_consistency_verified: bool,
    owner_receipt_independently_verified: bool,
    receipt_present: bool,
    trace: &'a HistoryTrace,
}

// A compact read and a saved DAG input must refer to the same History bytes.
// Keep the original JSON text across JS boundaries (including 64-bit IDs).
#[derive(Serialize)]
struct OutputReference<'a> {
    dispatch_key: &'a str,
    result_content_hash: String,
}

#[derive(Serialize)]
struct OutputView<'a> {
    operation: &'a OperationRef,
    schema: &'a ArtifactSchema,
    source: SavedSource<'a>,
    byte_length: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    json_text: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    result_ref: Option<OutputReference<'a>>,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum SavedSource<'a> {
    Saved {
        request_id: &'a str,
        step: &'a OperationInstanceId,
        port: &'a PortId,
    },
}

#[derive(Serialize)]
struct RunOutputs<'a> {
    view: &'static str,
    request_id: &'a str,
    parent_workflow_run_id: &'a str,
    status: PureRunStatus,
    history_receipt_plan_consistency_verified: bool,
    owner_receipt_independently_verified: bool,
    outputs: Vec<OutputView<'a>>,
}

impl PureRunObservation {
    pub(crate) fn has_completed_execution(&self) -> bool {
        self.status == PureRunStatus::CompletedHistoryObservedOwnerUnverified
            && self.history_receipt_plan_consistency_verified
    }

    pub(crate) fn saved_output(
        &self,
        step: &OperationInstanceId,
        port: &PortId,
        schema: &ArtifactSchema,
        tenant: &str,
    ) -> Option<&[u8]> {
        let node = self
            .trace
            .steps
            .iter()
            .find(|node| &node.instance == step)?;
        let artifact = self.checked_output(node, port, tenant)?;
        (&artifact.schema == schema).then_some(artifact.payload.as_slice())
    }

    fn checked_output(
        &self,
        node: &DiagnosticStep,
        port: &PortId,
        tenant: &str,
    ) -> Option<&operation_protocol::AdmittedArtifactV1> {
        if !self.has_completed_execution() {
            return None;
        }
        let receipt = self.receipt.as_ref()?;
        let owner = receipt.owner_results.get(&node.instance)?;
        let artifact = owner.outputs.get(port)?;
        let mut matches = receipt
            .produced_evidence
            .iter()
            .filter(|(_, proof)| proof.producer == node.instance && &proof.port == port);
        let (key, proof) = matches.next()?;
        if matches.next().is_some()
            || key != node.outputs.get(port)?
            || key != &proof.artifact_id
            || receipt.artifacts.get(key)? != artifact
            || artifact.scope.run_id != self.request_id
            || artifact.scope.tenant_id != tenant
            || proof.dispatch_execution_key != owner.dispatch_execution_key
            || proof.payload_hash != owner_content_hash(&artifact.payload)
            || !operation_protocol::decode_unique_schema_json(&artifact.payload)
                .ok()?
                .is_object()
        {
            return None;
        }
        Some(artifact)
    }

    pub(crate) fn outputs_view(
        &self,
        tenant: &str,
        selected: Option<(&OperationInstanceId, &PortId)>,
    ) -> Option<impl Serialize + '_> {
        let mut outputs = Vec::new();
        for node in &self.trace.steps {
            for port in node.outputs.keys() {
                if selected.is_some_and(|pair| pair != (&node.instance, port)) {
                    continue;
                }
                let artifact = self.checked_output(node, port, tenant)?;
                outputs.push(OutputView {
                    operation: &node.operation,
                    schema: &artifact.schema,
                    source: SavedSource::Saved {
                        request_id: &self.request_id,
                        step: &node.instance,
                        port,
                    },
                    byte_length: artifact.payload.len(),
                    // A replay locator for the exact selected port. The owner
                    // must still attest its receipt, tenant and History.
                    result_ref: if selected.is_some() {
                        let owner = self.receipt.as_ref()?.owner_results.get(&node.instance)?;
                        Some(OutputReference {
                            dispatch_key: &owner.dispatch_execution_key,
                            result_content_hash: owner_content_hash(&artifact.payload),
                        })
                    } else {
                        None
                    },
                    json_text: if selected.is_some() {
                        Some(std::str::from_utf8(&artifact.payload).ok()?)
                    } else {
                        None
                    },
                });
            }
        }
        if outputs.is_empty() || (selected.is_some() && outputs.len() != 1) {
            return None;
        }
        Some(RunOutputs {
            view: "outputs",
            request_id: &self.request_id,
            parent_workflow_run_id: &self.parent_workflow_run_id,
            status: self.status,
            history_receipt_plan_consistency_verified: self
                .history_receipt_plan_consistency_verified,
            owner_receipt_independently_verified: self.owner_receipt_independently_verified,
            outputs,
        })
    }

    pub(crate) fn diagnostic_view(&self) -> impl Serialize + '_ {
        DiagnosticView {
            view: "diagnostics",
            request_id: &self.request_id,
            parent_workflow_run_id: &self.parent_workflow_run_id,
            run_kind: self.run_kind,
            status: self.status,
            history_event_count: self.history_event_count,
            execution_children_initiated: self.execution_children_initiated,
            execution_children_started: self.execution_children_started,
            validation_children_started: self.validation_children_started,
            failure_observations: &self.failure_observations,
            history_receipt_plan_consistency_verified: self
                .history_receipt_plan_consistency_verified,
            owner_receipt_independently_verified: self.owner_receipt_independently_verified,
            receipt_present: self.receipt.is_some(),
            trace: &self.trace,
        }
    }
}

fn accumulate_history_bytes(count: usize, total: usize, next: usize) -> Result<usize> {
    let updated = total
        .checked_add(next)
        .context("Temporal History byte count overflow")?;
    ensure!(
        count < MAX_HISTORY_EVENTS && updated <= MAX_HISTORY_BYTES,
        "Temporal History exceeds bounded native readback budget"
    );
    Ok(updated)
}

pub(super) fn check_receipt_plan_identity(
    request_id: &str,
    plan_request_id: &str,
    plan_hash: &PlanHash,
    step_ids: &[OperationInstanceId],
    receipt: &OperationDagReceiptV1,
) -> Result<()> {
    ensure!(
        plan_request_id == request_id && receipt.plan_hash == *plan_hash,
        "server Start plan or request identity differs from completed receipt"
    );
    let expected = step_ids.iter().cloned().collect::<BTreeSet<_>>();
    let observed_order = receipt.order.iter().cloned().collect::<BTreeSet<_>>();
    let result_steps = receipt
        .owner_results
        .keys()
        .cloned()
        .collect::<BTreeSet<_>>();
    ensure!(
        !expected.is_empty()
            && expected.len() == step_ids.len()
            && observed_order == expected
            && receipt.order.len() == expected.len()
            && result_steps == expected,
        "native receipt step identities do not match server Start plan"
    );
    Ok(())
}

/// Verify independently fetched server Start History before classifying
/// any state or permitting cancellation; never grant owner/effect attestation.
fn decode_parent_start(
    started: &HistoryEvent,
    request_id: &str,
    tenant: &str,
) -> Result<OperationDagRunV6> {
    let Some(Attributes::WorkflowExecutionStartedEventAttributes(start)) = &started.attributes
    else {
        anyhow::bail!("native parent Start History not observed")
    };
    ensure!(
        started.event_id == 1
            && start.workflow_type.as_ref().is_some_and(|kind| {
                kind.name == OPERATION_DAG_PARENT_TYPE_V2
                    || kind.name == OWNER_VALIDATION_PARENT_TYPE_V1
            })
            && start
                .task_queue
                .as_ref()
                .is_some_and(|queue| queue.name == OPERATION_DAG_PARENT_QUEUE_V2),
        "server History has a different native parent workflow or queue"
    );
    let payloads = start
        .input
        .as_ref()
        .context("native parent Start input missing")?;
    ensure!(
        payloads.payloads.len() == 1
            && !payloads.payloads[0].data.is_empty()
            && payloads.payloads[0].data.len() <= MAX_PARENT_START_BYTES,
        "native parent Start input is not one bounded payload"
    );
    let run: OperationDagRunV6 = serde_json::from_slice(&payloads.payloads[0].data)
        .context("server History contains an invalid typed native Start")?;
    ensure!(
        run.schema_revision == OPERATION_DAG_RUN_SCHEMA_REVISION_V6,
        "server Start has an unexpected native run schema revision"
    );
    ensure!(
        run.plan.canonical_hash()? == run.plan.hash,
        "server Start plan hash is not its independently calculated canonical hash"
    );
    ensure!(
        run.plan.scope.run_id == request_id
            && run.plan.scope.tenant_id == tenant
            && !run.plan.nodes.is_empty(),
        "native parent Start does not match the installed tenant/run scope"
    );
    Ok(run)
}

fn matches_pure_scope(plan: &ExecutionPlan, request_id: &str, tenant: &str) -> bool {
    plan.scope.run_id == request_id
        && plan.scope.tenant_id == tenant
        && !plan.nodes.is_empty()
        && plan.allowed_effects.is_empty()
        && plan
            .nodes
            .iter()
            .all(|node| node.permitted_effects.is_empty())
}

fn check_parent_receipt(
    run: &OperationDagRunV6,
    receipt: &OperationDagReceiptV1,
    request_id: &str,
) -> Result<()> {
    let step_ids = run
        .plan
        .nodes
        .iter()
        .map(|step| step.instance.clone())
        .collect::<Vec<_>>();
    check_receipt_plan_identity(
        request_id,
        &run.plan.scope.run_id,
        &run.plan.hash,
        &step_ids,
        receipt,
    )
}

#[derive(Clone, Copy, Default)]
struct ChildHistoryCounts {
    validation_initiated: usize,
    execution_initiated: usize,
    validation_started: usize,
    execution_started: usize,
}

// An initiation is not a started child. Count only server start events
// correlated to their own earlier initiation and exact workflow identity.
fn count_child_history(events: &[HistoryEvent]) -> Result<ChildHistoryCounts> {
    let mut counts = ChildHistoryCounts::default();
    let mut initiated = BTreeMap::new();
    let mut started = BTreeSet::new();
    for event in events {
        match event.attributes.as_ref() {
            Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(child)) => {
                let validation = child.workflow_id.starts_with("alegria-owner-validate-v1-");
                let execution = child.workflow_id.starts_with("alegria-owner-operation-v2-");
                if validation || execution {
                    ensure!(
                        initiated
                            .insert(event.event_id, (child.workflow_id.as_str(), validation))
                            .is_none(),
                        "duplicate child initiation event"
                    );
                    if validation {
                        counts.validation_initiated += 1;
                    } else {
                        counts.execution_initiated += 1;
                    }
                }
            }
            Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(child)) => {
                if let Some((workflow_id, validation)) = initiated.get(&child.initiated_event_id) {
                    ensure!(
                        event.event_id > child.initiated_event_id
                            && child.workflow_execution.as_ref().is_some_and(|id| {
                                id.workflow_id == *workflow_id && !id.run_id.is_empty()
                            })
                            && started.insert(child.initiated_event_id),
                        "child start differs from its server initiation"
                    );
                    if *validation {
                        counts.validation_started += 1;
                    } else {
                        counts.execution_started += 1;
                    }
                }
            }
            _ => {}
        }
    }
    Ok(counts)
}

// Decode the actual completed event from the bounded History stream, not a
// second get_result RPC. Enforce the wire budget before typed allocation.
fn decode_completed_receipt(payloads: Option<&Payloads>) -> Result<OperationDagReceiptV1> {
    let payloads = payloads.context("completed History result payload missing")?;
    ensure!(
        payloads.payloads.len() == 1
            && !payloads.payloads[0].data.is_empty()
            && payloads.payloads[0].data.len() <= MAX_NATIVE_RECEIPT_BYTES,
        "completed History result is not one bounded receipt payload"
    );
    let receipt: OperationDagReceiptV1 = serde_json::from_slice(&payloads.payloads[0].data)
        .context("completed History contains an invalid typed receipt")?;
    ensure!(
        serde_json::to_vec(&receipt)?.len() <= MAX_NATIVE_RECEIPT_BYTES,
        "native receipt exceeds bounded readback reply budget"
    );
    Ok(receipt)
}

fn decode_validation_payload<T: serde::de::DeserializeOwned>(
    payloads: Option<&Payloads>,
    maximum: usize,
) -> Result<T> {
    let payloads = payloads.context("validation History payload missing")?;
    ensure!(
        payloads.payloads.len() == 1
            && !payloads.payloads[0].data.is_empty()
            && payloads.payloads[0].data.len() <= maximum,
        "validation History payload exceeds typed wire budget"
    );
    Ok(serde_json::from_slice(&payloads.payloads[0].data)?)
}

/// Independently reconstruct the report from the actual parent History:
/// every request is the exact sealed plan input, every Child completion
/// corresponds to its own initiation and started server Run ID, and no
/// executable or unknown Child is admitted in a validation-only history.
fn read_owner_validation_report(
    run: &OperationDagRunV6,
    parent: &TemporalExecutionIdentityV4,
    events: &[HistoryEvent],
    completed: Option<&Payloads>,
) -> Result<OwnerValidationReportV1> {
    let reported: OwnerValidationReportV1 =
        decode_validation_payload(completed, MAX_NATIVE_VALIDATION_BYTES)?;
    let mut requests = BTreeMap::new();
    let mut started = BTreeMap::new();
    let mut observations = Vec::new();
    for event in events {
        match &event.attributes {
            Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(child)) => {
                ensure!(
                    child
                        .workflow_type
                        .as_ref()
                        .is_some_and(|kind| kind.name == OWNER_VALIDATION_CHILD_TYPE_V1),
                    "validation-only History contains another Child type"
                );
                let request: OwnerValidationRequestV1 =
                    decode_validation_payload(child.input.as_ref(), MAX_PARENT_START_BYTES)?;
                request.verify_against_run(run)?;
                ensure!(
                    &request.parent == parent
                        && child.workflow_id
                            == operation_protocol::owner_validation_child_workflow_id_v1(
                                parent,
                                &request.plan_hash,
                                &request.instance
                            )
                        && run.pinned_routes.iter().any(|route| {
                            route.operation == request.operation
                                && child
                                    .task_queue
                                    .as_ref()
                                    .is_some_and(|queue| queue.name == route.task_queue)
                        }),
                    "validation Child identity or queue differs from sealed plan"
                );
                ensure!(
                    requests
                        .insert(event.event_id, (child.workflow_id.clone(), request))
                        .is_none(),
                    "duplicate validation initiation"
                );
            }
            Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(child)) => {
                let (workflow_id, _) = requests
                    .get(&child.initiated_event_id)
                    .context("unbound validation start")?;
                let identity = child
                    .workflow_execution
                    .as_ref()
                    .context("missing validation execution")?;
                ensure!(
                    event.event_id > child.initiated_event_id
                        && identity.workflow_id == *workflow_id
                        && !identity.run_id.is_empty()
                        && started
                            .insert(child.initiated_event_id, (event.event_id, identity.clone()))
                            .is_none(),
                    "validation started identity mismatch"
                );
            }
            Some(Attributes::ChildWorkflowExecutionCompletedEventAttributes(child)) => {
                let (_, request) = requests
                    .remove(&child.initiated_event_id)
                    .context("unbound validation completion")?;
                let (started_event, identity) = started
                    .remove(&child.initiated_event_id)
                    .context("validation completion without start")?;
                ensure!(
                    child.started_event_id == started_event
                        && event.event_id > started_event
                        && child.workflow_execution.as_ref() == Some(&identity),
                    "validation completion identity mismatch"
                );
                let result: OwnerValidationResultV1 =
                    decode_validation_payload(child.result.as_ref(), MAX_NATIVE_VALIDATION_BYTES)?;
                observations.push((request, result));
            }
            _ => {}
        }
    }
    ensure!(
        requests.is_empty() && started.is_empty(),
        "incomplete validation Child History"
    );
    let reconstructed = OwnerValidationReportV1::from_observed(run, parent, &observations)?;
    ensure!(
        reported == reconstructed,
        "validation report differs from actual Child History"
    );
    Ok(reconstructed)
}

/// Observe the exact server run only; never retry or promote owner evidence.
#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum FailurePhase {
    Validation,
    Execution,
}

/// Observed server failure, not an assertion about whether an effect occurred.
#[derive(Serialize)]
struct ObservedChildFailure {
    instance: OperationInstanceId,
    operation: OperationRef,
    phase: FailurePhase,
    event_id: i64,
    diagnostic: Option<OwnerFailureDiagnosticV1>,
}

fn public_failure(mut failure: Option<&Failure>) -> Option<OwnerFailureDiagnosticV1> {
    // SDK child/activity wrappers may carry the application failure as a cause.
    // Never return their message, stack, raw details or encoded attributes.
    for _ in 0..16 {
        let current = failure?;
        if let Some(diagnostic) = OwnerFailureDiagnosticV1::from_temporal_message(&current.message)
        {
            return Some(diagnostic);
        }
        failure = current.cause.as_deref();
    }
    None
}

fn observe_child_failures(
    run: &OperationDagRunV6,
    parent: &TemporalExecutionIdentityV4,
    events: &[HistoryEvent],
) -> Result<Vec<ObservedChildFailure>> {
    let by_id: BTreeMap<_, _> = events.iter().map(|event| (event.event_id, event)).collect();
    let mut failures = Vec::new();
    for event in events {
        let Some(Attributes::ChildWorkflowExecutionFailedEventAttributes(failed)) =
            &event.attributes
        else {
            continue;
        };
        let init = by_id
            .get(&failed.initiated_event_id)
            .context("missing failed Child initiation")?;
        let start = by_id
            .get(&failed.started_event_id)
            .context("missing failed Child start")?;
        let Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(init_attrs)) =
            &init.attributes
        else {
            anyhow::bail!("failed Child initiation differs from History")
        };
        let Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(start_attrs)) =
            &start.attributes
        else {
            anyhow::bail!("failed Child start differs from History")
        };
        ensure!(
            init.event_id < start.event_id
                && start.event_id < event.event_id
                && start_attrs.initiated_event_id == init.event_id
                && start_attrs.workflow_execution == failed.workflow_execution
                && failed.workflow_execution.as_ref().is_some_and(|identity| {
                    identity.workflow_id == init_attrs.workflow_id && !identity.run_id.is_empty()
                }),
            "failed Child identity differs from History"
        );
        let kind = init_attrs
            .workflow_type
            .as_ref()
            .map(|kind| kind.name.as_str());
        let (instance, operation, phase) = match kind {
            Some(OWNER_VALIDATION_CHILD_TYPE_V1) => {
                let request: OwnerValidationRequestV1 =
                    decode_validation_payload(init_attrs.input.as_ref(), MAX_PARENT_START_BYTES)?;
                request.verify_against_run(run)?;
                ensure!(
                    &request.parent == parent
                        && init_attrs.workflow_id
                            == operation_protocol::owner_validation_child_workflow_id_v1(
                                parent,
                                &request.plan_hash,
                                &request.instance,
                            ),
                    "failed validation Child differs from sealed plan"
                );
                (
                    request.instance,
                    request.operation,
                    FailurePhase::Validation,
                )
            }
            Some(OWNER_OPERATION_CHILD_TYPE_V1) => {
                let invocation: OwnerInvocationV1 =
                    decode_validation_payload(init_attrs.input.as_ref(), MAX_HISTORY_BYTES)?;
                let checked = invocation.checked_dispatch;
                ensure!(
                    &invocation.parent == parent
                        && checked.scope == run.plan.scope
                        && checked.plan_hash == run.plan.hash
                        && operation_protocol::checked_execution_key(
                            &checked,
                            &checked.input_hash
                        )? == checked.execution_key
                        && init_attrs.workflow_id
                            == owner_child_workflow_id_v2(&checked.execution_key)
                        && run.plan.nodes.iter().any(|node| {
                            node.instance == checked.instance && node.operation == checked.operation
                        }),
                    "failed execution Child differs from sealed plan"
                );
                (checked.instance, checked.operation, FailurePhase::Execution)
            }
            _ => continue,
        };
        ensure!(
            run.pinned_routes.iter().any(|route| {
                route.operation == operation
                    && init_attrs
                        .task_queue
                        .as_ref()
                        .is_some_and(|queue| queue.name == route.task_queue)
            }),
            "failed Child queue differs from sealed route"
        );
        failures.push(ObservedChildFailure {
            instance,
            operation,
            phase,
            event_id: event.event_id,
            diagnostic: public_failure(failed.failure.as_ref()),
        });
        ensure!(
            failures.len() <= operation_protocol::DAG_MAX_NODES * 2,
            "too many failed Children"
        );
    }
    Ok(failures)
}

/// Locate the exact completed Child in server History. Parent success is
/// not required; the returned candidate is not an owner attestation.
#[cfg(feature = "native-policy")]
fn completed_archive_child(
    events: &[HistoryEvent],
    step: &OperationInstanceId,
) -> Result<(
    TemporalExecutionIdentityV4,
    operation_protocol::OwnerResultV1,
)> {
    let mut selected = None;
    for event in events {
        let Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(init)) =
            &event.attributes
        else {
            continue;
        };
        if !init
            .workflow_type
            .as_ref()
            .is_some_and(|kind| kind.name == OWNER_OPERATION_CHILD_TYPE_V1)
        {
            continue;
        }
        let invocation: OwnerInvocationV1 =
            decode_validation_payload(init.input.as_ref(), MAX_HISTORY_BYTES)?;
        if &invocation.checked_dispatch.instance == step {
            ensure!(
                selected.is_none(),
                "archive step has duplicate Child initiation"
            );
            ensure!(
                init.workflow_id
                    == owner_child_workflow_id_v2(&invocation.checked_dispatch.execution_key),
                "archive Child workflow identity differs from invocation"
            );
            selected = Some((
                event.event_id,
                init.workflow_id.clone(),
                invocation.checked_dispatch.execution_key,
            ));
        }
    }
    let (init_id, workflow_id, dispatch) = selected.context("archive step not initiated")?;
    let mut started = None;
    let mut completed = None;
    for event in events {
        match &event.attributes {
            Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(child))
                if child.initiated_event_id == init_id =>
            {
                let execution = child
                    .workflow_execution
                    .as_ref()
                    .context("missing archive Child execution")?;
                ensure!(
                    started.is_none()
                        && event.event_id > init_id
                        && execution.workflow_id == workflow_id
                        && !execution.run_id.is_empty(),
                    "archive Child start identity mismatch"
                );
                started = Some((event.event_id, execution.clone()));
            }
            Some(Attributes::ChildWorkflowExecutionCompletedEventAttributes(child))
                if child.initiated_event_id == init_id =>
            {
                let (started_id, execution) = started
                    .as_ref()
                    .context("archive Child completion without start")?;
                ensure!(
                    completed.is_none()
                        && event.event_id > *started_id
                        && child.started_event_id == *started_id
                        && child.workflow_execution.as_ref() == Some(execution),
                    "archive Child completion identity mismatch"
                );
                let result: operation_protocol::OwnerResultV1 =
                    decode_validation_payload(child.result.as_ref(), MAX_NATIVE_RECEIPT_BYTES)?;
                ensure!(
                    result.dispatch_execution_key == dispatch,
                    "archive Child result dispatch mismatch"
                );
                completed = Some((
                    TemporalExecutionIdentityV4 {
                        workflow_id: execution.workflow_id.clone(),
                        run_id: execution.run_id.clone(),
                    },
                    result,
                ));
            }
            _ => {}
        }
    }
    completed.context("archive step has not completed")
}

/// Independently prove the selected completed Child, exact original Start,
/// validation barrier and immutable result before reading the paid ledger.
#[cfg(feature = "native-policy")]
pub(super) async fn attest_archive_owner(
    client: Client,
    config: &TemporalConfig,
    request_id: &str,
    tenant: &str,
    policy: &NativePolicy,
    routes: &operation_protocol::TrustedRouteCatalog,
    step: &OperationInstanceId,
) -> Result<(temporal_owner_history::ObservedCompletedOwnerV1, String)> {
    let (parent, run, events) =
        read_parent_history(client.clone(), config, request_id, tenant, Some(policy)).await?;
    ensure!(
        run.plan.nodes.iter().any(|node| &node.instance == step),
        "archive step absent from sealed plan"
    );
    let (child, result) = completed_archive_child(&events, step)?;
    let proof = temporal_owner_history::attest_completed_owner_v1(
        &client,
        config.namespace(),
        &parent,
        &child,
        routes,
    )
    .await?;
    ensure!(
        &proof.invocation().checked_dispatch.instance == step
            && proof.invocation().checked_dispatch.scope.run_id == request_id
            && proof.invocation().checked_dispatch.scope.tenant_id == tenant
            && serde_json::to_vec(proof.result())? == serde_json::to_vec(&result)?,
        "archive result differs from the exact selected Child completion"
    );
    Ok((proof, child.run_id))
}

async fn read_parent_history(
    client: Client,
    config: &TemporalConfig,
    request_id: &str,
    tenant: &str,
    policy: Option<&NativePolicy>,
) -> Result<(
    TemporalExecutionIdentityV4,
    OperationDagRunV6,
    Vec<HistoryEvent>,
)> {
    let workflow_id = operation_dag_parent_workflow_id_v2(request_id);
    let handle = client.get_workflow_handle::<UntypedWorkflow>(workflow_id.clone());
    let description = timeout(
        Duration::from_secs(5),
        handle.describe(WorkflowDescribeOptions::builder().build()),
    )
    .await
    .context("native parent Describe timed out")??;
    let server_run_id = description.run_id().to_owned();
    ensure!(!server_run_id.is_empty(), "server parent Run ID missing");
    let exact_handle = WorkflowExecutionInfo::builder()
        .namespace(config.namespace.clone())
        .workflow_id(workflow_id.clone())
        .run_id(server_run_id.clone())
        .build()
        .bind_untyped(client);
    // Stream one event at a time; into_events() first allocates the entire
    // History and renders a post-hoc event count ineffective as a bound.
    let events = timeout(Duration::from_secs(15), async {
        let mut history =
            exact_handle.fetch_history(WorkflowFetchHistoryOptions::builder().build());
        let mut events = Vec::new();
        let mut total_bytes = 0;
        while let Some(event) = history.next().await {
            let event = event.context("native parent History read failed")?;
            total_bytes = accumulate_history_bytes(events.len(), total_bytes, event.encoded_len())?;
            events.push(event);
        }
        Ok::<_, anyhow::Error>(events)
    })
    .await
    .context("Temporal History read outcome unknown")??;
    let started = events
        .first()
        .context("native parent Start History not observed")?;
    let run = decode_parent_start(started, request_id, tenant)?;
    if !matches_pure_scope(&run.plan, request_id, tenant) {
        let Some(Attributes::WorkflowExecutionStartedEventAttributes(start)) = &started.attributes
        else {
            anyhow::bail!("native parent Start History missing");
        };
        let bytes = &start
            .input
            .as_ref()
            .context("missing Start input")?
            .payloads[0]
            .data;
        policy
            .ok_or(PureApplicationError::PolicyUnavailable)?
            .verify_start(request_id, bytes)
            .await?;
    }
    Ok((
        TemporalExecutionIdentityV4 {
            workflow_id,
            run_id: server_run_id,
        },
        run,
        events,
    ))
}

pub(crate) async fn observe(
    client: Client,
    config: &TemporalConfig,
    request_id: &str,
    tenant: &str,
    policy: Option<&NativePolicy>,
) -> Result<PureRunObservation> {
    let (parent, run, events) =
        read_parent_history(client, config, request_id, tenant, policy).await?;
    let workflow_id = parent.workflow_id;
    let server_run_id = parent.run_id;
    let started = events
        .first()
        .context("native parent Start History not observed")?;
    let validation_only = matches!(
        &started.attributes,
        Some(Attributes::WorkflowExecutionStartedEventAttributes(start))
            if start.workflow_type.as_ref().is_some_and(|kind| kind.name == OWNER_VALIDATION_PARENT_TYPE_V1)
    );
    let children = count_child_history(&events)?;
    if validation_only {
        ensure!(
            children.execution_initiated == 0
                && children.execution_started == 0
                && events.iter().all(|event| match &event.attributes {
                    Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(
                        child,
                    )) => {
                        child
                            .workflow_type
                            .as_ref()
                            .is_some_and(|kind| kind.name == OWNER_VALIDATION_CHILD_TYPE_V1)
                    }
                    _ => true,
                }),
            "validation-only parent contains non-validation child"
        );
    }
    let mut state = PureRunStatus::TemporalRunning;
    let mut completed_payload = None;
    for event in &events {
        match event.attributes.as_ref() {
            Some(Attributes::WorkflowExecutionCompletedEventAttributes(completed)) => {
                completed_payload = completed.result.as_ref();
                state = if validation_only {
                    PureRunStatus::CompletedOwnerValidationObserved
                } else {
                    PureRunStatus::CompletedHistoryObservedOwnerUnverified
                };
            }
            Some(Attributes::WorkflowExecutionFailedEventAttributes(_)) => {
                state = PureRunStatus::TemporalFailed;
            }
            Some(Attributes::WorkflowExecutionCanceledEventAttributes(_)) => {
                state = PureRunStatus::TemporalCanceled;
            }
            Some(Attributes::WorkflowExecutionTerminatedEventAttributes(_)) => {
                state = PureRunStatus::TemporalTerminated;
            }
            Some(Attributes::WorkflowExecutionTimedOutEventAttributes(_)) => {
                state = PureRunStatus::TemporalTimedOut;
            }
            Some(Attributes::WorkflowExecutionContinuedAsNewEventAttributes(_)) => {
                anyhow::bail!("unexpected native pure parent continuation")
            }
            _ => {}
        }
    }
    let receipt: Option<OperationDagReceiptV1> =
        if state == PureRunStatus::CompletedHistoryObservedOwnerUnverified {
            let result = decode_completed_receipt(completed_payload)?;
            ensure!(
                !result.order.is_empty() && result.order.len() == result.owner_results.len(),
                "completed History has an invalid native owner result count"
            );
            check_parent_receipt(&run, &result, request_id)?;
            Some(result)
        } else {
            None
        };
    let owner_validation_report = if state == PureRunStatus::CompletedOwnerValidationObserved {
        let parent = TemporalExecutionIdentityV4 {
            workflow_id: workflow_id.clone(),
            run_id: server_run_id.clone(),
        };
        Some(read_owner_validation_report(
            &run,
            &parent,
            &events,
            completed_payload,
        )?)
    } else {
        None
    };
    let failure_observations = if state == PureRunStatus::TemporalFailed {
        observe_child_failures(
            &run,
            &TemporalExecutionIdentityV4 {
                workflow_id: workflow_id.clone(),
                run_id: server_run_id.clone(),
            },
            &events,
        )?
    } else {
        Vec::new()
    };
    Ok(PureRunObservation {
        trace: history_trace(&run, &events)?,
        status: state,
        request_id: request_id.to_owned(),
        parent_workflow_id: workflow_id,
        parent_workflow_run_id: server_run_id,
        history_event_count: events.len(),
        validation_children_initiated: children.validation_initiated,
        execution_children_initiated: children.execution_initiated,
        validation_children_started: children.validation_started,
        execution_children_started: children.execution_started,
        history_receipt_plan_consistency_verified: receipt.is_some(),
        owner_receipt_independently_verified: false,
        dispatch_references: dispatch_references(request_id, receipt.as_ref()),
        receipt,
        owner_validation_report,
        failure_observations,
        run_kind: if validation_only {
            "owner_validation"
        } else {
            "execution"
        },
    })
}

/// Compare the observed output DTO bytes and schemas by step and port only.
/// Execution keys, run-scoped provenance and receipt bytes are not business
/// outputs. Equal bytes do not prove semantic equivalence or owner attestation.
fn output_fingerprints(
    receipt: &OperationDagReceiptV1,
) -> BTreeMap<OperationInstanceId, BTreeMap<PortId, (ArtifactSchema, String)>> {
    receipt
        .owner_results
        .iter()
        .map(|(step, result)| {
            let ports = result
                .outputs
                .iter()
                .map(|(port, artifact)| {
                    (
                        port.clone(),
                        (
                            artifact.schema.clone(),
                            owner_content_hash(&artifact.payload),
                        ),
                    )
                })
                .collect();
            (step.clone(), ports)
        })
        .collect()
}

#[derive(Serialize)]
pub(crate) struct PureRunComparison {
    first_request_id: String,
    second_request_id: String,
    first_parent_workflow_run_id: String,
    second_parent_workflow_run_id: String,
    first_plan_hash: PlanHash,
    second_plan_hash: PlanHash,
    same_exact_plan_hash: bool,
    same_observed_output_bytes_and_schemas: bool,
    comparison_level: &'static str,
    owner_receipt_independently_verified: bool,
}

pub(super) fn compare_observed(
    first: PureRunObservation,
    second: PureRunObservation,
) -> std::result::Result<PureRunComparison, PureApplicationError> {
    let (Some(first_receipt), Some(second_receipt)) = (&first.receipt, &second.receipt) else {
        return Err(PureApplicationError::RunsNotBothCompleted);
    };
    if first.status != PureRunStatus::CompletedHistoryObservedOwnerUnverified
        || second.status != PureRunStatus::CompletedHistoryObservedOwnerUnverified
        || !first.history_receipt_plan_consistency_verified
        || !second.history_receipt_plan_consistency_verified
    {
        return Err(PureApplicationError::RunsNotBothCompleted);
    }
    Ok(PureRunComparison {
        first_request_id: first.request_id,
        second_request_id: second.request_id,
        first_parent_workflow_run_id: first.parent_workflow_run_id,
        second_parent_workflow_run_id: second.parent_workflow_run_id,
        first_plan_hash: first_receipt.plan_hash.clone(),
        second_plan_hash: second_receipt.plan_hash.clone(),
        same_exact_plan_hash: first_receipt.plan_hash == second_receipt.plan_hash,
        same_observed_output_bytes_and_schemas: output_fingerprints(first_receipt)
            == output_fingerprints(second_receipt),
        comparison_level: "temporal_history_and_unverified_owner_receipts",
        owner_receipt_independently_verified: false,
    })
}

#[derive(Serialize)]
pub(crate) struct PureCancelRequested {
    status: &'static str,
    request_id: String,
    parent_workflow_id: String,
    parent_workflow_run_id: String,
    cancellation_observed: bool,
}

/// An exact observed server Run ID, never a new Start or a latest-run alias.
pub(super) async fn cancel_observed(
    client: Client,
    config: &TemporalConfig,
    observation: PureRunObservation,
) -> std::result::Result<PureCancelRequested, PureApplicationError> {
    if observation.status != PureRunStatus::TemporalRunning {
        return Err(PureApplicationError::RunNotCancellable);
    }
    let handle = WorkflowExecutionInfo::builder()
        .namespace(config.namespace.clone())
        .workflow_id(observation.parent_workflow_id.clone())
        .run_id(observation.parent_workflow_run_id.clone())
        .build()
        .bind_untyped(client);
    timeout(
        Duration::from_secs(15),
        handle.cancel(
            WorkflowCancelOptions::builder()
                .reason("site architect requested cancellation")
                .build(),
        ),
    )
    .await
    .map_err(|error| PureApplicationError::CancelOutcomeUnknown(error.into()))?
    .map_err(|error| PureApplicationError::CancelOutcomeUnknown(error.into()))?;
    Ok(PureCancelRequested {
        status: "cancel_requested",
        request_id: observation.request_id,
        parent_workflow_id: observation.parent_workflow_id,
        parent_workflow_run_id: observation.parent_workflow_run_id,
        cancellation_observed: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_status_keeps_existing_wire_and_never_promotes_owner_proof() {
        assert_eq!(
            serde_json::to_string(&PureRunStatus::CompletedHistoryObservedOwnerUnverified).unwrap(),
            "\"completed_history_observed_owner_unverified\""
        );
        assert_eq!(
            serde_json::to_string(&PureRunStatus::TemporalFailed).unwrap(),
            "\"temporal_failed\""
        );
    }

    #[test]
    fn completion_receipt_is_bounded_before_decoding() {
        use temporalio_common::protos::temporal::api::common::v1::Payload;

        let receipt = OperationDagReceiptV1 {
            plan_hash: PlanHash("plan".into()),
            order: Vec::new(),
            artifacts: BTreeMap::new(),
            produced_evidence: BTreeMap::new(),
            owner_results: BTreeMap::new(),
        };
        let mut payloads = Payloads {
            payloads: vec![Payload {
                data: serde_json::to_vec(&receipt).unwrap(),
                ..Default::default()
            }],
        };
        assert_eq!(
            decode_completed_receipt(Some(&payloads)).unwrap().plan_hash,
            receipt.plan_hash
        );
        // A receipt that was valid at execution time must not become
        // unreadable merely because it exceeds the old 192 KiB cap.
        let mut large = receipt.clone();
        large.artifacts.insert(
            "result".into(),
            operation_protocol::AdmittedArtifactV1 {
                schema: ArtifactSchema {
                    id: "fixture.result".into(),
                    revision: 1,
                },
                scope: operation_protocol::RunScope {
                    tenant_id: "tenant".into(),
                    run_id: "fixture-run".into(),
                },
                provenance: "fixture".into(),
                payload: vec![255; 256 * 1024],
            },
        );
        let bytes = serde_json::to_vec(&large).unwrap();
        assert!(bytes.len() > 512 * 1024);
        assert!(bytes.len() <= operation_protocol::DAG_MAX_RESULT_BYTES);
        payloads.payloads[0].data = bytes;
        assert_eq!(
            decode_completed_receipt(Some(&payloads)).unwrap().artifacts,
            large.artifacts
        );
        assert!(decode_completed_receipt(None).is_err());
        payloads.payloads[0].data = b"not-json".to_vec();
        assert!(decode_completed_receipt(Some(&payloads)).is_err());
        payloads.payloads[0].data = vec![b' '; MAX_NATIVE_RECEIPT_BYTES + 1];
        assert!(decode_completed_receipt(Some(&payloads)).is_err());
        payloads.payloads.push(Payload::default());
        assert!(decode_completed_receipt(Some(&payloads)).is_err());
    }

    #[test]
    fn initiated_child_is_not_counted_as_started() {
        use temporalio_common::protos::temporal::api::{
            common::v1::WorkflowExecution,
            history::v1::{
                ChildWorkflowExecutionStartedEventAttributes,
                StartChildWorkflowExecutionInitiatedEventAttributes,
            },
        };

        let workflow_id = "alegria-owner-operation-v2-fixture".to_owned();
        let init = HistoryEvent {
            event_id: 2,
            attributes: Some(
                Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(
                    StartChildWorkflowExecutionInitiatedEventAttributes {
                        workflow_id: workflow_id.clone(),
                        ..Default::default()
                    },
                ),
            ),
            ..Default::default()
        };
        let started = HistoryEvent {
            event_id: 3,
            attributes: Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(
                ChildWorkflowExecutionStartedEventAttributes {
                    initiated_event_id: 2,
                    workflow_execution: Some(WorkflowExecution {
                        workflow_id,
                        run_id: "server-run".to_owned(),
                    }),
                    ..Default::default()
                },
            )),
            ..Default::default()
        };
        let counts = count_child_history(std::slice::from_ref(&init)).unwrap();
        assert_eq!(counts.execution_initiated, 1);
        assert_eq!(counts.execution_started, 0);
        let counts = count_child_history(&[init.clone(), started.clone()]).unwrap();
        assert_eq!(counts.execution_started, 1);
        assert!(count_child_history(&[init, started.clone(), started]).is_err());
    }

    #[test]
    fn failure_readback_does_not_expose_raw_provider_messages() {
        let failure = Failure {
            message: "provider secret should not escape".into(),
            cause: Some(Box::new(Failure {
                message: "alegria.owner.failure.v1:fixture.invalid_item:1".into(),
                ..Default::default()
            })),
            ..Default::default()
        };
        assert_eq!(
            public_failure(Some(&failure)),
            Some(OwnerFailureDiagnosticV1 {
                code: "fixture.invalid_item".into(),
                item_index: Some(1),
            })
        );
        assert!(public_failure(Some(&Failure {
            message: "provider secret should not escape".into(),
            ..Default::default()
        }))
        .is_none());
    }

    #[cfg(feature = "native-policy")]
    #[test]
    fn completed_archive_child_survives_parent_failure_but_requires_exact_completion() {
        use operation_protocol::{CheckedDispatch, IdempotencyPolicy, OwnerResultV1, RunScope};
        use temporalio_common::protos::temporal::api::{
            common::v1::{Payload, WorkflowExecution, WorkflowType},
            history::v1::{
                ChildWorkflowExecutionCompletedEventAttributes,
                ChildWorkflowExecutionStartedEventAttributes,
                StartChildWorkflowExecutionInitiatedEventAttributes,
                WorkflowExecutionFailedEventAttributes,
            },
        };

        let step = OperationInstanceId("paid".into());
        let dispatch = "a".repeat(64);
        let workflow_id = owner_child_workflow_id_v2(&dispatch);
        let invocation = OwnerInvocationV1 {
            schema_revision: operation_protocol::OWNER_INVOCATION_SCHEMA_REVISION,
            parent: TemporalExecutionIdentityV4 {
                workflow_id: "parent".into(),
                run_id: "parent-run".into(),
            },
            checked_dispatch: CheckedDispatch {
                plan_hash: PlanHash("plan".into()),
                scope: RunScope {
                    tenant_id: "tenant".into(),
                    run_id: "run".into(),
                },
                instance: step.clone(),
                operation: OperationRef {
                    id: "fixture.paid".into(),
                    revision: 1,
                },
                owner: "fixture".into(),
                effects: BTreeSet::new(),
                idempotency: IdempotencyPolicy::AtMostOnce,
                input_hash: "input".into(),
                execution_key: dispatch.clone(),
            },
            command_bytes: b"{}".to_vec(),
            bound_inputs: BTreeMap::new(),
        };
        let payload = |data: Vec<u8>| {
            Some(Payloads {
                payloads: vec![Payload {
                    data,
                    ..Default::default()
                }],
            })
        };
        let execution = WorkflowExecution {
            workflow_id: workflow_id.clone(),
            run_id: "exact-child-run".into(),
        };
        let init = HistoryEvent {
            event_id: 2,
            attributes: Some(
                Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(
                    StartChildWorkflowExecutionInitiatedEventAttributes {
                        workflow_id,
                        workflow_type: Some(WorkflowType {
                            name: OWNER_OPERATION_CHILD_TYPE_V1.into(),
                        }),
                        input: payload(serde_json::to_vec(&invocation).unwrap()),
                        ..Default::default()
                    },
                ),
            ),
            ..Default::default()
        };
        let started = HistoryEvent {
            event_id: 3,
            attributes: Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(
                ChildWorkflowExecutionStartedEventAttributes {
                    initiated_event_id: 2,
                    workflow_execution: Some(execution.clone()),
                    ..Default::default()
                },
            )),
            ..Default::default()
        };
        let result = OwnerResultV1 {
            dispatch_execution_key: dispatch,
            outputs: BTreeMap::new(),
            receipt_bytes: b"paid receipt".to_vec(),
        };
        let completed = HistoryEvent {
            event_id: 4,
            attributes: Some(Attributes::ChildWorkflowExecutionCompletedEventAttributes(
                ChildWorkflowExecutionCompletedEventAttributes {
                    initiated_event_id: 2,
                    started_event_id: 3,
                    workflow_execution: Some(execution),
                    result: payload(serde_json::to_vec(&result).unwrap()),
                    ..Default::default()
                },
            )),
            ..Default::default()
        };
        let failed = HistoryEvent {
            event_id: 5,
            attributes: Some(Attributes::WorkflowExecutionFailedEventAttributes(
                WorkflowExecutionFailedEventAttributes::default(),
            )),
            ..Default::default()
        };
        let events = vec![init.clone(), started.clone(), completed.clone(), failed];
        let (child, observed) = completed_archive_child(&events, &step).unwrap();
        assert_eq!(child.run_id, "exact-child-run");
        assert_eq!(observed.receipt_bytes, result.receipt_bytes);
        assert!(completed_archive_child(&events[..3], &step).is_ok());
        assert!(completed_archive_child(&events[..2], &step).is_err());
        assert!(completed_archive_child(&events, &"other".into()).is_err());
        assert!(completed_archive_child(&[init.clone(), completed.clone()], &step).is_err());
        assert!(completed_archive_child(
            &[init.clone(), started.clone(), completed.clone(), completed],
            &step
        )
        .is_err());
        assert!(completed_archive_child(&[init.clone(), init, started], &step).is_err());
    }

    #[test]
    fn history_readback_has_streaming_bounds() {
        assert_eq!(
            accumulate_history_bytes(0, 0, MAX_HISTORY_BYTES).unwrap(),
            MAX_HISTORY_BYTES
        );
        assert!(accumulate_history_bytes(0, 0, MAX_HISTORY_BYTES + 1).is_err());
        assert!(accumulate_history_bytes(MAX_HISTORY_EVENTS, 0, 1).is_err());
        assert!(accumulate_history_bytes(0, usize::MAX, 1).is_err());
    }

    #[test]
    fn read_and_cancel_require_exact_tenant_request_and_zero_effect_plan() {
        use operation_protocol::{OperationNode, OperationRef, RunScope, PLAN_SCHEMA_REVISION};

        let mut plan = ExecutionPlan {
            schema_revision: PLAN_SCHEMA_REVISION,
            scope: RunScope {
                tenant_id: "pilot".into(),
                run_id: "request".into(),
            },
            allowed_effects: BTreeSet::new(),
            external_artifacts: BTreeMap::new(),
            pinned_contracts: Vec::new(),
            nodes: vec![OperationNode {
                instance: "one_step".into(),
                operation: OperationRef {
                    id: "semantic.entity_spans".into(),
                    revision: 1,
                },
                inputs: BTreeMap::new(),
                outputs: BTreeMap::new(),
                after: BTreeSet::new(),
                permitted_effects: BTreeSet::new(),
            }],
            hash: PlanHash("fixture".into()),
        };
        assert!(matches_pure_scope(&plan, "request", "pilot"));
        assert!(!matches_pure_scope(&plan, "request", "other"));
        assert!(!matches_pure_scope(&plan, "other", "pilot"));
        plan.allowed_effects.insert("test.effect".into());
        assert!(!matches_pure_scope(&plan, "request", "pilot"));
        plan.allowed_effects.clear();
        plan.nodes[0].permitted_effects.insert("test.effect".into());
        assert!(!matches_pure_scope(&plan, "request", "pilot"));
        plan.nodes.clear();
        assert!(!matches_pure_scope(&plan, "request", "pilot"));
    }

    #[test]
    fn output_comparison_excludes_run_provenance_but_not_payload_or_schema() {
        use operation_protocol::{AdmittedArtifactV1, OwnerResultV1, RunScope};

        let mut first = OperationDagReceiptV1 {
            plan_hash: PlanHash("first-plan".into()),
            order: vec!["step".into()],
            artifacts: BTreeMap::new(),
            produced_evidence: BTreeMap::new(),
            owner_results: BTreeMap::from([(
                "step".into(),
                OwnerResultV1 {
                    dispatch_execution_key: "first-key".into(),
                    outputs: BTreeMap::from([(
                        "output".into(),
                        AdmittedArtifactV1 {
                            schema: ArtifactSchema {
                                id: "test.output".into(),
                                revision: 1,
                            },
                            scope: RunScope {
                                tenant_id: "pilot".into(),
                                run_id: "first".into(),
                            },
                            provenance: "first-receipt".into(),
                            payload: b"one".to_vec(),
                        },
                    )]),
                    receipt_bytes: b"first".to_vec(),
                },
            )]),
        };
        let step = OperationInstanceId("step".into());
        assert_eq!(
            dispatch_references("first", Some(&first)),
            BTreeMap::from([(
                step.clone(),
                ObservedDispatchReference {
                    run_id: "first".into(),
                    dispatch_key: "first-key".into(),
                },
            )])
        );
        assert!(dispatch_references("first", None).is_empty());
        let mut second = first.clone();
        let port = PortId("output".into());
        second.plan_hash = PlanHash("second-plan".into());
        let result = second.owner_results.get_mut(&step).unwrap();
        result.dispatch_execution_key = "second-key".into();
        result.receipt_bytes = b"second".to_vec();
        let artifact = result.outputs.get_mut(&port).unwrap();
        artifact.scope.run_id = "second".into();
        artifact.provenance = "second-receipt".into();
        assert_eq!(output_fingerprints(&first), output_fingerprints(&second));
        first
            .owner_results
            .get_mut(&step)
            .unwrap()
            .outputs
            .get_mut(&port)
            .unwrap()
            .payload = b"two".to_vec();
        assert_ne!(output_fingerprints(&first), output_fingerprints(&second));
    }

    #[test]
    fn native_receipt_must_match_exact_server_start_plan_and_step_set() {
        let run_id = "2b65f0b4-1e4d-40c3-8ef4-e8fe1a94d8cc";
        let hash = PlanHash("verified-plan-hash".into());
        let first = OperationInstanceId("first".into());
        let second = OperationInstanceId("second".into());
        let nodes = vec![first.clone(), second.clone()];
        let mut receipt = OperationDagReceiptV1 {
            plan_hash: hash.clone(),
            order: nodes.clone(),
            artifacts: BTreeMap::new(),
            produced_evidence: BTreeMap::new(),
            owner_results: BTreeMap::from([
                (
                    first.clone(),
                    operation_protocol::OwnerResultV1 {
                        dispatch_execution_key: "first".into(),
                        outputs: BTreeMap::new(),
                        receipt_bytes: Vec::new(),
                    },
                ),
                (
                    second.clone(),
                    operation_protocol::OwnerResultV1 {
                        dispatch_execution_key: "second".into(),
                        outputs: BTreeMap::new(),
                        receipt_bytes: Vec::new(),
                    },
                ),
            ]),
        };
        assert!(check_receipt_plan_identity(run_id, run_id, &hash, &nodes, &receipt).is_ok());
        assert!(check_receipt_plan_identity("another", run_id, &hash, &nodes, &receipt).is_err());
        assert!(check_receipt_plan_identity(
            run_id,
            run_id,
            &hash,
            &[first.clone(), first.clone()],
            &receipt
        )
        .is_err());
        assert!(check_receipt_plan_identity(
            run_id,
            run_id,
            &PlanHash("forged".into()),
            &nodes,
            &receipt
        )
        .is_err());
        receipt.order.push(first.clone());
        assert!(check_receipt_plan_identity(run_id, run_id, &hash, &nodes, &receipt).is_err());
        receipt.order.pop();
        receipt.owner_results.remove(&second);
        assert!(check_receipt_plan_identity(run_id, run_id, &hash, &nodes, &receipt).is_err());
        assert!(decode_parent_start(&HistoryEvent::default(), run_id, "pilot").is_err());
        let incomplete_start = HistoryEvent {
            event_id: 1,
            attributes: Some(Attributes::WorkflowExecutionStartedEventAttributes(
                Default::default(),
            )),
            ..Default::default()
        };
        assert!(decode_parent_start(&incomplete_start, run_id, "pilot").is_err());
    }
}
