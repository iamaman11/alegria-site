//! Authenticated private HTTP adapter. The application owns all Temporal
//! commands; no process spawning, caller-controlled route or grant issuance.

use std::{
    env,
    net::SocketAddr,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{ensure, Context, Result};
use axum::{
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::StatusCode,
    routing::post,
    Json, Router,
};
use operation_protocol::{
    decode_unique_schema_json,
    scheduled_recipe::ScheduleTimingV1,
    signed_native_mcp_v1::{
        verify_signed_native_mcp_command_v1, NativeMcpAction, SignedNativeMcpCommandV1,
        NATIVE_MCP_MAX_REPLY_BYTES, NATIVE_MCP_MAX_WIRE_BYTES,
    },
    OperationInstanceId, OperationRef, PortId,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{
    direct_pure,
    native_policy::NativePolicy,
    native_schedule,
    pure_application::{self, PureApplicationError, PureExecution, RequestId},
};

const MAX_REPLY_BYTES: usize = NATIVE_MCP_MAX_REPLY_BYTES;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum RunRead {
    View(RunView),
    Output {
        step: OperationInstanceId,
        port: PortId,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum RunView {
    Diagnostics,
    Outputs,
}

impl RunRead {
    fn valid(&self) -> bool {
        let Self::Output { step, port } = self else {
            return true;
        };
        let valid = |text: &str| {
            (1..=64).contains(&text.len())
                && text
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        };
        valid(step.as_str())
            && valid(port.as_str())
            && port.as_str().as_bytes()[0].is_ascii_lowercase()
            && !port.as_str().bytes().any(|b| b.is_ascii_uppercase())
    }
}

#[derive(Clone)]
struct Config {
    key: [u8; 32],
    issuer: String,
    resource: String,
    subject: String,
    policy: Option<NativePolicy>,
}

// A configured policy still has to admit each plan. Diagnostics never
// request admission or infer grants from the presence of configuration.
#[derive(Serialize)]
struct NativeDiagnostics {
    #[serde(flatten)]
    runtime: pure_application::PureRuntimeDiagnostic,
    effect_policy_configured: bool,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Status {
    Available,
    StructurallyValid,
    Accepted,
    Observed,
    CancelRequested,
    Invalid,
    NotReady,
    StartOutcomeUnknown,
    Unavailable,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Evidence {
    Result {
        result: Value,
    },
    Error {
        code: &'static str,
        diagnostic: Option<pure_application::PureDiagnostic>,
    },
}

#[derive(Serialize)]
struct Reply {
    schema_revision: u16,
    action: NativeMcpAction,
    request_id: String,
    status: Status,
    #[serde(flatten)]
    evidence: Evidence,
}

impl Reply {
    fn result(command: &SignedNativeMcpCommandV1, status: Status, value: impl Serialize) -> Self {
        match serde_json::to_value(value) {
            Ok(result) => Self {
                schema_revision: 1,
                action: command.action,
                request_id: command.request_id.clone(),
                status,
                evidence: Evidence::Result { result },
            },
            Err(_) => Self::error(command, Status::Unavailable, "result_serialization_failed"),
        }
    }

    fn error(command: &SignedNativeMcpCommandV1, status: Status, code: &'static str) -> Self {
        Self {
            schema_revision: 1,
            action: command.action,
            request_id: command.request_id.clone(),
            status,
            evidence: Evidence::Error {
                code,
                diagnostic: None,
            },
        }
    }

    fn application(command: &SignedNativeMcpCommandV1, error: PureApplicationError) -> Self {
        use PureApplicationError::*;
        let status = match &error {
            StartOutcomeUnknown(_)
            | MissingServerRunId
            | PolicyAlreadyRecorded
            | PolicyOutcomeUnknown => Status::StartOutcomeUnknown,
            InvalidSavedInput | InvalidRequestId | SingleCompile(_) | RecipeCompile(_)
            | InvalidRunComparison | RunNotCancellable | RunsNotBothCompleted | PolicyDenied => {
                Status::Invalid
            }
            InvalidTenant
            | CatalogUnavailable(_)
            | InvalidTemporalConfig(_)
            | TemporalConnection(_)
            | PolicyUnavailable
            | NativeAdmissionNotInstalled => Status::NotReady,
            _ => Status::Unavailable,
        };
        Self {
            schema_revision: 1,
            action: command.action,
            request_id: command.request_id.clone(),
            status,
            evidence: Evidence::Error {
                code: "native_application_error",
                diagnostic: Some(error.diagnostic()),
            },
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OperationRequest {
    operation: OperationRef,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ValidationMode {
    Structure,
    Owners,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CompareRequest {
    first_request_id: String,
    second_request_id: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct WorkLabel {
    site_key: String,
    topic_key: String,
    object: String,
}
impl WorkLabel {
    // A name cannot relabel a typed operation in another topic. Do not
    // interpret arbitrary authored documents as scope declarations.
    fn matches_input(&self, payload: &Value) -> bool {
        let context = format!("topic|{}|{}", self.site_key, self.topic_key);
        if payload.pointer("/operation/id").and_then(Value::as_str)
            == Some("evidence.raw_source.register")
        {
            return payload
                .pointer("/input/context_key")
                .and_then(Value::as_str)
                == Some(context.as_str());
        }
        let Some(path) = scope_path(payload) else {
            return true;
        };
        if path == "/input" && payload["operation"]["id"] != "site.state.read" {
            return true;
        }
        let Some(scope) = payload.pointer(path) else {
            return true;
        };
        scope.get("context_key").is_none_or(|v| v == &context)
            && scope.get("site_key").is_none_or(|v| v == &self.site_key)
            && scope.get("topic_key").is_none_or(|v| v == &self.topic_key)
    }

    fn valid(&self) -> bool {
        let key = |s: &str| {
            (1..=64).contains(&s.len())
                && s.as_bytes()[0].is_ascii_alphanumeric()
                && s.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-".contains(&b))
        };
        key(&self.site_key)
            && key(&self.topic_key)
            && (1..=128).contains(&self.object.len())
            && self.object.trim() == self.object
            && !self.object.chars().any(char::is_control)
    }
}

// A single reviewed scope location per exact owner DTO. Never search
// recursively for a tenant field in authored documents or evidence.
fn scope_path(payload: &Value) -> Option<&'static str> {
    let op = payload.get("operation")?;
    Some(
        match (op.get("id")?.as_str()?, op.get("revision")?.as_u64()?) {
            (
                "site.project.list"
                | "site.topic.list"
                | "web.public_pdf.fetch"
                | "web.public_page.fetch",
                1,
            )
            | ("site.state.read", 2) => "/input",
            ("web.site.crawl", 2) => "/input/crawl/seed",
            (
                "knowledge.verified.search"
                | "evidence.sources.read"
                | "knowledge.research_questions.query",
                2,
            ) => "/input/window/scope",
            ("evidence.authored_source.import", 2) => "/input/request/material/scope",
            ("evidence.source_policy.commit", 2) => "/input/request/policy/scope",
            ("knowledge.schema.commit", 2) => "/input/request/schema/scope",
            ("knowledge.entities.commit", 2) => "/input/request/dictionary/scope",
            ("knowledge.candidate.commit", 2) => "/input/request/claim/scope",
            (
                "knowledge.expert_decision.record"
                | "knowledge.research_question.commit"
                | "knowledge.verified.commit",
                2,
            ) => "/input/request/scope",
            (
                "evidence.sources.read"
                | "evidence.source_policy.read"
                | "knowledge.admissibility.assess"
                | "knowledge.candidate.read"
                | "knowledge.entities.read"
                | "knowledge.evidence.query"
                | "knowledge.expert_decisions.query"
                | "knowledge.schema.read"
                | "knowledge.source_fragment_decision.read"
                | "knowledge.source_fragment_decision.record"
                | "knowledge.verified.read",
                1,
            ) => "/input/scope",
            _ => return None,
        },
    )
}

fn bind_scope(payload: &mut Value, tenant: &str, label: Option<&WorkLabel>) -> bool {
    let Some(path) = scope_path(payload) else {
        return false;
    };
    if let Some(parent) = path.strip_suffix("/scope") {
        if let Some(label) = label {
            let topic = if payload["operation"]["id"] == "knowledge.evidence.query" {
                json!({"context_key":format!("topic|{}|{}",label.site_key,label.topic_key)})
            } else {
                json!({"site_key":label.site_key,"topic_key":label.topic_key})
            };
            let Some(obj) = payload.pointer_mut(parent).and_then(Value::as_object_mut) else {
                return false;
            };
            if obj.get("scope").is_some_and(|v| v != &topic) {
                return false;
            }
            obj.insert("scope".into(), topic);
        }
    }
    let Some(obj) = payload.pointer_mut(path).and_then(Value::as_object_mut) else {
        return false;
    };
    if obj.contains_key("tenant_id") {
        return false;
    }
    obj.insert("tenant_id".into(), json!(tenant));
    true
}

async fn dispatch(
    command: &SignedNativeMcpCommandV1,
    policy: Option<&NativePolicy>,
    key: Option<&[u8; 32]>,
) -> Reply {
    use NativeMcpAction::*;
    let invalid = || Reply::error(command, Status::Invalid, "invalid_payload");
    let not_ready = || Reply::error(command, Status::NotReady, "installation_unavailable");
    let mut payload = match decode_unique_schema_json(command.payload_json.as_bytes()) {
        Ok(value) if value.is_object() => value,
        _ => return invalid(),
    };
    let mut scoped_policy = policy.cloned();
    let mut work = None;
    if let Some(value) = payload.as_object_mut().unwrap().remove("work") {
        if !matches!(command.action, Execute | ExecuteDag)
            || payload.get("schedule").is_some()
            || payload.get("target").is_some()
        {
            return invalid();
        }
        let Ok(label) = serde_json::from_value::<WorkLabel>(value) else {
            return invalid();
        };
        if !label.valid() || !label.matches_input(&payload) {
            return invalid();
        }
        // Pure operations can use a stable name without a policy.
        // Effect admission still requires a policy in the execution path.
        if let Some(p) = scoped_policy.as_mut() {
            p.work = Some(json!(label).to_string());
        }
        work = Some(label);
    }
    let policy = scoped_policy.as_ref();
    if let Some(value) = payload.as_object_mut().unwrap().remove("installed_scope") {
        if command.action != Execute || value != json!(true) {
            return invalid();
        }
        let Ok(tenant) = direct_pure::installed_tenant() else {
            return not_ready();
        };
        if !bind_scope(&mut payload, tenant.as_str(), work.as_ref()) {
            return invalid();
        }
    }
    let resume_schedule = command.action == ExecuteDag
        && payload == json!({"target": "schedule", "control": "resume"});
    let update_schedule = command.action == ExecuteDag
        && payload.get("target") == Some(&json!("schedule"))
        && payload.get("control") == Some(&json!("update"))
        && payload.get("schedule").is_some()
        && payload.as_object().is_some_and(|object| object.len() == 3);
    if command.action == ExecuteDag
        && (payload.get("target").is_some() || payload.get("control").is_some())
        && !resume_schedule
        && !update_schedule
    {
        return invalid();
    }
    let timing = match payload
        .as_object_mut()
        .expect("checked object")
        .remove("schedule")
    {
        None => None,
        Some(value) => {
            if !matches!(command.action, Validate | ExecuteDag)
                || payload.get("mode").is_some_and(|mode| mode != "structure")
            {
                return invalid();
            }
            match serde_json::from_value::<ScheduleTimingV1>(value) {
                Ok(timing) if timing.validate().is_ok() => Some(timing),
                _ => return invalid(),
            }
        }
    };
    let request_id = match RequestId::parse(&command.request_id) {
        Ok(id) => id,
        Err(error) => return Reply::application(command, error),
    };
    if command.action == GetRun && payload.get("archive_page").is_some() {
        #[cfg(not(feature = "native-policy"))]
        {
            return not_ready();
        }
        #[cfg(feature = "native-policy")]
        {
            let Ok(request) =
                serde_json::from_value::<crate::native_policy::ArchiveReadRequest>(payload)
            else {
                return invalid();
            };
            if !request.valid() {
                return invalid();
            }
            let Some(policy) = policy else {
                return not_ready();
            };
            let Ok(tenant) = direct_pure::installed_tenant() else {
                return not_ready();
            };
            let Ok(application) = direct_pure::installed_application() else {
                return not_ready();
            };
            let Ok(config) = direct_pure::installed_temporal_config() else {
                return not_ready();
            };
            let client = match config.connect().await {
                Ok(client) => client,
                Err(error) => return Reply::application(command, error),
            };
            return match pure_application::read_paid_archive(
                client,
                &config,
                &request_id,
                &tenant,
                policy,
                &application,
                request,
            )
            .await
            {
                Ok(result) => Reply::result(command, Status::Observed, result),
                Err(error) => {
                    tracing::warn!(error = %error, "native paid archive read refused");
                    Reply::error(
                        command,
                        Status::Unavailable,
                        "paid_archive_unavailable_or_untrusted",
                    )
                }
            };
        }
    }
    if resume_schedule
        || update_schedule
        || (matches!(command.action, GetRun | CancelRun)
            && payload == json!({"target": "schedule"}))
    {
        let (Some(policy), Some(key)) = (policy, key) else {
            return not_ready();
        };
        let Ok(tenant) = direct_pure::installed_tenant() else {
            return not_ready();
        };
        let Ok(config) = direct_pure::installed_temporal_config() else {
            return not_ready();
        };
        let client = match config.connect().await {
            Ok(client) => client,
            Err(error) => return Reply::application(command, error),
        };
        let result = match command.action {
            GetRun => native_schedule::observe(&client, &tenant, &request_id, policy, key).await,
            CancelRun => native_schedule::pause(&client, &tenant, &request_id, policy, key).await,
            ExecuteDag if update_schedule => {
                let Some(timing) = timing else {
                    return invalid();
                };
                native_schedule::update_timing(
                    &client,
                    config.namespace(),
                    &tenant,
                    &request_id,
                    policy,
                    key,
                    timing,
                )
                .await
            }
            ExecuteDag => native_schedule::resume(&client, &tenant, &request_id, policy, key).await,
            _ => unreachable!("checked schedule control"),
        };
        return match result {
            Ok(observed) => Reply::result(
                command,
                match command.action {
                    GetRun => Status::Observed,
                    CancelRun => Status::CancelRequested,
                    ExecuteDag => Status::Accepted,
                    _ => unreachable!("checked schedule control"),
                },
                observed,
            ),
            Err(error) => {
                tracing::warn!(error = %error, "native schedule observation/control failed");
                Reply::error(command, Status::Unavailable, "native_application_error")
            }
        };
    }
    let read = match command.action {
        GetRun if payload != json!({}) => match serde_json::from_value::<RunRead>(payload.take()) {
            Ok(view) if view.valid() => Some(view),
            _ => return invalid(),
        },
        ListOperations | CancelRun | Diagnostics if payload != json!({}) => return invalid(),
        _ => None,
    };
    match command.action {
        Diagnostics => {
            let application = direct_pure::installed_application().ok();
            let config = direct_pure::installed_temporal_config().ok();
            Reply::result(
                command,
                Status::Available,
                NativeDiagnostics {
                    runtime: pure_application::diagnostics(application.as_ref(), config.as_ref())
                        .await,
                    effect_policy_configured: policy.is_some(),
                },
            )
        }
        ListOperations | GetOperation | Validate | Execute | ExecuteDag => {
            let Ok(application) = direct_pure::installed_application() else {
                return not_ready();
            };
            match command.action {
                ListOperations => match application.list_operations() {
                    Ok(result) => Reply::result(command, Status::Available, result),
                    Err(error) => Reply::application(command, error),
                },
                GetOperation => {
                    let Ok(request) = serde_json::from_value::<OperationRequest>(payload) else {
                        return invalid();
                    };
                    match application.get_operation(&request.operation) {
                        Ok(result) => Reply::result(command, Status::Available, result),
                        Err(error) => Reply::application(command, error),
                    }
                }
                Validate | Execute | ExecuteDag => {
                    let recipe = command.action != Execute;
                    let mode = if command.action == Validate {
                        match payload
                            .as_object_mut()
                            .expect("checked object")
                            .remove("mode")
                        {
                            None => ValidationMode::Structure,
                            Some(value) => match serde_json::from_value::<ValidationMode>(value) {
                                Ok(mode) => mode,
                                Err(_) => return invalid(),
                            },
                        }
                    } else {
                        ValidationMode::Structure
                    };
                    let recipe_bytes = match serde_json::to_vec(&payload) {
                        Ok(bytes) => bytes,
                        Err(_) => return invalid(),
                    };
                    let request = if recipe {
                        match direct_pure::native_recipe(
                            &recipe_bytes,
                            &application,
                            &request_id,
                            policy,
                        )
                        .await
                        {
                            Ok(request) => request,
                            Err(error) => return Reply::application(command, error),
                        }
                    } else {
                        let Ok(request) = direct_pure::decode_request(&recipe_bytes, false) else {
                            return invalid();
                        };
                        request
                    };
                    if command.action == Validate && mode == ValidationMode::Structure {
                        let validated = if timing.is_some() {
                            let pure_application::PureRequest::Recipe(recipe) = &request else {
                                return invalid();
                            };
                            application.validate_scheduled_structure(&request_id, recipe)
                        } else {
                            application.validate_structure(&request_id, &request)
                        };
                        return match validated {
                            Ok(result) => {
                                if let Some(timing) = timing {
                                    let mut result = match serde_json::to_value(result) {
                                        Ok(result) => result,
                                        Err(_) => {
                                            return Reply::error(
                                                command,
                                                Status::Unavailable,
                                                "result_serialization_failed",
                                            );
                                        }
                                    };
                                    result["schedule_validation"] = json!({
                                        "timing": timing,
                                        "validation_level": "timing_shape_and_window_only",
                                        "temporal_calendar_validation": "not_performed",
                                        "schedule_created": false,
                                        "occurrence_authorized": false,
                                    });
                                    Reply::result(command, Status::StructurallyValid, result)
                                } else {
                                    Reply::result(command, Status::StructurallyValid, result)
                                }
                            }
                            Err(error) => Reply::application(command, error),
                        };
                    }
                    let compiled = if mode == ValidationMode::Owners {
                        application.prepare(&request_id, &request)
                    } else if timing.is_some() {
                        let pure_application::PureRequest::Recipe(recipe) = &request else {
                            return invalid();
                        };
                        application.prepare_scheduled_execution(&request_id, &request_id, recipe)
                    } else {
                        application.prepare_execution(&request_id, &request)
                    };
                    let prepared = match compiled {
                        Ok(run) => run,
                        Err(error) => return Reply::application(command, error),
                    };
                    let Ok(config) = direct_pure::installed_temporal_config() else {
                        return not_ready();
                    };
                    let client = match config.connect().await {
                        Ok(client) => client,
                        Err(error) => return Reply::application(command, error),
                    };
                    if let Some(timing) = timing {
                        let (Some(policy), Some(key)) = (policy, key) else {
                            return not_ready();
                        };
                        let Ok(tenant) = direct_pure::installed_tenant() else {
                            return not_ready();
                        };
                        let pure_application::PureRequest::Recipe(recipe) = request else {
                            return invalid();
                        };
                        return match native_schedule::create(
                            &client,
                            &tenant,
                            &request_id,
                            policy,
                            key,
                            timing,
                            recipe,
                            prepared.step_count(),
                        )
                        .await
                        {
                            Ok(observation) => {
                                Reply::result(command, Status::Accepted, observation)
                            }
                            Err(error) => {
                                tracing::warn!(error = %error, "native schedule creation outcome unconfirmed");
                                Reply::error(
                                    command,
                                    Status::StartOutcomeUnknown,
                                    "native_application_error",
                                )
                            }
                        };
                    }
                    let execution = if mode == ValidationMode::Owners {
                        pure_application::start_owner_validation(&client, &prepared).await
                    } else {
                        pure_application::execute(&client, &prepared, false, policy).await
                    };
                    match execution {
                        Ok(PureExecution::Accepted { server_run_id }) => Reply::result(
                            command,
                            Status::Accepted,
                            json!({
                                "status": "accepted",
                                "request_id": request_id.as_str(),
                                "step_count": prepared.step_count(),
                                "run_kind": if mode == ValidationMode::Owners {
                                    "owner_validation"
                                } else {
                                    "execution"
                                },
                                "parent_workflow_id": prepared.workflow_id(),
                                "parent_workflow_run_id": server_run_id,
                            }),
                        ),
                        Ok(PureExecution::Completed { .. }) => Reply::error(
                            command,
                            Status::StartOutcomeUnknown,
                            "unexpected_start_result",
                        ),
                        Err(error) => Reply::application(command, error),
                    }
                }
                _ => unreachable!("checked catalog command"),
            }
        }
        GetRun | CancelRun | CompareRuns => {
            let Ok(tenant) = direct_pure::installed_tenant() else {
                return not_ready();
            };
            let Ok(config) = direct_pure::installed_temporal_config() else {
                return not_ready();
            };
            let comparison = if command.action == CompareRuns {
                let Ok(request) = serde_json::from_value::<CompareRequest>(payload) else {
                    return invalid();
                };
                match (
                    RequestId::parse(&request.first_request_id),
                    RequestId::parse(&request.second_request_id),
                ) {
                    (Ok(first), Ok(second)) if first.as_str() != second.as_str() => {
                        Some((first, second))
                    }
                    _ => return invalid(),
                }
            } else {
                None
            };
            let client = match config.connect().await {
                Ok(client) => client,
                Err(error) => return Reply::application(command, error),
            };
            match command.action {
                GetRun => {
                    match pure_application::observe(client, &config, &request_id, &tenant, policy)
                        .await
                    {
                        Ok(result) => match read {
                            None => Reply::result(command, Status::Observed, result),
                            Some(RunRead::View(RunView::Diagnostics)) => {
                                Reply::result(command, Status::Observed, result.diagnostic_view())
                            }
                            Some(_) if !result.has_completed_execution() => {
                                Reply::result(command, Status::Observed, result.diagnostic_view())
                            }
                            Some(selection) => {
                                let selected = match &selection {
                                    RunRead::Output { step, port } => Some((step, port)),
                                    RunRead::View(_) => None,
                                };
                                match result.outputs_view(tenant.as_str(), selected) {
                                    Some(outputs) => {
                                        Reply::result(command, Status::Observed, outputs)
                                    }
                                    None => Reply::application(
                                        command,
                                        PureApplicationError::InvalidSavedInput,
                                    ),
                                }
                            }
                        },
                        Err(error) => Reply::application(command, error),
                    }
                }
                CancelRun => {
                    match pure_application::cancel(client, &config, &request_id, &tenant, policy)
                        .await
                    {
                        Ok(result) => Reply::result(command, Status::CancelRequested, result),
                        Err(error) => Reply::application(command, error),
                    }
                }
                CompareRuns => {
                    let (first, second) = comparison.expect("checked comparison");
                    match pure_application::compare(
                        client, &config, &first, &second, &tenant, policy,
                    )
                    .await
                    {
                        Ok(result) => Reply::result(command, Status::Available, result),
                        Err(error) => Reply::application(command, error),
                    }
                }
                _ => unreachable!("checked History command"),
            }
        }
    }
}

async fn handle(State(config): State<Arc<Config>>, body: Bytes) -> (StatusCode, Json<Value>) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let Ok(command) = verify_signed_native_mcp_command_v1(
        &body,
        &config.key,
        &config.issuer,
        &config.resource,
        &config.subject,
        now,
    ) else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "invalid_signed_native_command"})),
        );
    };
    let reply = dispatch(&command, config.policy.as_ref(), Some(&config.key)).await;
    let reply = match serde_json::to_vec(&reply) {
        Ok(bytes) if bytes.len() <= MAX_REPLY_BYTES => reply,
        _ => Reply::error(
            &command,
            if matches!(
                command.action,
                NativeMcpAction::Execute | NativeMcpAction::ExecuteDag | NativeMcpAction::Validate
            ) {
                Status::StartOutcomeUnknown
            } else {
                Status::Unavailable
            },
            "native_reply_budget_exceeded",
        ),
    };
    (
        StatusCode::OK,
        Json(serde_json::to_value(reply).expect("fixed reply serializable")),
    )
}

fn router(config: Config) -> Router {
    Router::new()
        .route("/v1/site-architect/command", post(handle))
        .layer(DefaultBodyLimit::max(NATIVE_MCP_MAX_WIRE_BYTES))
        .with_state(Arc::new(config))
}

pub(super) async fn serve() -> Result<()> {
    ensure!(
        env::var("ALEGRIA_ENABLE_SITE_ARCHITECT_NATIVE_MCP")
            .ok()
            .as_deref()
            == Some("true"),
        "native MCP is disabled"
    );
    direct_pure::ensure_enabled()?;
    // The operator binds a single verified subject to the installed tenant.
    // No subject or tenant selection can be supplied by an MCP request.
    direct_pure::installed_tenant()?;
    let key_file = env::var("SITE_ARCHITECT_NATIVE_MCP_SIGNING_KEY_FILE")
        .context("missing private native MCP key file")?;
    let raw = std::fs::read_to_string(key_file).context("read private native MCP key")?;
    let raw = raw.trim_end_matches(['\r', '\n']);
    ensure!(
        raw.len() == 64
            && raw
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
        "invalid private native MCP key"
    );
    let key: [u8; 32] = hex::decode(raw)?
        .try_into()
        .map_err(|_| anyhow::anyhow!("invalid key length"))?;
    ensure!(key != [0; 32], "zero native MCP key");
    let config = Config {
        key,
        issuer: env::var("SITE_ARCHITECT_NATIVE_MCP_ISSUER")?,
        resource: env::var("SITE_ARCHITECT_NATIVE_MCP_RESOURCE")?,
        subject: env::var("SITE_ARCHITECT_NATIVE_MCP_SUBJECT")?,
        policy: NativePolicy::load()?,
    };
    ensure!(
        config.issuer.starts_with("https://")
            && config.issuer.len() <= 512
            && config.resource.starts_with("https://")
            && config.resource.ends_with("/mcp")
            && config.resource.len() <= 512
            && !config.subject.is_empty()
            && config.subject.len() <= 256
            && config
                .subject
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
            && !config.issuer.bytes().any(|b| b.is_ascii_control())
            && !config.resource.bytes().any(|b| b.is_ascii_control()),
        "invalid installed native MCP identity"
    );
    let bind: SocketAddr = env::var("SITE_ARCHITECT_NATIVE_MCP_BIND")
        .unwrap_or_else(|_| "127.0.0.1:8788".into())
        .parse()?;
    ensure!(
        bind.ip().is_loopback()
            || env::var("SITE_ARCHITECT_NATIVE_MCP_ALLOW_PRIVATE_CONTAINER_BIND")
                .ok()
                .as_deref()
                == Some("true"),
        "nonloopback bind requires private container opt-in"
    );
    let listener = tokio::net::TcpListener::bind(bind).await?;
    // The operator and the native fixture observe the actual listener.
    // Listener availability is not Temporal or owner readiness evidence.
    println!("NATIVE_MCP_LISTENING={}", listener.local_addr()?);
    if let Some(policy) = config.policy.clone() {
        let key = config.key;
        let server = async {
            axum::serve(listener, router(config)).await?;
            Ok::<_, anyhow::Error>(())
        };
        tokio::try_join!(server, native_schedule::run_worker(policy, key))?;
    } else {
        axum::serve(listener, router(config)).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(action: NativeMcpAction, payload: &str) -> SignedNativeMcpCommandV1 {
        SignedNativeMcpCommandV1 {
            schema_revision: 1,
            request_id: RequestId::new().as_str().to_owned(),
            issuer: "https://issuer.example".into(),
            resource: "https://mcp.example/mcp".into(),
            subject: "subject".into(),
            action,
            issued_at_unix_seconds: 1,
            expires_at_unix_seconds: 31,
            nonce: RequestId::new().as_str().to_owned(),
            payload_json: payload.into(),
            payload_sha256_hex: String::new(),
            signature_hex: String::new(),
        }
    }

    #[cfg(feature = "native-policy")]
    #[test]
    fn archive_selection_is_bounded_and_has_no_raw_authority() {
        use crate::native_policy::ArchiveReadRequest;

        let valid = br#"{"archive_page":{"step":"one_step","offset":0,"limit":100}}"#;
        assert!(serde_json::from_slice::<ArchiveReadRequest>(valid)
            .unwrap()
            .valid());
        for invalid in [
            br#"{"archive_page":{"step":"one_step","offset":0,"limit":0}}"#.as_slice(),
            br#"{"archive_page":{"step":"one_step","offset":0,"limit":251}}"#.as_slice(),
            br#"{"archive_page":{"step":"a/b","offset":0,"limit":1}}"#.as_slice(),
            br#"{"archive_page":{"step":"one_step","offset":0,"limit":1,"admission_id":"forged"}}"#
                .as_slice(),
            br#"{"archive_page":{"step":"one_step","offset":0,"limit":1},"target":"schedule"}"#
                .as_slice(),
        ] {
            assert!(!serde_json::from_slice::<ArchiveReadRequest>(invalid).is_ok_and(|r| r.valid()));
        }
    }

    #[test]
    fn run_output_reads_are_exclusive_and_only_accept_typed_locators() {
        let valid = |input| serde_json::from_value::<RunRead>(input).is_ok_and(|v| v.valid());
        let target = json!({"step":"one_step","port":"output"});
        assert!(valid(json!({"view":"outputs"})));
        assert!(valid(json!({"output":target})));
        for input in [
            json!({"view":"outputs","output":target}),
            json!({"output":target,"target":"schedule"}),
            json!({"output":{"step":"a","port":"output","tenant":"other"}}),
            json!({"output":{"step":"a/b","port":"output"}}),
            json!({"output":{"step":"a","port":""}}),
            json!({"output":{"step":"a","port":"Output"}}),
        ] {
            assert!(!valid(input));
        }
    }

    #[tokio::test]
    async fn diagnostics_disclose_missing_policy_without_claiming_execution_readiness() {
        let reply = dispatch(&command(NativeMcpAction::Diagnostics, "{}"), None, None).await;
        assert_eq!(reply.status, Status::Available);
        let wire = serde_json::to_value(reply).unwrap();
        assert_eq!(wire["result"]["effect_policy_configured"], false);
        assert_eq!(wire["result"]["owner_runtime"], "not_assessed");
        assert_eq!(wire["result"]["user_acceptance"], "not_assessed");
    }

    #[tokio::test]
    async fn malformed_and_authority_fields_refused_before_any_dependency() {
        for payload in [r#"{"tenant":"foreign"}"#, r#"{"x":1,"x":2}"#, "[]"] {
            let result = dispatch(
                &command(NativeMcpAction::ListOperations, payload),
                None,
                None,
            )
            .await;
            assert_eq!(result.status, Status::Invalid);
            let wire = serde_json::to_value(result).unwrap();
            assert!(wire.get("result").is_none());
            assert_eq!(wire["code"], "invalid_payload");
        }
    }

    #[tokio::test]
    async fn scheduling_cannot_smuggle_a_start_or_owner_validation() {
        for (action, payload) in [
            (
                NativeMcpAction::Execute,
                r#"{"steps":[],"schedule":{"kind":"once","at_utc_seconds":1800000000}}"#,
            ),
            (
                NativeMcpAction::Validate,
                r#"{"steps":[],"mode":"owners","schedule":{"kind":"once","at_utc_seconds":1800000000}}"#,
            ),
            (
                NativeMcpAction::Validate,
                r#"{"steps":[],"schedule":{"kind":"interval","first_at_utc_seconds":1800000000,"every_seconds":0}}"#,
            ),
            (
                NativeMcpAction::Validate,
                r#"{"steps":[],"schedule":{"kind":"once","at_utc_seconds":1800000000,"tenant":"foreign"}}"#,
            ),
        ] {
            let result = dispatch(&command(action, payload), None, None).await;
            assert_eq!(result.status, Status::Invalid);
        }
    }

    #[tokio::test]
    async fn resume_is_exclusive_and_requires_installed_policy() {
        for payload in [
            r#"{"target":"schedule","control":"resume","steps":[]}"#,
            r#"{"target":"schedule","control":"resume","schedule":{"kind":"once","at_utc_seconds":1800000000}}"#,
            r#"{"target":"schedule","control":"unknown"}"#,
            r#"{"control":"resume"}"#,
            r#"{"target":"schedule","control":"update"}"#,
            r#"{"target":"schedule","control":"update","schedule":{"kind":"once","at_utc_seconds":1800000000},"steps":[]}"#,
        ] {
            let result = dispatch(&command(NativeMcpAction::ExecuteDag, payload), None, None).await;
            assert_eq!(result.status, Status::Invalid);
        }
        let result = dispatch(
            &command(
                NativeMcpAction::ExecuteDag,
                r#"{"target":"schedule","control":"resume"}"#,
            ),
            None,
            None,
        )
        .await;
        assert_eq!(result.status, Status::NotReady);
        let result = dispatch(
            &command(
                NativeMcpAction::ExecuteDag,
                r#"{"target":"schedule","control":"update","schedule":{"kind":"once","at_utc_seconds":1800000000}}"#,
            ),
            None,
            None,
        )
        .await;
        assert_eq!(result.status, Status::NotReady);
    }

    #[test]
    fn ambiguous_start_preserves_exact_request_id_without_retry() {
        let command = command(NativeMcpAction::Execute, "{}");
        let reply = Reply::application(&command, PureApplicationError::MissingServerRunId);
        assert_eq!(reply.status, Status::StartOutcomeUnknown);
        let wire = serde_json::to_value(reply).unwrap();
        assert_eq!(wire["request_id"], command.request_id);
        assert_eq!(
            wire["diagnostic"]["next_action"],
            "inspect_original_run_before_retry"
        );
        assert!(wire.get("result").is_none());
    }

    #[tokio::test]
    async fn unsigned_wire_is_refused_before_application_dispatch() {
        let config = Config {
            key: [7; 32],
            issuer: "https://issuer.example".into(),
            resource: "https://mcp.example/mcp".into(),
            subject: "subject".into(),
            policy: None,
        };
        let (status, _) = handle(State(Arc::new(config)), Bytes::from_static(b"{}")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
}

#[cfg(test)]
mod installed_input_tests {
    use super::*;
    #[test]
    #[ignore = "requires the Worker stage-two-catalog.mjs report in MCP_STAGE_TWO_REPORT"]
    fn worker_short_forms_match_full_owner_inputs() {
        let report = std::env::var_os("MCP_STAGE_TWO_REPORT").expect("Worker catalog report path");
        let report: Value = serde_json::from_slice(&std::fs::read(report).unwrap()).unwrap();
        let tenant = report["tenant"].as_str().expect("fixture tenant");
        let cases = report["shortCases"]
            .as_array()
            .expect("short form fixtures");
        assert!(!cases.is_empty());
        let mut operations = std::collections::BTreeSet::new();
        for case in cases {
            let mut command = case["command"].clone();
            let payload = command.as_object_mut().expect("Worker command object");
            assert_eq!(payload.remove("installed_scope"), Some(json!(true)));
            let work: WorkLabel = serde_json::from_value(payload.remove("work").unwrap()).unwrap();
            let operation: OperationRef =
                serde_json::from_value(payload["operation"].clone()).unwrap();
            assert!(operations.insert((operation.id.clone(), operation.revision)));
            assert!(
                work.valid() && work.matches_input(&command),
                "{operation:?}"
            );
            assert!(
                bind_scope(&mut command, tenant, Some(&work)),
                "{operation:?}"
            );
            assert_eq!(command["input"], case["expected"], "{operation:?}");
        }
    }

    #[test]
    fn only_known_empty_scope_can_be_filled() {
        let mut p = json!({"operation":{"id":"knowledge.verified.search","revision":2},"input":{"window":{"scope":{"site_key":"a"}}}});
        assert!(bind_scope(&mut p, "alpha", None));
        assert!(!bind_scope(&mut p, "second", None));
        assert_eq!(p["input"]["window"]["scope"]["tenant_id"], "alpha");
        p["operation"]["revision"] = json!(1);
        p["input"]["window"]["scope"] = json!({});
        assert!(!bind_scope(&mut p, "alpha", None));
        let mut label = WorkLabel {
            site_key: "shop".into(),
            topic_key: "support".into(),
            object: "delivery-de".into(),
        };
        assert!(label.valid());
        let mut read = json!({"operation":{"id":"evidence.sources.read","revision":1},
            "input":{"scope":{"site_key":"shop","topic_key":"support"}}});
        assert!(label.matches_input(&read));
        assert!(bind_scope(&mut read, "alpha", None));
        read["input"]["scope"]["site_key"] = json!("other");
        assert!(!label.matches_input(&read));
        assert!(
            !label.matches_input(&json!({"operation":{"id":"evidence.raw_source.register"},
            "input":{"context_key":"topic|shop|other"}}))
        );
        let mut decision = json!({"operation":{"id":"knowledge.expert_decision.record","revision":2},
            "input":{"edition":{"market":"de"},"request":{"reason":"explicit","conclusion":"reject"}}});
        assert!(bind_scope(&mut decision, "alpha", Some(&label)));
        assert_eq!(
            decision["input"]["request"],
            json!({"scope":{"tenant_id":"alpha","site_key":"shop","topic_key":"support"},
            "reason":"explicit","conclusion":"reject"})
        );
        assert!(!bind_scope(&mut decision, "alpha", Some(&label)));
        label.site_key = "shop|other".into();
        assert!(!label.valid());
    }
}
