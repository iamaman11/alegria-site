//! Local single-step and multi-step execution in the provider-free orchestrator.
//!
//! This boundary accepts only an installed pure operation and JSON input.
//! No Cloudflare Access identity, SQL approval, one-use grant, business root,
//! provider secret or caller-supplied route/policy enters this process.
//! The caller already has local process execution rights; this is deliberately
//! not a public HTTP endpoint or a replacement for remote MCP authentication.

use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    io::Read,
    path::Path,
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use operation_protocol::{
    compile_inline_pure_recipe, compile_inline_pure_step_v1, operation_dag_parent_workflow_id_v2,
    InlinePureRecipe, InlinePureRecipeStep, InlinePureSource, OperationDagReceiptV1,
    OperationInstanceId, OperationRef, PortId, OPERATION_DAG_PARENT_QUEUE_V2,
    OPERATION_DAG_PARENT_TYPE_V2,
};
use serde::{Deserialize, Serialize};
use temporalio_client::{
    Client, ClientOptions, Connection, ConnectionOptions, UntypedWorkflow,
    WorkflowFetchHistoryOptions, WorkflowGetResultOptions, WorkflowIdConflictPolicy,
    WorkflowIdReusePolicy, WorkflowStartOptions,
};
use temporalio_common::data_converters::{PayloadConverter, RawValue};
use temporalio_common::protos::temporal::api::history::v1::history_event::Attributes;
use tokio::time::timeout;
use url::Url;
use uuid::Uuid;

use trusted_owner_catalog::load_trusted_owner_catalog;

const MAX_COMMAND_BYTES: usize = 16_384;
const MAX_RECIPE_COMMAND_BYTES: usize = 65_536;
const MAX_INPUT_BYTES: usize = 8_192;
const ENABLE_ENV: &str = "ALEGRIA_ENABLE_SITE_ARCHITECT_DIRECT_PURE";
const TENANT_ENV: &str = "SITE_ARCHITECT_DIRECT_PURE_TENANT_ID";
const CATALOG_ENV: &str = "TEMPORAL_OPERATION_DAG_CATALOG_PATH";
// Optional correlation chosen by the local, already-authorized process owner.
// It is only an immutable Temporal lookup key, never a grant or admission proof.
const REQUEST_ID_ENV: &str = "SITE_ARCHITECT_DIRECT_PURE_REQUEST_ID";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PureOperationCommand {
    operation: OperationRef,
    // Generic protocol can only check the bounded JSON envelope. The installed
    // owner validates the concrete input/output DTOs at ValidateOnly.
    input: BTreeMap<String, serde_json::Value>,
}

/// This reviewed CLI adapter is the *only* point that decodes an arbitrary
/// inline JSON-object DTO. The provider-neutral operation_protocol compiler
/// sees only opaque canonical bytes and typed owner-declared port identities.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PureRecipeCommand {
    steps: Vec<PureRecipeCommandStep>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PureRecipeCommandStep {
    id: OperationInstanceId,
    operation: OperationRef,
    inputs: BTreeMap<PortId, PureRecipeCommandSource>,
    #[serde(default)]
    after: BTreeSet<OperationInstanceId>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum PureRecipeCommandSource {
    Literal {
        value: BTreeMap<String, serde_json::Value>,
    },
    Produced {
        step: OperationInstanceId,
        port: PortId,
    },
}

#[derive(Serialize)]
struct PureOperationResult<'a> {
    status: &'static str,
    request_id: &'a str,
    operation: &'a OperationRef,
    parent_workflow_id: &'a str,
    parent_workflow_run_id: &'a str,
    receipt: &'a OperationDagReceiptV1,
}

#[derive(Serialize)]
struct PureRecipeResult<'a> {
    status: &'static str,
    request_id: &'a str,
    step_count: usize,
    parent_workflow_id: &'a str,
    parent_workflow_run_id: &'a str,
    receipt: &'a OperationDagReceiptV1,
}

