//! Local single-step execution in the generic, provider-free orchestrator.
//!
//! This boundary accepts only an installed pure operation and JSON input.
//! No Cloudflare Access identity, SQL approval, one-use grant, business root,
//! provider secret or caller-supplied route/policy enters this process.
//! The caller already has local process execution rights; this is deliberately
//! not a public HTTP endpoint or a replacement for remote MCP authentication.

use std::{collections::BTreeMap, env, io::Read, path::Path, time::Duration};

use anyhow::{ensure, Context, Result};
use operation_protocol::{
    compile_inline_pure_step_v1, operation_dag_parent_workflow_id_v2, OperationDagReceiptV1,
    OperationRef, OPERATION_DAG_PARENT_QUEUE_V2, OPERATION_DAG_PARENT_TYPE_V2,
};
use serde::{Deserialize, Serialize};
use temporalio_client::{
    Client, ClientOptions, Connection, ConnectionOptions, UntypedWorkflow,
    WorkflowGetResultOptions, WorkflowIdConflictPolicy, WorkflowIdReusePolicy,
    WorkflowStartOptions,
};
use temporalio_common::data_converters::{PayloadConverter, RawValue};
use tokio::time::timeout;
use url::Url;
use uuid::Uuid;

use trusted_owner_catalog::load_trusted_owner_catalog;

const MAX_COMMAND_BYTES: usize = 16_384;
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
struct PureOperationStartAttempt<'a> {
    status: &'static str,
    request_id: &'a str,
    parent_workflow_id: &'a str,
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

pub(super) async fn run_from_stdin() -> Result<()> {
    ensure!(
        env::var(ENABLE_ENV).ok().as_deref() == Some("true"),
        "local pure operations are not enabled"
    );
    // Bounded stdin: a shell caller supplies only the selected pure operation
    // and its input. Tenant, routes and Temporal endpoint are all installed.
    let mut bytes = Vec::new();
    std::io::stdin()
        .lock()
        .take((MAX_COMMAND_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    let command = decode_command(&bytes)?;
    let tenant = env::var(TENANT_ENV).context("missing installed pure operation tenant")?;
    installed_tenant(&tenant)?;
    let catalog_path = env::var(CATALOG_ENV).context("missing installed trusted owner catalog")?;
    let catalog = load_trusted_owner_catalog(Path::new(&catalog_path))?;
    // A native transport can print this identifier BEFORE an uncertain Docker
    // exec/Temporal Start. A missing env retains the interactive CLI default.
    let request_id = match env::var(REQUEST_ID_ENV) {
        Ok(value) => parse_local_request_id(&value)?,
        Err(env::VarError::NotPresent) => Uuid::new_v4().to_string(),
        Err(error) => return Err(error.into()),
    };
    let input = serde_json::to_vec(&command.input)?;
    let (run, _expected) =
        compile_inline_pure_step_v1(&catalog, &tenant, &request_id, &command.operation, &input)
            .context("operation is not an installed zero-effect pure step")?;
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
    let client = Client::new(connection, ClientOptions::new(&namespace).build())?;
    let workflow_id = operation_dag_parent_workflow_id_v2(&request_id);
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
    let completed = timeout(
        Duration::from_secs(90),
        handle.get_result(WorkflowGetResultOptions::default()),
    )
    .await
    .context("pure operation result not yet observed; inspect Temporal History")??;
    let receipt: OperationDagReceiptV1 = completed.to_value(&PayloadConverter::serde_json());
    ensure!(
        receipt.plan_hash == run.plan.hash
            && receipt.order.len() == 1
            && receipt.owner_results.len() == 1,
        "Temporal result does not match the pure one-step plan"
    );
    println!(
        "{}",
        serde_json::to_string(&PureOperationResult {
            status: "completed_temporal_result_owner_receipt_unverified",
            request_id: &request_id,
            operation: &command.operation,
            parent_workflow_id: &workflow_id,
            parent_workflow_run_id: &server_run_id,
            receipt: &receipt,
        })?
    );
    Ok(())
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
}
