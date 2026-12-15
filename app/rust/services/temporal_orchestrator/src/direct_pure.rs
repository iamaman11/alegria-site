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
};

use crate::native_policy::NativePolicy;
use crate::pure_application::{
    self, PureApplication, PureApplicationError, PureExecution, PureRequest, RequestId,
    TemporalConfig, TenantId,
};

use anyhow::{ensure, Context, Result};
use operation_protocol::{
    decode_unique_schema_json, InlinePureRecipe, InlinePureRecipeStep, InlinePureSource,
    OperationDagReceiptV1, OperationInstanceId, OperationRef, PortId,
    INLINE_RECIPE_MAX_LITERAL_BYTES,
};
use serde::{Deserialize, Serialize};

// CLI and authenticated native HTTP use the same command envelope budget.
const MAX_COMMAND_BYTES: usize =
    operation_protocol::signed_native_mcp_v1::NATIVE_MCP_MAX_PAYLOAD_BYTES;
const MAX_RECIPE_COMMAND_BYTES: usize = MAX_COMMAND_BYTES;
const MAX_INPUT_BYTES: usize = INLINE_RECIPE_MAX_LITERAL_BYTES;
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
/// sees only opaque validated bytes and typed owner-declared port identities.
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
    Saved {
        request_id: String,
        step: OperationInstanceId,
        port: PortId,
    },
    #[serde(skip)]
    Resolved(Vec<u8>),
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
struct PureRunAccepted<'a> {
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

fn decode_command(bytes: &[u8]) -> Result<PureOperationCommand> {
    ensure!(
        !bytes.is_empty() && bytes.len() <= MAX_COMMAND_BYTES,
        "pure operation command exceeds input limit"
    );
    let command: PureOperationCommand = serde_json::from_value(
        decode_unique_schema_json(bytes).context("decode unambiguous pure operation JSON")?,
    )
    .context("decode strict pure operation command")?;
    let canonical_input = serde_json::to_vec(&command.input)?;
    ensure!(
        canonical_input.len() <= MAX_INPUT_BYTES,
        "pure operation input exceeds fixed budget"
    );
    Ok(command)
}

fn parse_recipe(bytes: &[u8]) -> Result<PureRecipeCommand> {
    ensure!(
        !bytes.is_empty() && bytes.len() <= MAX_RECIPE_COMMAND_BYTES,
        "pure recipe command exceeds input limit"
    );
    let command: PureRecipeCommand = serde_json::from_value(
        decode_unique_schema_json(bytes).context("decode unambiguous pure recipe JSON")?,
    )
    .context("decode strict pure recipe command")?;
    ensure!(
        command.steps.len() <= operation_protocol::DAG_MAX_NODES,
        "recipe too large"
    );
    Ok(command)
}

fn decode_recipe(bytes: &[u8]) -> Result<InlinePureRecipe> {
    bind_recipe(parse_recipe(bytes)?)
}

// Resolve each previous run once, through the same tenant and policy checks as
// GetRun. A previous result becomes a new external input, never a produced edge.
pub(super) async fn native_recipe(
    bytes: &[u8],
    application: &PureApplication,
    request_id: &RequestId,
    policy: Option<&NativePolicy>,
) -> Result<PureRequest, PureApplicationError> {
    let invalid = || PureApplicationError::InvalidSavedInput;
    let mut command = parse_recipe(bytes).map_err(|_| {
        PureApplicationError::RecipeCompile(
            operation_protocol::InlinePureRecipeError::InvalidBinding,
        )
    })?;
    let mut reads = BTreeMap::new();
    for step in &mut command.steps {
        for (port, source) in &mut step.inputs {
            if let PureRecipeCommandSource::Saved {
                request_id: prior, ..
            } = source
            {
                if prior == request_id.as_str() {
                    return Err(invalid());
                }
                RequestId::parse(prior)?;
                let schema = application
                    .input_schema(&step.operation, port)
                    .ok_or_else(invalid)?;
                reads
                    .entry(prior.clone())
                    .or_insert_with(Vec::new)
                    .push((schema, source));
            }
        }
    }
    if !reads.is_empty() {
        let config = installed_temporal_config()
            .map_err(|_| PureApplicationError::InvalidTemporalConfig("missing configuration"))?;
        let client = config.connect().await?;
        let mut remaining = MAX_INPUT_BYTES;
        for (prior, bindings) in reads {
            let prior = RequestId::parse(&prior)?;
            let previous = pure_application::observe(
                client.clone(),
                &config,
                &prior,
                application.tenant(),
                policy,
            )
            .await?;
            for (schema, source) in bindings {
                let PureRecipeCommandSource::Saved { step, port, .. } = source else {
                    return Err(invalid());
                };
                let payload = previous
                    .saved_output(step, port, schema, application.tenant().as_str())
                    .ok_or_else(invalid)?;
                remaining = remaining.checked_sub(payload.len()).ok_or_else(invalid)?;
                *source = PureRecipeCommandSource::Resolved(payload.to_vec());
            }
        }
    }
    bind_recipe(command).map(PureRequest::Recipe).map_err(|_| {
        PureApplicationError::RecipeCompile(
            operation_protocol::InlinePureRecipeError::InvalidBinding,
        )
    })
}