#[derive(Serialize)]
struct PureRecipeAccepted<'a> {
    status: &'static str,
    request_id: &'a str,
    step_count: usize,
    parent_workflow_id: &'a str,
    parent_workflow_run_id: &'a str,
}

#[derive(Serialize)]
struct PureOperationStartAttempt<'a> {
    status: &'static str,
    request_id: &'a str,
    parent_workflow_id: &'a str,
}

#[derive(Serialize)]
struct PureRunObservation<'a> {
    status: &'static str,
    request_id: &'a str,
    parent_workflow_id: &'a str,
    history_event_count: usize,
    validation_children_started: usize,
    execution_children_started: usize,
    receipt: Option<&'a OperationDagReceiptV1>,
}

fn decode_command(bytes: &[u8]) -> Result<PureOperationCommand> {
    ensure!(
        !bytes.is_empty() && bytes.len() <= MAX_COMMAND_BYTES,
        "pure operation command exceeds input limit"
    );
    let command: PureOperationCommand =
        serde_json::from_slice(bytes).context("decode strict pure operation command")?;
    let canonical_input = serde_json::to_vec(&command.input)?;
    ensure!(
        canonical_input.len() <= MAX_INPUT_BYTES,
        "pure operation input exceeds fixed budget"
    );
    Ok(command)
}

fn decode_recipe(bytes: &[u8]) -> Result<InlinePureRecipe> {
    ensure!(
        !bytes.is_empty() && bytes.len() <= MAX_RECIPE_COMMAND_BYTES,
        "pure recipe command exceeds input limit"
    );
    let command: PureRecipeCommand =
        serde_json::from_slice(bytes).context("decode strict pure recipe command")?;
    let steps = command
        .steps
        .into_iter()
        .map(|step| -> Result<InlinePureRecipeStep> {
            let inputs = step
                .inputs
                .into_iter()
                .map(|(port, source)| -> Result<(PortId, InlinePureSource)> {
                    let input = match source {
                        PureRecipeCommandSource::Literal { value } => {
                            let payload = serde_json::to_vec(&value)?;
                            ensure!(
                                payload.len() <= MAX_INPUT_BYTES,
                                "pure recipe inline DTO exceeds fixed budget"
                            );
                            InlinePureSource::Literal { payload }
                        }
                        PureRecipeCommandSource::Produced { step, port } => {
                            InlinePureSource::Produced { step, port }
                        }
                    };
                    Ok((port, input))
                })
                .collect::<Result<BTreeMap<_, _>>>()?;
            Ok(InlinePureRecipeStep {
                id: step.id,
                operation: step.operation,
                inputs,
                after: step.after,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(InlinePureRecipe { steps })
}

fn installed_tenant(value: &str) -> Result<()> {
    ensure!(
        !value.is_empty()
            && value.len() <= 128
            && value.trim() == value
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte)),
        "invalid independently installed tenant"
    );
    Ok(())
}

fn parse_local_request_id(value: &str) -> Result<String> {
    let id = Uuid::parse_str(value).context("invalid local Temporal correlation id")?;
    ensure!(
        id.get_version() == Some(uuid::Version::Random) && id.to_string() == value,
        "local Temporal correlation id must be canonical UUIDv4"
    );
    Ok(id.to_string())
}

async fn installed_temporal_client() -> Result<Client> {
    let temporal_url = env::var("TEMPORAL_URL").context("missing configured Temporal URL")?;
    let namespace =
        env::var("TEMPORAL_NAMESPACE").context("missing configured Temporal namespace")?;
    ensure!(
        !namespace.is_empty() && namespace.len() <= 128 && namespace.trim() == namespace,
        "invalid configured Temporal namespace"
    );
    let url = Url::parse(&temporal_url).context("invalid configured Temporal URL")?;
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
    let connection = timeout(
        Duration::from_secs(15),
        Connection::connect(
            ConnectionOptions::new(url)
                .identity(format!("alegria-direct-pure-{}", std::process::id()))
                .build(),
        ),
    )
    .await
    .context("Temporal connection timed out")??;
    Ok(Client::new(
        connection,
        ClientOptions::new(&namespace).build(),
    )?)
}

/// Closed native readback after an unknown Start. It never schedules a second
/// Workflow, requests a grant, or classifies the owner receipt as verified.
pub(super) async fn read_run_from_env() -> Result<()> {
    ensure!(
        env::var(ENABLE_ENV).ok().as_deref() == Some("true"),
        "local pure operations are not enabled"
    );
    let request_id = parse_local_request_id(
        &env::var(REQUEST_ID_ENV).context("missing pure run correlation identifier")?,
    )?;
    let observation = observe_native_run(&request_id).await?;
    println!("{}", serde_json::to_string(&observation)?);
    Ok(())
}

pub(super) async fn observe_native_run(request_id: &str) -> Result<serde_json::Value> {
    let request_id = parse_local_request_id(request_id)?;
    let workflow_id = operation_dag_parent_workflow_id_v2(&request_id);
    let client = installed_temporal_client().await?;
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
    let mut state = "temporal_running";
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
                state = "completed_history_observed_owner_unverified";
            }
            Some(Attributes::WorkflowExecutionFailedEventAttributes(_)) => {
                state = "temporal_failed";
            }
            Some(Attributes::WorkflowExecutionCanceledEventAttributes(_)) => {
                state = "temporal_canceled";
            }
            Some(Attributes::WorkflowExecutionTerminatedEventAttributes(_)) => {
                state = "temporal_terminated";
            }
            Some(Attributes::WorkflowExecutionTimedOutEventAttributes(_)) => {
                state = "temporal_timed_out";
            }
            _ => {}
        }
    }
    let receipt: Option<OperationDagReceiptV1> =
        if state == "completed_history_observed_owner_unverified" {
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
    Ok(serde_json::to_value(&PureRunObservation {
        status: state,
        request_id: &request_id,
        parent_workflow_id: &workflow_id,
        history_event_count: events.len(),
        validation_children_started: validations,
        execution_children_started: executions,
        receipt: receipt.as_ref(),
    })?)
}

