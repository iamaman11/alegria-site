//! Bounded native Temporal History adapter. Only server wire data is decoded
//! here; an observed parent receipt is never an independent owner attestation.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use futures_util::StreamExt;
use operation_protocol::{
    operation_dag_parent_workflow_id_v2, owner_content_hash, ArtifactSchema, ExecutionPlan,
    OperationDagReceiptV1, OperationDagRunV6, OperationInstanceId, PlanHash, PortId,
    OPERATION_DAG_PARENT_QUEUE_V2, OPERATION_DAG_PARENT_TYPE_V2,
    OPERATION_DAG_RUN_SCHEMA_REVISION_V6,
};
use prost::Message;
use serde::Serialize;
use temporalio_client::{
    Client, UntypedWorkflow, WorkflowCancelOptions, WorkflowDescribeOptions, WorkflowExecutionInfo,
    WorkflowFetchHistoryOptions,
};
use temporalio_common::protos::temporal::api::{
    common::v1::Payloads,
    history::v1::{history_event::Attributes, HistoryEvent},
};
use tokio::time::timeout;

use super::{PureApplicationError, TemporalConfig};

const MAX_HISTORY_EVENTS: usize = 10_000;
const MAX_HISTORY_BYTES: usize = 16 * 1024 * 1024;
const MAX_PARENT_START_BYTES: usize = 1024 * 1024;
const MAX_NATIVE_RECEIPT_BYTES: usize = 192 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum PureRunStatus {
    TemporalRunning,
    CompletedHistoryObservedOwnerUnverified,
    TemporalFailed,
    TemporalCanceled,
    TemporalTerminated,
    TemporalTimedOut,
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
            && start
                .workflow_type
                .as_ref()
                .is_some_and(|kind| kind.name == OPERATION_DAG_PARENT_TYPE_V2)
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
        matches_pure_scope(&run.plan, request_id, tenant),
        "native parent Start does not match the installed pure tenant/run scope"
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

/// Observe the exact server run only; never retry or promote owner evidence.
pub(crate) async fn observe(
    client: Client,
    config: &TemporalConfig,
    request_id: &str,
    tenant: &str,
) -> Result<PureRunObservation> {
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
    let children = count_child_history(&events)?;
    let mut state = PureRunStatus::TemporalRunning;
    let mut completed_payload = None;
    for event in &events {
        match event.attributes.as_ref() {
            Some(Attributes::WorkflowExecutionCompletedEventAttributes(completed)) => {
                completed_payload = completed.result.as_ref();
                state = PureRunStatus::CompletedHistoryObservedOwnerUnverified;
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
    Ok(PureRunObservation {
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
        receipt,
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
        let mut second = first.clone();
        let step = OperationInstanceId("step".into());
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
