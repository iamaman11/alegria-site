//! Private transport for the existing native pure application.
//! No second runner, business admission, owner route or provider connection.

use std::{
    env,
    io::Read,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{ensure, Context, Result};
use axum::{
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
    Router,
};
use operation_protocol::{
    decode_unique_schema_json,
    signed_mcp_admission_v1::{
        decode_admission_signing_key_v1, verify_signed_native_mcp_command_v1, NativeMcpAction,
        SignedNativeMcpCommandV1, NATIVE_MCP_MAX_WIRE_BYTES,
    },
    OperationRef,
};
use serde::{Deserialize, Serialize};
use temporalio_client::Client;

use crate::{
    direct_pure,
    pure_application::{
        self,
        history::{PureCancelRequested, PureRunComparison, PureRunObservation},
        PureApplication, PureApplicationError, PureCatalogOperation, PureCatalogSnapshot,
        PureDiagnostic, PureExecution, PureRuntimeDiagnostic, PureValidation, RequestId,
        TemporalConfig, TenantId,
    },
};

const MAX_REPLY_BYTES: usize = 2 * 1024 * 1024;

struct Config {
    key: [u8; 32],
    issuer: String,
    resource: String,
    subject: String,
    tenant: TenantId,
    catalog_path: Option<PathBuf>,
    temporal: Option<TemporalConfig>,
}

impl Config {
    fn application(&self) -> Result<PureApplication, PureApplicationError> {
        let path = self.catalog_path.as_deref().ok_or_else(|| {
            PureApplicationError::CatalogUnavailable(anyhow::anyhow!("catalog not configured"))
        })?;
        PureApplication::load(self.tenant.clone(), path)
    }

    async fn connect(&self) -> Result<(&TemporalConfig, Client), PureApplicationError> {
        let config = self
            .temporal
            .as_ref()
            .ok_or(PureApplicationError::InvalidTemporalConfig(
                "missing or invalid installed Temporal configuration",
            ))?;
        Ok((config, config.connect().await?))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OperationRequest {
    operation: OperationRef,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CompareRequest {
    first_request_id: String,
    second_request_id: String,
}

#[derive(Serialize)]
struct AcceptedStart {
    status: &'static str,
    request_id: String,
    parent_workflow_id: String,
    parent_workflow_run_id: String,
    step_count: usize,
}

#[derive(Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
enum NativeResult {
    Catalog(PureCatalogSnapshot),
    Operation(PureCatalogOperation),
    Validation(PureValidation),
    Start(AcceptedStart),
    Run(PureRunObservation),
    Cancellation(PureCancelRequested),
    Diagnostics(PureRuntimeDiagnostic),
    Comparison(PureRunComparison),
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum NativeOutcome {
    Observed { result: NativeResult },
    Refused { diagnostic: PureDiagnostic },
    Unavailable { diagnostic: PureDiagnostic },
    StartOutcomeUnknown { diagnostic: PureDiagnostic },
}

#[derive(Serialize)]
struct NativeReply<'a> {
    schema_revision: u16,
    action: NativeMcpAction,
    request_id: &'a str,
    #[serde(flatten)]
    outcome: NativeOutcome,
}

enum CommandError {
    InvalidPayload,
    Application(PureApplicationError),
}

impl From<PureApplicationError> for CommandError {
    fn from(value: PureApplicationError) -> Self {
        Self::Application(value)
    }
}

impl CommandError {
    fn into_outcome(self) -> NativeOutcome {
        let error = match self {
            Self::InvalidPayload => {
                return NativeOutcome::Refused {
                    diagnostic: PureDiagnostic {
                        stage: "input",
                        code: "invalid_command_payload",
                        next_action: "inspect_command_schema_and_input_budget",
                    },
                };
            }
            Self::Application(error) => error,
        };
        let diagnostic = error.diagnostic();
        match error {
            PureApplicationError::StartOutcomeUnknown(_)
            | PureApplicationError::MissingServerRunId => {
                NativeOutcome::StartOutcomeUnknown { diagnostic }
            }
            PureApplicationError::CatalogUnavailable(_)
            | PureApplicationError::InvalidTemporalConfig(_)
            | PureApplicationError::TemporalConnection(_)
            | PureApplicationError::HistoryUnavailable(_)
            | PureApplicationError::CancelOutcomeUnknown(_) => {
                NativeOutcome::Unavailable { diagnostic }
            }
            _ => NativeOutcome::Refused { diagnostic },
        }
    }
}

async fn dispatch(
    config: &Config,
    command: &SignedNativeMcpCommandV1,
) -> Result<NativeResult, CommandError> {
    let request_id = RequestId::parse(&command.request_id)?;
    let bytes = command.payload_json.as_bytes();
    let payload =
        decode_unique_schema_json(bytes).map_err(|_| CommandError::InvalidPayload)?;
    let object = payload.as_object().ok_or(CommandError::InvalidPayload)?;
    let empty = || {
        if object.is_empty() {
            Ok(())
        } else {
            Err(CommandError::InvalidPayload)
        }
    };
    match command.action {
        NativeMcpAction::ListOperations => {
            empty()?;
            Ok(NativeResult::Catalog(config.application()?.list_operations()?))
        }
        NativeMcpAction::GetOperation => {
            let request: OperationRequest =
                serde_json::from_value(payload).map_err(|_| CommandError::InvalidPayload)?;
            Ok(NativeResult::Operation(
                config.application()?.get_operation(&request.operation)?,
            ))
        }
        NativeMcpAction::Validate | NativeMcpAction::Execute | NativeMcpAction::ExecuteDag => {
            let recipe_mode = command.action == NativeMcpAction::ExecuteDag
                || (command.action == NativeMcpAction::Validate && object.contains_key("steps"));
            let request =
                direct_pure::decode_request(bytes, recipe_mode).map_err(|_| CommandError::InvalidPayload)?;
            let prepared = config.application()?.prepare(&request_id, &request)?;
            if command.action == NativeMcpAction::Validate {
                return Ok(NativeResult::Validation(prepared.validation()));
            }
            let (_, client) = config.connect().await?;
            match pure_application::execute(&client, &prepared, false).await? {
                PureExecution::Accepted { server_run_id } => Ok(NativeResult::Start(AcceptedStart {
                    status: "accepted",
                    request_id: request_id.as_str().to_owned(),
                    parent_workflow_id: prepared.workflow_id(),
                    parent_workflow_run_id: server_run_id,
                    step_count: prepared.step_count(),
                })),
                // The shared application uses asynchronous Start above. Do not
                // fabricate an accepted run if its response contract changes.
                PureExecution::Completed { .. } => Err(
                    PureApplicationError::MissingServerRunId.into(),
                ),
            }
        }
        NativeMcpAction::GetRun => {
            empty()?;
            let (temporal, client) = config.connect().await?;
            Ok(NativeResult::Run(
                pure_application::observe(client, temporal, &request_id, &config.tenant).await?,
            ))
        }
        NativeMcpAction::CancelRun => {
            empty()?;
            let (temporal, client) = config.connect().await?;
            Ok(NativeResult::Cancellation(
                pure_application::cancel(client, temporal, &request_id, &config.tenant).await?,
            ))
        }
        NativeMcpAction::Diagnostics => {
            empty()?;
            let app = config.application().ok();
            Ok(NativeResult::Diagnostics(
                pure_application::diagnostics(app.as_ref(), config.temporal.as_ref()).await,
            ))
        }
        NativeMcpAction::CompareRuns => {
            let request: CompareRequest =
                serde_json::from_value(payload).map_err(|_| CommandError::InvalidPayload)?;
            let first = RequestId::parse(&request.first_request_id)?;
            let second = RequestId::parse(&request.second_request_id)?;
            if first.as_str() == second.as_str() {
                return Err(PureApplicationError::InvalidRunComparison.into());
            }
            let (temporal, client) = config.connect().await?;
            Ok(NativeResult::Comparison(
                pure_application::compare(client, temporal, &first, &second, &config.tenant)
                    .await?,
            ))
        }
    }
}

async fn handle(State(config): State<Arc<Config>>, body: Bytes) -> Response {
    let Ok(now) = SystemTime::now().duration_since(UNIX_EPOCH) else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Ok(command) = verify_signed_native_mcp_command_v1(
        &body,
        &config.key,
        &config.issuer,
        &config.resource,
        &config.subject,
        now.as_secs() as i64,
    ) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let outcome = match dispatch(&config, &command).await {
        Ok(result) => NativeOutcome::Observed { result },
        Err(error) => error.into_outcome(),
    };
    let reply = NativeReply {
        schema_revision: 1,
        action: command.action,
        request_id: &command.request_id,
        outcome,
    };
    let bytes = match serde_json::to_vec(&reply) {
        Ok(bytes) if bytes.len() <= MAX_REPLY_BYTES => bytes,
        _ => {
            let refused = NativeReply {
                outcome: NativeOutcome::Unavailable {
                    diagnostic: PureDiagnostic {
                        stage: "reply",
                        code: "native_reply_unavailable_or_too_large",
                        next_action: "inspect_original_run_history",
                    },
                },
                ..reply
            };
            match serde_json::to_vec(&refused) {
                Ok(bytes) => bytes,
                Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            }
        }
    };
    ([(header::CONTENT_TYPE, "application/json")], bytes).into_response()
}

fn router(config: Config) -> Router {
    Router::new()
        .route("/v1/site-architect/command", post(handle))
        .layer(DefaultBodyLimit::max(NATIVE_MCP_MAX_WIRE_BYTES))
        .with_state(Arc::new(config))
}

fn read_key(path: &Path) -> Result<[u8; 32]> {
    ensure!(path.is_absolute(), "native MCP key path must be absolute");
    let metadata = std::fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_file(),
        "native MCP key must be an installed regular file"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            metadata.permissions().mode() & 0o027 == 0,
            "native MCP key file is not private"
        );
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)?.take(65).read_to_end(&mut bytes)?;
    Ok(decode_admission_signing_key_v1(&bytes)?)
}

pub(super) async fn serve() -> Result<()> {
    for name in [
        "ALEGRIA_ENABLE_SITE_ARCHITECT_NATIVE_MCP",
        "ALEGRIA_ENABLE_SITE_ARCHITECT_DIRECT_PURE",
    ] {
        ensure!(
            env::var(name).ok().as_deref() == Some("true"),
            "private native MCP is disabled"
        );
    }
    let config = Config {
        key: read_key(Path::new(&env::var("SITE_ARCHITECT_NATIVE_MCP_SIGNING_KEY_FILE")?))?,
        issuer: env::var("SITE_ARCHITECT_NATIVE_MCP_ISSUER")?,
        resource: env::var("SITE_ARCHITECT_NATIVE_MCP_RESOURCE")?,
        subject: env::var("SITE_ARCHITECT_NATIVE_MCP_SUBJECT")?,
        tenant: TenantId::parse(&env::var("SITE_ARCHITECT_DIRECT_PURE_TENANT_ID")?)?,
        catalog_path: env::var_os("TEMPORAL_OPERATION_DAG_CATALOG_PATH").map(PathBuf::from),
        temporal: env::var("TEMPORAL_URL")
            .ok()
            .zip(env::var("TEMPORAL_NAMESPACE").ok())
            .and_then(|(url, namespace)| TemporalConfig::parse(&url, &namespace).ok()),
    };
    ensure!(
        !config.issuer.is_empty() && !config.resource.is_empty() && !config.subject.is_empty(),
        "native MCP identity is not configured"
    );
    let bind: SocketAddr = env::var("SITE_ARCHITECT_NATIVE_MCP_BIND")
        .unwrap_or_else(|_| "127.0.0.1:8788".into())
        .parse()
        .context("invalid private native MCP bind address")?;
    ensure!(
        bind.ip().is_loopback()
            || env::var("SITE_ARCHITECT_NATIVE_MCP_ALLOW_PRIVATE_CONTAINER_BIND")
                .ok()
                .as_deref()
                == Some("true"),
        "non-loopback native MCP requires explicit private container opt-in"
    );
    let listener = tokio::net::TcpListener::bind(bind).await?;
    axum::serve(listener, router(config)).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> Config {
        Config {
            key: [0xab; 32],
            issuer: "https://auth.example.test".into(),
            resource: "https://mcp.example.test/mcp".into(),
            subject: "subject".into(),
            tenant: TenantId::parse("test-tenant").unwrap(),
            catalog_path: None,
            temporal: None,
        }
    }

    fn command(action: NativeMcpAction, payload: &str) -> SignedNativeMcpCommandV1 {
        SignedNativeMcpCommandV1 {
            schema_revision: 1,
            request_id: RequestId::new().as_str().to_owned(),
            issuer: "https://auth.example.test".into(),
            resource: "https://mcp.example.test/mcp".into(),
            subject: "subject".into(),
            action,
            issued_at_unix_seconds: 1000,
            expires_at_unix_seconds: 1030,
            nonce: RequestId::new().as_str().to_owned(),
            payload_json: payload.into(),
            payload_sha256_hex: String::new(),
            signature_hex: String::new(),
        }
    }

    #[tokio::test]
    async fn unsigned_request_never_reaches_dispatch() {
        let response = handle(State(Arc::new(config())), Bytes::from_static(b"{}")).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn invalid_payload_is_refused_before_any_connection() {
        for (action, payload) in [
            (NativeMcpAction::ListOperations, r#"{"tenant":"other"}"#),
            (NativeMcpAction::Execute, r#"{"operation":{"id":"a","revision":1},"input":[]}"#),
            (NativeMcpAction::Validate, r#"{"steps":[],"steps":[]}"#),
            (NativeMcpAction::CancelRun, r#"{"request_id":"other"}"#),
        ] {
            let error = dispatch(&config(), &command(action, payload)).await;
            assert!(matches!(error, Err(CommandError::InvalidPayload)));
        }
    }

    #[tokio::test]
    async fn diagnostics_is_independent_of_missing_catalog_and_temporal() {
        let result = dispatch(&config(), &command(NativeMcpAction::Diagnostics, "{}")).await;
        let Ok(result) = result else {
            panic!("diagnostics must remain available");
        };
        let value = serde_json::to_value(result).unwrap();
        assert_eq!(value["kind"], "diagnostics");
        assert_eq!(value["value"]["catalog"], "unavailable");
        assert_eq!(value["value"]["owner_runtime"], "not_assessed");
    }

    #[test]
    fn ambiguous_start_preserves_original_id_and_never_promotes_a_result() {
        let command = command(NativeMcpAction::Execute, "{}");
        let reply = NativeReply {
            schema_revision: 1,
            action: command.action,
            request_id: &command.request_id,
            outcome: CommandError::Application(PureApplicationError::MissingServerRunId)
                .into_outcome(),
        };
        let value = serde_json::to_value(reply).unwrap();
        assert_eq!(value["status"], "start_outcome_unknown");
        assert_eq!(value["request_id"], command.request_id);
        assert!(value.get("result").is_none());
        assert_eq!(
            value["diagnostic"]["next_action"],
            "inspect_original_run_before_retry"
        );
    }
}