pub(super) async fn run_from_stdin(recipe_mode: bool, await_result: bool) -> Result<()> {
    ensure!(
        env::var(ENABLE_ENV).ok().as_deref() == Some("true"),
        "local pure operations are not enabled"
    );
    // Bounded stdin supplies an operation or recipe, never caller-controlled
    // routing, tenant, policy, budget or executable command.
    let max_command = if recipe_mode {
        MAX_RECIPE_COMMAND_BYTES
    } else {
        MAX_COMMAND_BYTES
    };
    let mut bytes = Vec::new();
    std::io::stdin()
        .lock()
        .take((max_command + 1) as u64)
        .read_to_end(&mut bytes)?;
    let request_id = match env::var(REQUEST_ID_ENV) {
        Ok(value) => parse_local_request_id(&value)?,
        Err(env::VarError::NotPresent) => Uuid::new_v4().to_string(),
        Err(error) => return Err(error.into()),
    };
    let result = execute_native_start(&bytes, recipe_mode, await_result, &request_id).await?;
    println!("{}", serde_json::to_string(&result)?);
    Ok(())
}

pub(super) fn validate_native_input(
    bytes: &[u8],
    recipe_mode: bool,
    request_id: &str,
) -> Result<serde_json::Value> {
    let (run, _) = compile_native_input(bytes, recipe_mode, request_id)?;
    Ok(serde_json::json!({
        "validation_level": "installed_pure_contract_and_dag_structure_only",
        "step_count": run.plan.nodes.len(),
        "plan_hash": run.plan.hash,
        "owner_dto_validated": false,
        "execution_started": false,
    }))
}

