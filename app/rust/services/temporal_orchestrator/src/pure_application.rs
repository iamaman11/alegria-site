//! Provider-free application operations shared by native transport adapters.
//! No stdin/stdout, environment reads, HTTP, or provider selection belongs here.

use std::time::Duration;

use anyhow::{ensure, Context, Result};
use operation_protocol::{
    compile_inline_pure_recipe, compile_inline_pure_step_v1, operation_dag_parent_workflow_id_v2,
    InlinePureRecipe, OperationDagReceiptV1, OperationDagRunV6, OperationRef, TrustedRouteCatalog,
    OPERATION_DAG_PARENT_QUEUE_V2, OPERATION_DAG_PARENT_TYPE_V2,
};
use serde::Serialize;
use temporalio_client::{
    Client, ClientOptions, Connection, ConnectionOptions, UntypedWorkflow,
    WorkflowFetchHistoryOptions, WorkflowGetResultOptions, WorkflowIdConflictPolicy,
    WorkflowIdReusePolicy, WorkflowStartOptions,
};
use temporalio_common::data_converters::{PayloadConverter, RawValue};
use temporalio_common::protos::temporal::api::history::v1::history_event::Attributes;
use tokio::time::timeout;
use url::Url;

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
    history_event_count: usize,
    validation_children_started: usize,
    execution_children_started: usize,
    receipt: Option<OperationDagReceiptV1>,
}

/// Observe the server only; never retry or promote owner evidence.
pub(super) async fn observe(client: &Client, request_id: &str) -> Result<PureRunObservation> {
    let workflow_id = operation_dag_parent_workflow_id_v2(request_id);
    let handle = client.get_workflow_handle::<UntypedWorkflow>(workflow_id.clone());
    let events = timeout(
        Duration::from_secs(15),
        handle
            .fetch_history(WorkflowFetchHistoryOptions::builder().build())
            .into_events(),
    )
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
                handle.get_result(WorkflowGetResultOptions::default()),
            )
            .await
            .context("History completed but result read is unavailable")??;
            let result: OperationDagReceiptV1 = completed.to_value(&PayloadConverter::serde_json());
            ensure!(
                !result.order.is_empty() && result.order.len() == result.owner_results.len(),
                "completed History has an invalid native owner result count"
            );
            Some(result)
        } else {
            None
        };
    Ok(PureRunObservation {
        status: state,
        request_id: request_id.to_owned(),
        parent_workflow_id: workflow_id,
        history_event_count: events.len(),
        validation_children_started: validations,
        execution_children_started: executions,
        receipt,
    })
}

pub(super) struct PureExecution {
    pub(super) server_run_id: String,
    pub(super) receipt: OperationDagReceiptV1,
}

/// Execute an already prepared plan on the same native Temporal DAG.
/// The transport emits the correlation ID before calling this function;
/// the actual Workflow ID is derived only from the prepared plan scope.
pub(super) async fn execute(client: &Client, prepared: &PreparedPureRun) -> Result<PureExecution> {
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
    .context("Temporal Start outcome unknown; inspect the server before retrying")??;
    let server_run_id = handle
        .info()
        .run_id
        .clone()
        .context("missing server-issued Run ID")?;
    let completed = timeout(
        Duration::from_secs(90),
        handle.get_result(WorkflowGetResultOptions::default()),
    )
    .await
    .context("pure operation result not yet observed; inspect Temporal History")??;
    let receipt: OperationDagReceiptV1 = completed.to_value(&PayloadConverter::serde_json());
    let expected_nodes = run.plan.nodes.len();
    ensure!(
        receipt.plan_hash == run.plan.hash
            && receipt.order.len() == expected_nodes
            && receipt.owner_results.len() == expected_nodes,
        "Temporal result does not match the pure execution plan"
    );
    Ok(PureExecution {
        server_run_id,
        receipt,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
            serde_json::to_string(&PureRunStatus::CompletedHistoryObservedOwnerUnverified)
                .unwrap(),
            "\"completed_history_observed_owner_unverified\""
        );
        assert_eq!(
            serde_json::to_string(&PureRunStatus::TemporalFailed).unwrap(),
            "\"temporal_failed\""
        );
    }
}
