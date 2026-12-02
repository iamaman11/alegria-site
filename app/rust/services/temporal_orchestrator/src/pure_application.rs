//! Provider-free application operations shared by native transport adapters.
//! No stdin/stdout, environment reads, HTTP, or provider selection belongs here.

use std::{collections::BTreeSet, time::Duration};

use anyhow::{ensure, Context, Result};
use futures_util::StreamExt;
use operation_protocol::{
    compile_inline_pure_recipe, compile_inline_pure_step_v1, operation_dag_parent_workflow_id_v2,
    InlinePureRecipe, OperationDagReceiptV1, OperationDagRunV6, OperationInstanceId, OperationRef,
    PlanHash, TrustedRouteCatalog, OPERATION_DAG_PARENT_QUEUE_V2, OPERATION_DAG_PARENT_TYPE_V2,
    OPERATION_DAG_RUN_SCHEMA_REVISION_V6,
};
use prost::Message;
use serde::Serialize;
use temporalio_client::{
    Client, ClientOptions, Connection, ConnectionOptions, UntypedWorkflow, WorkflowDescribeOptions,
    WorkflowExecutionInfo, WorkflowFetchHistoryOptions, WorkflowGetResultOptions,
    WorkflowIdConflictPolicy, WorkflowIdReusePolicy, WorkflowStartOptions,
};
use temporalio_common::data_converters::{PayloadConverter, RawValue};
use temporalio_common::protos::temporal::api::history::v1::{
    history_event::Attributes, HistoryEvent,
};
use tokio::time::timeout;
use url::Url;

const MAX_HISTORY_EVENTS: usize = 10_000;
const MAX_HISTORY_BYTES: usize = 16 * 1024 * 1024;
const MAX_PARENT_START_BYTES: usize = 1024 * 1024;
const MAX_NATIVE_RECEIPT_BYTES: usize = 192 * 1024;

/// The application receives a typed command with bounded, opaque owner DTO bytes.
/// The owner remains responsible for concrete Input/Output/Failure semantics.
pub(super) enum PureRequest {
    Single {
        operation: OperationRef,
        input: Vec<u8>,
    },
    Recipe(InlinePureRecipe),
}

/// Only successful checked compilation can construct an executable pure plan.
pub(super) struct PreparedPureRun(OperationDagRunV6);

impl PreparedPureRun {
    pub(super) fn workflow_id(&self) -> String {
        operation_dag_parent_workflow_id_v2(&self.0.plan.scope.run_id)
    }

    pub(super) fn step_count(&self) -> usize {
        self.0.plan.nodes.len()
    }
}

pub(super) fn prepare(
    catalog: &TrustedRouteCatalog,
    tenant: &str,
    request_id: &str,
    request: &PureRequest,
) -> Result<PreparedPureRun> {
    let (run, _) = match request {
        PureRequest::Single { operation, input } => {
            compile_inline_pure_step_v1(catalog, tenant, request_id, operation, input)
                .context("operation is not an installed zero-effect pure step")?
        }
        PureRequest::Recipe(recipe) => {
            compile_inline_pure_recipe(catalog, tenant, request_id, recipe)
                .context("recipe contains an invalid or uninstalled pure operation")?
        }
    };
    Ok(PreparedPureRun(run))
}

pub(super) struct TemporalConfig {
    url: Url,
    namespace: String,
}

impl TemporalConfig {
    pub(super) fn parse(temporal_url: &str, namespace: &str) -> Result<Self> {
        ensure!(
            !namespace.is_empty() && namespace.len() <= 128 && namespace.trim() == namespace,
            "invalid configured Temporal namespace"
        );
        let url = Url::parse(temporal_url).context("invalid configured Temporal URL")?;
        ensure!(
            url.scheme() == "http"
                && url.host_str().is_some()
                && url.port().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.path() == "/"
                && url.query().is_none()
                && url.fragment().is_none(),
            "pure operation requires an installed HTTP Temporal server endpoint"
        );
        Ok(Self {
            url,
            namespace: namespace.to_owned(),
        })
    }

