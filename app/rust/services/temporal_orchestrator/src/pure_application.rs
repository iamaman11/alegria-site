//! Provider-free application operations shared by native transport adapters.
//! No stdin/stdout, environment reads, HTTP, or provider selection belongs here.

use std::time::Duration;

use anyhow::{ensure, Context, Result};
use operation_protocol::{
    compile_inline_pure_recipe, compile_inline_pure_step_v1, operation_dag_parent_workflow_id_v2,
    InlinePureRecipe, OperationDagReceiptV1, OperationDagRunV6, OperationRef, TrustedRouteCatalog,
    OPERATION_DAG_PARENT_QUEUE_V2, OPERATION_DAG_PARENT_TYPE_V2,
};
use temporalio_client::{
    Client, ClientOptions, Connection, ConnectionOptions, UntypedWorkflow,
    WorkflowGetResultOptions, WorkflowIdConflictPolicy, WorkflowIdReusePolicy,
    WorkflowStartOptions,
};
use temporalio_common::data_converters::{PayloadConverter, RawValue};
use tokio::time::timeout;
use url::Url;

mod history;

pub(super) use history::observe;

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
    history::check_receipt_plan_identity(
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
}