fn compile_native_input(
    bytes: &[u8],
    recipe_mode: bool,
    request_id: &str,
) -> Result<(operation_protocol::OperationDagRunV6, Option<OperationRef>)> {
    let tenant = env::var(TENANT_ENV).context("missing installed pure operation tenant")?;
    installed_tenant(&tenant)?;
    let catalog_path = env::var(CATALOG_ENV).context("missing installed trusted owner catalog")?;
    let catalog = load_trusted_owner_catalog(Path::new(&catalog_path))?;
    parse_local_request_id(request_id)?;
    let (run, selected_operation) = if recipe_mode {
        let recipe = decode_recipe(&bytes)?;
        let (run, _expected) =
            compile_inline_pure_recipe(&catalog, &tenant, request_id, &recipe)
                .context("recipe contains an invalid or uninstalled pure operation")?;
        (run, None)
    } else {
        let command = decode_command(&bytes)?;
        let input = serde_json::to_vec(&command.input)?;
        let (run, _expected) =
            compile_inline_pure_step_v1(&catalog, &tenant, request_id, &command.operation, &input)
                .context("operation is not an installed zero-effect pure step")?;
        (run, Some(command.operation))
    };
    Ok((run, selected_operation))
}

pub(super) async fn execute_native_start(
    bytes: &[u8],
    recipe_mode: bool,
    await_result: bool,
    request_id: &str,
) -> Result<serde_json::Value> {
    let (run, selected_operation) = compile_native_input(bytes, recipe_mode, request_id)?;
    let client = installed_temporal_client().await?;
    let workflow_id = operation_dag_parent_workflow_id_v2(request_id);
    // Print the exact immutable lookup ID before any uncertain network Start.
    // This is stderr diagnostics, not a second result or an authorization.
    eprintln!(
        "{}",
        serde_json::to_string(&PureOperationStartAttempt {
            status: "start_outcome_not_yet_verified",
            request_id: &request_id,
            parent_workflow_id: &workflow_id,
        })?
    );
    // The operator does not retry an uncertain Start. An exact parent
    // Workflow ID identifies the attempt for independent History lookup.
    let handle = timeout(
        Duration::from_secs(20),
        client.start_workflow(
            UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
            RawValue::from_value(&run, &PayloadConverter::serde_json()),
            WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2, workflow_id.clone())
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
    if !await_result {
        // A remote MCP transport must return a stable handle promptly; all
        // later observations come from Temporal server History, not a local
        // process or a retry of an uncertain Start.
        return Ok(serde_json::to_value(&PureRecipeAccepted {
            status: "accepted",
            request_id,
            step_count: run.plan.nodes.len(),
            parent_workflow_id: &workflow_id,
            parent_workflow_run_id: &server_run_id,
        })?);
    }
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
    let result = if let Some(operation) = &selected_operation {
        serde_json::to_value(&PureOperationResult {
            status: "completed_temporal_result_owner_receipt_unverified",
            request_id: &request_id,
            operation,
            parent_workflow_id: &workflow_id,
            parent_workflow_run_id: &server_run_id,
            receipt: &receipt,
        })?
    } else {
        serde_json::to_value(&PureRecipeResult {
            status: "completed_temporal_result_owner_receipt_unverified",
            request_id: &request_id,
            step_count: expected_nodes,
            parent_workflow_id: &workflow_id,
            parent_workflow_run_id: &server_run_id,
            receipt: &receipt,
        })?
    };
    Ok(result)
}

pub(super) async fn cancel_native_run(request_id: &str) -> Result<serde_json::Value> {
    let request_id = parse_local_request_id(request_id)?;
    // Prove the exact parent exists before issuing a cancellation request.
    let observation = observe_native_run(&request_id).await?;
    let status = observation["status"].as_str().unwrap_or("unavailable");
    ensure!(
        status == "temporal_running",
        "run is not cancellable in its observed state"
    );
    let workflow_id = operation_dag_parent_workflow_id_v2(&request_id);
    let client = installed_temporal_client().await?;
    let handle = client.get_workflow_handle::<UntypedWorkflow>(workflow_id.clone());
    timeout(
        Duration::from_secs(15),
        handle.cancel(
            temporalio_client::WorkflowCancelOptions::builder()
                .reason("site architect requested cancellation")
                .build(),
        ),
    )
    .await
    .context("Temporal cancellation outcome unknown")??;
    Ok(
        serde_json::json!({"request_id": request_id, "parent_workflow_id": workflow_id,
        "status": "cancel_requested", "cancellation_observed": false}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_pure_rejects_non_operation_envelopes_and_oversized_input() {
        let valid = r#"{"operation":{"id":"semantic.entity_spans","revision":1},"input":{"section_id":"s1","raw_text":"без поставщика"}}"#.as_bytes();
        let parsed = decode_command(valid).unwrap();
        assert_eq!(parsed.operation.id.as_str(), "semantic.entity_spans");
        assert_eq!(parsed.operation.revision, 1);
        let reordered = r#"{"input":{"raw_text":"без поставщика","section_id":"s1"},"operation":{"revision":1,"id":"semantic.entity_spans"}}"#.as_bytes();
        assert_eq!(
            serde_json::to_vec(&parsed.input).unwrap(),
            serde_json::to_vec(&decode_command(reordered).unwrap().input).unwrap(),
        );
        for invalid in [
            br#"{}"#.as_slice(),
            br#"{"input":{}}"#.as_slice(),
            br#"{"operation":{"id":"semantic.entity_spans","revision":1},"input":[],"tenant":"attacker"}"#.as_slice(),
            br#"{"operation":{"id":"semantic.entity_spans","revision":1},"input":[]}"#.as_slice(),
            br#"{"operation":{"id":"semantic.entity_spans","revision":1},"input":{}} trailing"#.as_slice(),
        ] {
            assert!(decode_command(invalid).is_err());
        }
        assert!(decode_command(&vec![b'x'; MAX_COMMAND_BYTES + 1]).is_err());
        assert!(installed_tenant("tenant-a").is_ok());
        for bad in ["", " tenant", "tenant/a", "a\nother"] {
            assert!(installed_tenant(bad).is_err());
        }
        let id = Uuid::new_v4().to_string();
        assert_eq!(parse_local_request_id(&id).unwrap(), id);
        for invalid in [
            "",
            "00000000-0000-0000-0000-000000000000",
            "550e8400-e29b-41d4-a716-446655440000X",
            "550E8400-E29B-41D4-A716-446655440000",
            "550e8400-e29b-11d4-a716-446655440000",
        ] {
            assert!(parse_local_request_id(invalid).is_err());
        }
    }

    #[test]
    fn direct_pure_recipe_has_only_installed_operation_inputs_and_typed_links() {
        let valid = br#"{"steps":[
            {"id":"extract","operation":{"id":"semantic.entity_spans","revision":1},
             "inputs":{"input":{"kind":"literal","value":{"raw_text":"one EUR"}}}},
            {"id":"canonical","operation":{"id":"semantic.canonicalize_mentions","revision":1},
             "inputs":{"input":{"kind":"produced","step":"extract","port":"output"}}}
        ]}"#;
        assert_eq!(decode_recipe(valid).unwrap().steps.len(), 2);
        for invalid in [
            br#"{}"#.as_slice(),
            br#"{"steps":[],"tenant":"attacker"}"#.as_slice(),
            br#"{"steps":[{"id":"extract","operation":{"id":"semantic.entity_spans","revision":1},"inputs":{},"route":"attacker"}]}"#.as_slice(),
            br#"{"steps":[{"id":"extract","operation":{"id":"semantic.entity_spans","revision":1},"inputs":{"input":{"kind":"literal","value":[]}}}]}"#.as_slice(),
        ] {
            assert!(decode_recipe(invalid).is_err());
        }
        assert!(decode_recipe(&vec![b'x'; MAX_RECIPE_COMMAND_BYTES + 1]).is_err());
    }
}