fn bind_recipe(command: PureRecipeCommand) -> Result<InlinePureRecipe> {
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
                        PureRecipeCommandSource::Saved { .. } => {
                            anyhow::bail!("saved inputs require native History")
                        }
                        PureRecipeCommandSource::Resolved(payload) => {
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

fn report_application_error(error: PureApplicationError) -> anyhow::Error {
    // Diagnostic output contains only stable stage/code/action, not payloads.
    if let Ok(diagnostic) = serde_json::to_string(&error.diagnostic()) {
        eprintln!("{diagnostic}");
    }
    error.into()
}

pub(super) fn ensure_enabled() -> Result<()> {
    ensure!(
        env::var(ENABLE_ENV).ok().as_deref() == Some("true"),
        "local pure operations are not enabled"
    );
    Ok(())
}

pub(super) fn installed_tenant() -> Result<TenantId> {
    let value = env::var(TENANT_ENV).context("missing installed pure operation tenant")?;
    TenantId::parse(&value).map_err(report_application_error)
}

pub(super) fn installed_application() -> Result<PureApplication> {
    let tenant = installed_tenant()?;
    let path = env::var(CATALOG_ENV).context("missing installed trusted owner catalog")?;
    PureApplication::load(tenant, Path::new(&path)).map_err(report_application_error)
}

fn request_id_from_env() -> Result<RequestId> {
    match env::var(REQUEST_ID_ENV) {
        Ok(value) => RequestId::parse(&value).map_err(report_application_error),
        Err(env::VarError::NotPresent) => Ok(RequestId::new()),
        Err(error) => Err(error.into()),
    }
}

fn read_bounded_stdin(max_command: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    std::io::stdin()
        .lock()
        .take((max_command + 1) as u64)
        .read_to_end(&mut bytes)?;
    ensure!(
        !bytes.is_empty() && bytes.len() <= max_command,
        "native command exceeds input limit"
    );
    Ok(bytes)
}

fn read_request(recipe_mode: bool) -> Result<PureRequest> {
    let max_command = if recipe_mode {
        MAX_RECIPE_COMMAND_BYTES
    } else {
        MAX_COMMAND_BYTES
    };
    let bytes = read_bounded_stdin(max_command)?;
    decode_request(&bytes, recipe_mode)
}

/// One strict authoring decoder for stdin and authenticated native transport.
pub(super) fn decode_request(bytes: &[u8], recipe_mode: bool) -> Result<PureRequest> {
    if recipe_mode {
        Ok(PureRequest::Recipe(decode_recipe(bytes)?))
    } else {
        let command = decode_command(bytes)?;
        // A multi-port operation's ordinary input object is keyed by its
        // installed input port names. Keep the opaque single DTO as well;
        // the catalog, not the shape of the user's JSON, selects the mode.
        let port_inputs = command
            .input
            .iter()
            .map(|(key, value)| {
                value.as_object().map(|_| {
                    serde_json::to_vec(value).map(|bytes| (PortId::from(key.as_str()), bytes))
                })
            })
            .collect::<Option<std::result::Result<BTreeMap<_, _>, _>>>()
            .transpose()?;
        Ok(PureRequest::Single {
            operation: command.operation,
            input: serde_json::to_vec(&command.input)?,
            port_inputs,
        })
    }
}

/// Report the catalog and Temporal visibility separately. Failure of one
/// dependency must not suppress the observation of the other.
pub(super) async fn diagnostics_from_env() -> Result<()> {
    ensure_enabled()?;
    let application = installed_application().ok();
    let config = installed_temporal_config().ok();
    let report = pure_application::diagnostics(application.as_ref(), config.as_ref()).await;
    println!("{}", serde_json::to_string(&report)?);
    Ok(())
}

/// Read-only catalog inspection, without creating a Temporal client.
pub(super) fn list_from_env() -> Result<()> {
    ensure_enabled()?;
    let application = installed_application()?;
    let catalog = application
        .list_operations()
        .map_err(report_application_error)?;
    println!("{}", serde_json::to_string(&catalog)?);
    Ok(())
}

/// Read one exact operation revision from the same installed catalog.
pub(super) fn get_operation_from_stdin() -> Result<()> {
    ensure_enabled()?;
    let bytes = read_bounded_stdin(MAX_COMMAND_BYTES)?;
    let operation: OperationRef = serde_json::from_value(decode_unique_schema_json(&bytes)?)?;
    let application = installed_application()?;
    let declaration = application
        .get_operation(&operation)
        .map_err(report_application_error)?;
    println!("{}", serde_json::to_string(&declaration)?);
    Ok(())
}

/// Compile and inspect a plan, without owner validation or Temporal Start.
pub(super) fn validate_from_stdin(recipe_mode: bool) -> Result<()> {
    ensure_enabled()?;
    let request = read_request(recipe_mode)?;
    let application = installed_application()?;
    let request_id = request_id_from_env()?;
    let validation = application
        .validate_structure(&request_id, &request)
        .map_err(report_application_error)?;
    println!("{}", serde_json::to_string(&validation)?);
    Ok(())
}

fn required_request_id() -> Result<RequestId> {
    let value = env::var(REQUEST_ID_ENV).context("missing pure run correlation identifier")?;
    RequestId::parse(&value).map_err(report_application_error)
}

struct InstalledRunContext {
    tenant: TenantId,
    temporal: TemporalConfig,
    policy: Option<NativePolicy>,
}

impl InstalledRunContext {
    fn load() -> Result<Self> {
        Ok(Self {
            tenant: installed_tenant()?,
            temporal: installed_temporal_config()?,
            policy: NativePolicy::load().map_err(report_application_error)?,
        })
    }
}

pub(super) fn installed_temporal_config() -> Result<TemporalConfig> {
    let temporal_url = env::var("TEMPORAL_URL").context("missing configured Temporal URL")?;
    let namespace =
        env::var("TEMPORAL_NAMESPACE").context("missing configured Temporal namespace")?;
    TemporalConfig::parse(&temporal_url, &namespace).map_err(report_application_error)
}

/// Closed native readback after an unknown Start. It never schedules a second
/// Workflow, requests a grant, or classifies the owner receipt as verified.
pub(super) async fn read_run_from_env() -> Result<()> {
    ensure_enabled()?;
    let request_id = required_request_id()?;
    let context = InstalledRunContext::load()?;
    let client = context
        .temporal
        .connect()
        .await
        .map_err(report_application_error)?;
    let observation = pure_application::observe(
        client,
        &context.temporal,
        &request_id,
        &context.tenant,
        context.policy.as_ref(),
    )
    .await
    .map_err(report_application_error)?;
    println!("{}", serde_json::to_string(&observation)?);
    Ok(())
}

/// Cancel only the exact independently observed pure run; acknowledgement
/// is not proof of terminal cancellation.
pub(super) async fn cancel_run_from_env() -> Result<()> {
    ensure_enabled()?;
    let request_id = required_request_id()?;
    let context = InstalledRunContext::load()?;
    let client = context
        .temporal
        .connect()
        .await
        .map_err(report_application_error)?;
    let cancellation = pure_application::cancel(
        client,
        &context.temporal,
        &request_id,
        &context.tenant,
        context.policy.as_ref(),
    )
    .await
    .map_err(report_application_error)?;
    println!("{}", serde_json::to_string(&cancellation)?);
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PureCompareCommand {
    first_request_id: String,
    second_request_id: String,
}

pub(super) async fn compare_runs_from_stdin() -> Result<()> {
    ensure_enabled()?;
    let bytes = read_bounded_stdin(MAX_COMMAND_BYTES)?;
    let command: PureCompareCommand = serde_json::from_value(decode_unique_schema_json(&bytes)?)?;
    let first = RequestId::parse(&command.first_request_id).map_err(report_application_error)?;
    let second = RequestId::parse(&command.second_request_id).map_err(report_application_error)?;
    let context = InstalledRunContext::load()?;
    let client = context
        .temporal
        .connect()
        .await
        .map_err(report_application_error)?;
    let comparison = pure_application::compare(
        client,
        &context.temporal,
        &first,
        &second,
        &context.tenant,
        context.policy.as_ref(),
    )
    .await
    .map_err(report_application_error)?;
    println!("{}", serde_json::to_string(&comparison)?);
    Ok(())
}

pub(super) async fn run_from_stdin(recipe_mode: bool, await_result: bool) -> Result<()> {
    ensure_enabled()?;
    let request = read_request(recipe_mode)?;
    let application = installed_application()?;
    // Correlation is immutable and printed before any uncertain Start.
    let request_id = request_id_from_env()?;
    let run = application
        .prepare_execution(&request_id, &request)
        .map_err(report_application_error)?;
    let policy = NativePolicy::load().map_err(report_application_error)?;
    let client = installed_temporal_config()?
        .connect()
        .await
        .map_err(report_application_error)?;
    let workflow_id = run.workflow_id();
    // Print the exact immutable lookup ID before any uncertain network Start.
    // This is stderr diagnostics, not a second result or an authorization.
    eprintln!(
        "{}",
        serde_json::to_string(&PureOperationStartAttempt {
            status: "start_outcome_not_yet_verified",
            request_id: request_id.as_str(),
            parent_workflow_id: &workflow_id,
        })?
    );
    // The operator does not retry an uncertain Start. Read the original History.
    let result = match pure_application::execute(&client, &run, await_result, policy.as_ref())
        .await
        .map_err(report_application_error)?
    {
        PureExecution::Accepted { server_run_id } => serde_json::to_string(&PureRunAccepted {
            status: "accepted",
            request_id: request_id.as_str(),
            step_count: run.step_count(),
            parent_workflow_id: &workflow_id,
            parent_workflow_run_id: &server_run_id,
        })?,
        PureExecution::Completed {
            server_run_id,
            receipt,
        } => {
            if let PureRequest::Single { operation, .. } = &request {
                serde_json::to_string(&PureOperationResult {
                    status: "completed_temporal_result_owner_receipt_unverified",
                    request_id: request_id.as_str(),
                    operation,
                    parent_workflow_id: &workflow_id,
                    parent_workflow_run_id: &server_run_id,
                    receipt: &receipt,
                })?
            } else {
                serde_json::to_string(&PureRecipeResult {
                    status: "completed_temporal_result_owner_receipt_unverified",
                    request_id: request_id.as_str(),
                    step_count: run.step_count(),
                    parent_workflow_id: &workflow_id,
                    parent_workflow_run_id: &server_run_id,
                    receipt: &receipt,
                })?
            }
        }
    };
    println!("{result}");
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
            br#"{"operation":{"id":"semantic.entity_spans","revision":1},"input":{"nested":{"x":1,"x":2}}}"#.as_slice(),
        ] {
            assert!(decode_command(invalid).is_err());
        }
        assert!(decode_command(&vec![b'x'; MAX_COMMAND_BYTES + 1]).is_err());
    }

    #[test]
    fn native_single_and_recipe_accept_large_unicode_without_truncation() {
        let input = "Ж".repeat(24_000);
        let command = format!(
            r#"{{"operation":{{"id":"semantic.entity_spans","revision":1}},"input":{{"raw_text":"{input}"}}}}"#
        );
        let request = decode_request(command.as_bytes(), false).unwrap();
        let PureRequest::Single { input: bytes, .. } = request else {
            panic!("expected single");
        };
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["raw_text"],
            input
        );

        let command = format!(
            r#"{{"steps":[{{"id":"extract","operation":{{"id":"semantic.entity_spans","revision":1}},"inputs":{{"input":{{"kind":"literal","value":{{"raw_text":"{input}"}}}}}}}}]}}"#
        );
        let request = decode_request(command.as_bytes(), true).unwrap();
        let PureRequest::Recipe(recipe) = request else {
            panic!("expected recipe");
        };
        let InlinePureSource::Literal { payload } = &recipe.steps[0].inputs[&"input".into()] else {
            panic!("expected literal");
        };
        assert_eq!(payload, &bytes);

        let oversized = format!(
            r#"{{"operation":{{"id":"semantic.entity_spans","revision":1}},"input":{{"raw_text":"{}"}}}}"#,
            "x".repeat(MAX_COMMAND_BYTES)
        );
        assert!(decode_request(oversized.as_bytes(), false).is_err());
    }

    #[test]
    fn single_command_keeps_exact_port_objects_and_rejects_non_object_port_shape() {
        let request = decode_request(
            br#"{"operation":{"id":"truth.adjudicate","revision":1},"input":{"assertions":{"facts":[]},"context":{"policy":{}}}}"#,
            false,
        )
        .unwrap();
        let PureRequest::Single { port_inputs, .. } = request else {
            panic!("expected single operation");
        };
        let inputs = port_inputs.unwrap();
        assert_eq!(inputs.len(), 2);
        assert_eq!(inputs[&PortId::from("assertions")], br#"{"facts":[]}"#);
        assert_eq!(inputs[&PortId::from("context")], br#"{"policy":{}}"#);

        let request = decode_request(
            br#"{"operation":{"id":"truth.adjudicate","revision":1},"input":{"assertions":{},"context":42}}"#,
            false,
        )
        .unwrap();
        assert!(matches!(
            request,
            PureRequest::Single {
                port_inputs: None,
                ..
            }
        ));
    }

    #[test]
    fn saved_inputs_cannot_supply_resolved_bytes_or_skip_history() {
        let recipe = |source: serde_json::Value| {
            serde_json::to_vec(&serde_json::json!({"steps":[{
                "id":"load","operation":{"id":"demo.load","revision":1},
                "inputs":{"input":source}
            }]}))
            .unwrap()
        };
        let raw = recipe(
            serde_json::json!({"kind":"saved","request_id":"prior","step":"s","port":"output"}),
        );
        assert!(parse_recipe(&raw).is_ok());
        assert!(decode_recipe(&raw).is_err());
        assert!(parse_recipe(&recipe(
            serde_json::json!({"kind":"resolved","payload":[123,125]})
        ))
        .is_err());
        let mut parsed = parse_recipe(&raw).unwrap();
        let bytes = br#"{ "z":2, "a":1.0 }"#;
        parsed.steps[0].inputs.insert(
            "input".into(),
            PureRecipeCommandSource::Resolved(bytes.to_vec()),
        );
        let bound = bind_recipe(parsed).unwrap();
        let InlinePureSource::Literal { payload } = &bound.steps[0].inputs[&"input".into()] else {
            panic!()
        };
        assert_eq!(payload, bytes);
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
            br#"{"steps":[],"steps":[]}"#.as_slice(),
            br#"{"steps":[{"id":"extract","operation":{"id":"semantic.entity_spans","revision":1},"inputs":{},"route":"attacker"}]}"#.as_slice(),
            br#"{"steps":[{"id":"extract","operation":{"id":"semantic.entity_spans","revision":1},"inputs":{"input":{"kind":"literal","value":[]}}}]}"#.as_slice(),
        ] {
            assert!(decode_recipe(invalid).is_err());
        }
        assert!(decode_recipe(&vec![b'x'; MAX_RECIPE_COMMAND_BYTES + 1]).is_err());
    }
}