    pub(super) async fn connect(&self) -> Result<Client> {
        let connection = timeout(
            Duration::from_secs(15),
            Connection::connect(
                ConnectionOptions::new(self.url.clone())
                    .identity(format!("alegria-direct-pure-{}", std::process::id()))
                    .build(),
            ),
        )
        .await
        .context("Temporal connection timed out")??;
        Ok(Client::new(
            connection,
            ClientOptions::new(&self.namespace).build(),
        )?)
    }
}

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
pub(super) struct PureRunObservation {
    status: PureRunStatus,
    request_id: String,
    parent_workflow_id: String,
    parent_workflow_run_id: String,
    history_event_count: usize,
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

fn check_receipt_plan_identity(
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

/// Verify only facts that are present in independently fetched server Start
/// History and the completed parent result. This never grants owner/effect
/// attestation, even when every hash and step identity agrees.
fn check_parent_start_receipt(
    started: &HistoryEvent,
    receipt: &OperationDagReceiptV1,
    request_id: &str,
) -> Result<()> {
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

/// Observe the exact server run only; never retry or promote owner evidence.
pub(super) async fn observe(
    client: Client,
    config: &TemporalConfig,
    request_id: &str,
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
    ensure!(
        events.first().is_some_and(|event| matches!(
            event.attributes.as_ref(),
            Some(Attributes::WorkflowExecutionStartedEventAttributes(_))
        )),
        "native parent Start History not observed"
    );
    let mut validations = 0;
    let mut executions = 0;
    let mut state = PureRunStatus::TemporalRunning;
    for event in &events {
        match event.attributes.as_ref() {
            Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(child)) => {
                if child.workflow_id.starts_with("alegria-owner-validate-v1-") {
                    validations += 1;
                } else if child.workflow_id.starts_with("alegria-owner-operation-v2-") {
                    executions += 1;
                }
            }
            Some(Attributes::WorkflowExecutionCompletedEventAttributes(_)) => {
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
            _ => {}
        }
    }
    let receipt: Option<OperationDagReceiptV1> =
        if state == PureRunStatus::CompletedHistoryObservedOwnerUnverified {
            let completed = timeout(
                Duration::from_secs(10),
                exact_handle.get_result(WorkflowGetResultOptions::default()),
            )
            .await
            .context("History completed but result read is unavailable")??;
            let result: OperationDagReceiptV1 = completed.to_value(&PayloadConverter::serde_json());
            ensure!(
                !result.order.is_empty() && result.order.len() == result.owner_results.len(),
                "completed History has an invalid native owner result count"
            );
            ensure!(
                serde_json::to_vec(&result)?.len() <= MAX_NATIVE_RECEIPT_BYTES,
                "native receipt exceeds bounded readback reply budget"
            );
            check_parent_start_receipt(&events[0], &result, request_id)?;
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
        validation_children_started: validations,
        execution_children_started: executions,
        history_receipt_plan_consistency_verified: receipt.is_some(),
        owner_receipt_independently_verified: false,
        receipt,
    })
}

#[derive(Debug, thiserror::Error)]
pub(super) enum PureExecutionError {
    #[error("Temporal Start outcome unknown; inspect the original History before retrying")]
    StartOutcomeUnknown(#[source] anyhow::Error),
    #[error("missing server-issued Run ID after Start; inspect the original History")]
    MissingServerRunId,
    #[error("pure operation result not yet observed; inspect Temporal History")]
    ResultNotObserved(#[source] anyhow::Error),
    #[error("Temporal result does not match the pure execution plan")]
    ReceiptMismatch(#[source] anyhow::Error),
}

pub(super) enum PureExecution {
    Accepted {
        server_run_id: String,
    },
    Completed {
        server_run_id: String,
        receipt: OperationDagReceiptV1,
    },
}

/// Execute an already prepared plan on the same native Temporal DAG.
/// The transport emits the correlation ID before calling this function;
/// the actual Workflow ID is derived only from the prepared plan scope.
/// Both asynchronous Start and the blocking CLI use the same SDK call.
pub(super) async fn execute(
    client: &Client,
    prepared: &PreparedPureRun,
    await_result: bool,
) -> std::result::Result<PureExecution, PureExecutionError> {
    let workflow_id = prepared.workflow_id();
    let run = &prepared.0;
    let handle = timeout(
        Duration::from_secs(20),
        client.start_workflow(
            UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
            RawValue::from_value(run, &PayloadConverter::serde_json()),
            WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2, workflow_id)
                .id_reuse_policy(WorkflowIdReusePolicy::RejectDuplicate)
                .id_conflict_policy(WorkflowIdConflictPolicy::Fail)
                .build(),
        ),
    )
    .await
    .map_err(|error| PureExecutionError::StartOutcomeUnknown(error.into()))?
    .map_err(|error| PureExecutionError::StartOutcomeUnknown(error.into()))?;
    let server_run_id = handle
        .info()
        .run_id
        .clone()
        .filter(|id| !id.is_empty())
        .ok_or(PureExecutionError::MissingServerRunId)?;
    if !await_result {
        return Ok(PureExecution::Accepted { server_run_id });
    }
    let completed = timeout(
        Duration::from_secs(90),
        handle.get_result(WorkflowGetResultOptions::default()),
    )
    .await
    .map_err(|error| PureExecutionError::ResultNotObserved(error.into()))?
    .map_err(|error| PureExecutionError::ResultNotObserved(error.into()))?;
    let receipt: OperationDagReceiptV1 = completed.to_value(&PayloadConverter::serde_json());
    let step_ids = run
        .plan
        .nodes
        .iter()
        .map(|step| step.instance.clone())
        .collect::<Vec<_>>();
    check_receipt_plan_identity(
        &run.plan.scope.run_id,
        &run.plan.scope.run_id,
        &run.plan.hash,
        &step_ids,
        &receipt,
    )
    .map_err(PureExecutionError::ReceiptMismatch)?;
    Ok(PureExecution::Completed {
        server_run_id,
        receipt,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn temporal_config_rejects_non_native_endpoint_and_bad_namespace() {
        assert!(TemporalConfig::parse("http://temporal:7233", "pilot").is_ok());
        for url in [
            "https://temporal:7233",
            "http://temporal",
            "http://user:password@temporal:7233",
            "http://temporal:7233/other",
            "http://temporal:7233/?query=1",
            "http://temporal:7233/#fragment",
        ] {
            assert!(TemporalConfig::parse(url, "pilot").is_err());
        }
        for namespace in ["", " pilot", "pilot "] {
            assert!(TemporalConfig::parse("http://temporal:7233", namespace).is_err());
        }
    }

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
        assert!(check_parent_start_receipt(&HistoryEvent::default(), &receipt, run_id).is_err());
        let incomplete_start = HistoryEvent {
            event_id: 1,
            attributes: Some(Attributes::WorkflowExecutionStartedEventAttributes(
                Default::default(),
            )),
            ..Default::default()
        };
        assert!(check_parent_start_receipt(&incomplete_start, &receipt, run_id).is_err());
    }
}
