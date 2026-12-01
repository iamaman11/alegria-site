//! Opt-in private HTTP adapter for the existing Temporal pure-operation owner.
//! The Cloudflare MCP authenticates the human once. Each transport command is
//! signed for integrity and identity, never SQL-approved or granted per step.
//! This module cannot execute shell commands, select an owner queue, or run
//! arbitrary effectful contracts. Capabilities are discovered from the pinned
//! installation and fail closed until their runner is actually installed.

use std::{
    env,
    net::SocketAddr,
    path::Path,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{bail, ensure, Context, Result};
use axum::{
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::StatusCode,
    routing::post,
    Json, Router,
};
use operation_protocol::{
    decode_unique_schema_json, verify_signed_native_mcp_command_v1, NativeMcpAction, OperationRef,
    SignedNativeMcpCommandV1, NATIVE_MCP_MAX_WIRE_BYTES,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use trusted_owner_catalog::{load_trusted_owner_bundle, TrustedDeclarationKindV1};
use uuid::Uuid;

use crate::direct_pure;

#[derive(Clone)]
struct Config {
    key: [u8; 32],
    issuer: String,
    resource: String,
    subject: String,
}

/// A read-only History observation can report a failed Workflow while still
/// carrying evidence. It is not a transport failure: only `NativeReply::Error`
/// has a reason code, and only `NativeReply::Observation` has a result.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum NativeObservationStatus {
    Available,
    Valid,
    Accepted,
    Running,
    CompletedHistoryObservedOwnerUnverified,
    Failed,
    CancelRequested,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum NativeErrorStatus {
    Invalid,
    NotReady,
    StartOutcomeUnknown,
    Unavailable,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum NativeErrorCode {
    InvalidPayload,
    UnexpectedPayload,
    CatalogUnavailable,
    InvalidOperationReference,
    OperationNotInstalled,
    InvalidRecipe,
    RecipeOrInstallationInvalid,
    InvalidExecutionInput,
    OperationOrRecipeNotRunnable,
    TemporalStartUnconfirmed,
    TemporalHistoryNotObserved,
    TemporalHistoryStateUnknown,
    CancelOutcomeNotConfirmed,
    InvalidRunComparison,
    FirstHistoryNotObserved,
    SecondHistoryNotObserved,
    RunsNotBothCompleted,
}

/// The wire shape is a closed tagged-by-fields union. This makes it
/// impossible to accidentally return both a successful result and a failure
/// code, while preserving the original native MCP schema revision 1.
#[derive(Debug, Serialize)]
#[serde(untagged)]
enum NativeReply {
    Observation {
        schema_revision: u16,
        action: NativeMcpAction,
        request_id: String,
        status: NativeObservationStatus,
        result: Value,
    },
    Error {
        schema_revision: u16,
        action: NativeMcpAction,
        request_id: String,
        status: NativeErrorStatus,
        code: NativeErrorCode,
    },
}

impl NativeReply {
    fn new(
        command: &SignedNativeMcpCommandV1,
        status: NativeObservationStatus,
        result: Value,
    ) -> Self {
        Self::Observation {
            schema_revision: 1,
            action: command.action,
            request_id: command.request_id.clone(),
            status,
            result,
        }
    }

    fn error(
        command: &SignedNativeMcpCommandV1,
        status: NativeErrorStatus,
        code: NativeErrorCode,
    ) -> Self {
        Self::Error {
            schema_revision: 1,
            action: command.action,
            request_id: command.request_id.clone(),
            status,
            code,
        }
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum DiagnosticVerdict {
    Verified,
    Failed,
    NotChecked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum DiagnosticReason {
    SignedNativeIdentityVerified,
    TrustedOwnerCatalogVerified,
    TrustedOwnerCatalogUnavailable,
    TemporalConfigurationValid,
    TemporalConfigurationMissingOrInvalid,
    NamespaceVisibilityReadVerified,
    TemporalReadUnavailable,
    TemporalReadTimeout,
    OwnerPollersNotAttestedByCatalogOrVisibility,
    ExactRequestIdRequiredForHistory,
}

#[derive(Debug, Serialize)]
struct DiagnosticCheck {
    verdict: DiagnosticVerdict,
    reason: DiagnosticReason,
    #[serde(skip_serializing_if = "Option::is_none")]
    elapsed_ms: Option<u64>,
}

impl DiagnosticCheck {
    fn new(verdict: DiagnosticVerdict, reason: DiagnosticReason) -> Self {
        Self {
            verdict,
            reason,
            elapsed_ms: None,
        }
    }
}

#[derive(Debug, Serialize)]
struct DiagnosticChecks {
    identity: DiagnosticCheck,
    catalog: DiagnosticCheck,
    temporal_configuration: DiagnosticCheck,
    temporal_read: DiagnosticCheck,
    owner_pollers: DiagnosticCheck,
    history_receipt: DiagnosticCheck,
}

#[derive(Debug, Serialize)]
struct NativeDiagnosticResult {
    private_ingress: bool,
    transport_signature_verified: bool,
    installed_catalog_readable: bool,
    temporal_configured: bool,
    temporal_connection_verified: bool,
    owner_heartbeat_verified: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    installed_pinned_routes: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    catalog_declarations: Option<usize>,
    execution_readiness: &'static str,
    no_per_run_approval_or_grant: bool,
    checks: DiagnosticChecks,
}

fn native_diagnostic_result(
    catalog_declarations: Option<(usize, usize)>,
    temporal_configured: bool,
    read: Option<direct_pure::TemporalReadProbe>,
) -> NativeDiagnosticResult {
    let catalog_ok = catalog_declarations.is_some();
    let read_ok = read.as_ref().is_some_and(|probe| probe.verified);
    let temporal_read = match read {
        Some(probe) => DiagnosticCheck {
            verdict: if probe.verified {
                DiagnosticVerdict::Verified
            } else {
                DiagnosticVerdict::Failed
            },
            reason: match probe.reason {
                direct_pure::TemporalReadProbeReason::NamespaceVisibilityReadVerified => {
                    DiagnosticReason::NamespaceVisibilityReadVerified
                }
                direct_pure::TemporalReadProbeReason::TemporalReadTimeout => {
                    DiagnosticReason::TemporalReadTimeout
                }
                direct_pure::TemporalReadProbeReason::TemporalReadUnavailable => {
                    DiagnosticReason::TemporalReadUnavailable
                }
            },
            elapsed_ms: Some(probe.elapsed_ms),
        },
        None => DiagnosticCheck::new(
            DiagnosticVerdict::NotChecked,
            DiagnosticReason::TemporalConfigurationMissingOrInvalid,
        ),
    };
    NativeDiagnosticResult {
        private_ingress: true,
        transport_signature_verified: true,
        installed_catalog_readable: catalog_ok,
        temporal_configured,
        // A successful bounded namespace visibility RPC is actual server
        // readback. It does NOT prove owner pollers, History or receipts.
        temporal_connection_verified: read_ok,
        owner_heartbeat_verified: false,
        installed_pinned_routes: catalog_declarations.map(|(_, pinned)| pinned),
        catalog_declarations: catalog_declarations.map(|(count, _)| count),
        execution_readiness: if catalog_ok && read_ok {
            "temporal_read_verified_owner_unverified"
        } else if catalog_ok && temporal_configured {
            "configured_but_not_runtime_attested"
        } else {
            "not_ready"
        },
        no_per_run_approval_or_grant: true,
        checks: DiagnosticChecks {
            identity: DiagnosticCheck::new(
                DiagnosticVerdict::Verified,
                DiagnosticReason::SignedNativeIdentityVerified,
            ),
            catalog: DiagnosticCheck::new(
                if catalog_ok {
                    DiagnosticVerdict::Verified
                } else {
                    DiagnosticVerdict::Failed
                },
                if catalog_ok {
                    DiagnosticReason::TrustedOwnerCatalogVerified
                } else {
                    DiagnosticReason::TrustedOwnerCatalogUnavailable
                },
            ),
            temporal_configuration: DiagnosticCheck::new(
                if temporal_configured {
                    DiagnosticVerdict::Verified
                } else {
                    DiagnosticVerdict::Failed
                },
                if temporal_configured {
                    DiagnosticReason::TemporalConfigurationValid
                } else {
                    DiagnosticReason::TemporalConfigurationMissingOrInvalid
                },
            ),
            temporal_read,
            owner_pollers: DiagnosticCheck::new(
                DiagnosticVerdict::NotChecked,
                DiagnosticReason::OwnerPollersNotAttestedByCatalogOrVisibility,
            ),
            history_receipt: DiagnosticCheck::new(
                DiagnosticVerdict::NotChecked,
                DiagnosticReason::ExactRequestIdRequiredForHistory,
            ),
        },
    }
}

fn pinned_catalog() -> Result<trusted_owner_catalog::TrustedOwnerCatalog> {
    let path = env::var("TEMPORAL_OPERATION_DAG_CATALOG_PATH").context("catalog not configured")?;
    load_trusted_owner_bundle(Path::new(&path))
}

fn uuid_v4(value: &str) -> bool {
    Uuid::parse_str(value)
        .ok()
        .is_some_and(|id| id.get_version_num() == 4 && id.to_string() == value)
}

fn parse_payload(command: &SignedNativeMcpCommandV1) -> Result<Value> {
    // A native command may be signed yet still contain ambiguous user JSON.
    // Keep the duplicate-key guard at the final Rust trust boundary.
    let payload = decode_unique_schema_json(command.payload_json.as_bytes())?;
    ensure!(
        payload.is_object(),
        "native command payload must be an object"
    );
    Ok(payload)
}

/// Do not collapse an unfamiliar History shape into `running` or a successful
/// result: Temporal status is independent evidence, not an owner attestation.
fn observed_history_status(result: &Value) -> Option<NativeObservationStatus> {
    match result.get("status")?.as_str()? {
        "completed_history_observed_owner_unverified" => {
            Some(NativeObservationStatus::CompletedHistoryObservedOwnerUnverified)
        }
        "temporal_running" => Some(NativeObservationStatus::Running),
        "temporal_failed" | "temporal_canceled" | "temporal_terminated" | "temporal_timed_out" => {
            Some(NativeObservationStatus::Failed)
        }
        _ => None,
    }
}

async fn run_command(command: &SignedNativeMcpCommandV1) -> NativeReply {
    let payload = match parse_payload(command) {
        Ok(value) => value,
        Err(_) => {
            return NativeReply::error(
                command,
                NativeErrorStatus::Invalid,
                NativeErrorCode::InvalidPayload,
            )
        }
    };
    match command.action {
        NativeMcpAction::ListOperations => {
            if payload != json!({}) {
                return NativeReply::error(
                    command,
                    NativeErrorStatus::Invalid,
                    NativeErrorCode::UnexpectedPayload,
                );
            }
            let Ok(bundle) = pinned_catalog() else {
                return NativeReply::error(
                    command,
                    NativeErrorStatus::NotReady,
                    NativeErrorCode::CatalogUnavailable,
                );
            };
            let (Ok(rows), Ok(operation_readiness)) = (
                bundle.operation_declarations(),
                bundle.operation_readiness_declarations(),
            ) else {
                return NativeReply::error(
                    command,
                    NativeErrorStatus::NotReady,
                    NativeErrorCode::CatalogUnavailable,
                );
            };
            NativeReply::new(
                command,
                NativeObservationStatus::Available,
                json!({
                    "operations": rows,
                    "operation_readiness": operation_readiness,
                    "readiness": "declarations_only; live_temporal_owner_and_history_not_assessed",
                }),
            )
        }
        NativeMcpAction::GetOperation => {
            let Ok(request) = serde_json::from_value::<OperationRequest>(payload) else {
                return NativeReply::error(
                    command,
                    NativeErrorStatus::Invalid,
                    NativeErrorCode::InvalidOperationReference,
                );
            };
            let Ok(bundle) = pinned_catalog() else {
                return NativeReply::error(
                    command,
                    NativeErrorStatus::NotReady,
                    NativeErrorCode::CatalogUnavailable,
                );
            };
            match (
                bundle.operation_declaration(&request.operation),
                bundle.operation_readiness(&request.operation),
            ) {
                (Ok(Some(declaration)), Ok(Some(operation_readiness))) => NativeReply::new(
                    command,
                    NativeObservationStatus::Available,
                    json!({
                        "operation": declaration,
                        "operation_readiness": operation_readiness,
                        "readiness": "declaration_only; runtime_not_attested",
                    }),
                ),
                (Ok(None), Ok(None)) => NativeReply::error(
                    command,
                    NativeErrorStatus::Unavailable,
                    NativeErrorCode::OperationNotInstalled,
                ),
                _ => NativeReply::error(
                    command,
                    NativeErrorStatus::NotReady,
                    NativeErrorCode::CatalogUnavailable,
                ),
            }
        }
        NativeMcpAction::Validate => {
            let input = match serde_json::to_vec(&payload) {
                Ok(bytes) => bytes,
                Err(_) => {
                    return NativeReply::error(
                        command,
                        NativeErrorStatus::Invalid,
                        NativeErrorCode::InvalidRecipe,
                    )
                }
            };
            match direct_pure::validate_native_input(&input, true, &command.request_id) {
                Ok(result) => NativeReply::new(command, NativeObservationStatus::Valid, result),
                Err(_) => NativeReply::error(
                    command,
                    NativeErrorStatus::Invalid,
                    NativeErrorCode::RecipeOrInstallationInvalid,
                ),
            }
        }
        NativeMcpAction::Execute | NativeMcpAction::ExecuteDag => {
            let recipe_mode = command.action == NativeMcpAction::ExecuteDag;
            let input = match serde_json::to_vec(&payload) {
                Ok(bytes) => bytes,
                Err(_) => {
                    return NativeReply::error(
                        command,
                        NativeErrorStatus::Invalid,
                        NativeErrorCode::InvalidExecutionInput,
                    )
                }
            };
            // Validate synchronously before any Temporal Start. A transport
            // timeout AFTER dispatch is uncertain, not a reason to auto-retry.
            if direct_pure::validate_native_input(&input, recipe_mode, &command.request_id).is_err()
            {
                return NativeReply::error(
                    command,
                    NativeErrorStatus::Invalid,
                    NativeErrorCode::OperationOrRecipeNotRunnable,
                );
            }
            match direct_pure::execute_native_start(&input, recipe_mode, false, &command.request_id)
                .await
            {
                Ok(result) => NativeReply::new(command, NativeObservationStatus::Accepted, result),
                Err(_) => NativeReply::error(
                    command,
                    NativeErrorStatus::StartOutcomeUnknown,
                    NativeErrorCode::TemporalStartUnconfirmed,
                ),
            }
        }
        NativeMcpAction::GetRun => {
            if payload != json!({}) {
                return NativeReply::error(
                    command,
                    NativeErrorStatus::Invalid,
                    NativeErrorCode::UnexpectedPayload,
                );
            }
            match direct_pure::observe_native_run(&command.request_id).await {
                Ok(result) => match observed_history_status(&result) {
                    Some(status) => NativeReply::new(command, status, result),
                    None => NativeReply::error(
                        command,
                        NativeErrorStatus::Unavailable,
                        NativeErrorCode::TemporalHistoryStateUnknown,
                    ),
                },
                Err(_) => NativeReply::error(
                    command,
                    NativeErrorStatus::Unavailable,
                    NativeErrorCode::TemporalHistoryNotObserved,
                ),
            }
        }
        NativeMcpAction::CancelRun => {
            if payload != json!({}) {
                return NativeReply::error(
                    command,
                    NativeErrorStatus::Invalid,
                    NativeErrorCode::UnexpectedPayload,
                );
            }
            match direct_pure::cancel_native_run(&command.request_id).await {
                Ok(result) => {
                    NativeReply::new(command, NativeObservationStatus::CancelRequested, result)
                }
                Err(_) => NativeReply::error(
                    command,
                    NativeErrorStatus::Unavailable,
                    NativeErrorCode::CancelOutcomeNotConfirmed,
                ),
            }
        }
        NativeMcpAction::Diagnostics => {
            if payload != json!({}) {
                return NativeReply::error(
                    command,
                    NativeErrorStatus::Invalid,
                    NativeErrorCode::UnexpectedPayload,
                );
            }
            let catalog = pinned_catalog()
                .and_then(|bundle| bundle.operation_declarations())
                .ok()
                .map(|declarations| {
                    let pinned = declarations
                        .iter()
                        .filter(|item| item.declaration == TrustedDeclarationKindV1::PinnedRoute)
                        .count();
                    (declarations.len(), pinned)
                });
            let configured = direct_pure::temporal_configuration_valid();
            let temporal_read = if configured {
                Some(direct_pure::probe_temporal_read().await)
            } else {
                None
            };
            NativeReply::new(
                command,
                NativeObservationStatus::Available,
                serde_json::to_value(native_diagnostic_result(catalog, configured, temporal_read))
                    .expect("fixed native diagnostic DTO is serializable"),
            )
        }
        NativeMcpAction::CompareRuns => {
            let Ok(request) = serde_json::from_value::<CompareRequest>(payload) else {
                return NativeReply::error(
                    command,
                    NativeErrorStatus::Invalid,
                    NativeErrorCode::InvalidRunComparison,
                );
            };
            if !uuid_v4(&request.first_request_id)
                || !uuid_v4(&request.second_request_id)
                || request.first_request_id == request.second_request_id
            {
                return NativeReply::error(
                    command,
                    NativeErrorStatus::Invalid,
                    NativeErrorCode::InvalidRunComparison,
                );
            }
            let Ok(first) = direct_pure::observe_native_run(&request.first_request_id).await else {
                return NativeReply::error(
                    command,
                    NativeErrorStatus::Unavailable,
                    NativeErrorCode::FirstHistoryNotObserved,
                );
            };
            let Ok(second) = direct_pure::observe_native_run(&request.second_request_id).await
            else {
                return NativeReply::error(
                    command,
                    NativeErrorStatus::Unavailable,
                    NativeErrorCode::SecondHistoryNotObserved,
                );
            };
            if first["status"] != "completed_history_observed_owner_unverified"
                || second["status"] != "completed_history_observed_owner_unverified"
            {
                return NativeReply::error(
                    command,
                    NativeErrorStatus::Unavailable,
                    NativeErrorCode::RunsNotBothCompleted,
                );
            }
            NativeReply::new(
                command,
                NativeObservationStatus::Available,
                json!({
                    "first_request_id": request.first_request_id,
                    "second_request_id": request.second_request_id,
                    "same_plan": first["receipt"]["plan_hash"] == second["receipt"]["plan_hash"],
                    "same_observed_owner_results":
                        first["receipt"]["owner_results"] == second["receipt"]["owner_results"],
                    "comparison_level": "temporal_history_and_unverified_owner_receipts",
                }),
            )
        }
    }
}

async fn handle(State(config): State<Arc<Config>>, body: Bytes) -> (StatusCode, Json<Value>) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let command = verify_signed_native_mcp_command_v1(
        &body,
        &config.key,
        &config.issuer,
        &config.resource,
        &config.subject,
        now,
    );
    let Ok(command) = command else {
        // No reflected unsigned request fields or credential diagnostics.
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "invalid_signed_native_command"})),
        );
    };
    let result = run_command(&command).await;
    (
        StatusCode::OK,
        Json(
            serde_json::to_value(result)
                .unwrap_or_else(|_| json!({"error": "invalid_native_result"})),
        ),
    )
}

fn native_router(config: Config) -> Router {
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
    ensure!(
        env::var("ALEGRIA_ENABLE_SITE_ARCHITECT_DIRECT_PURE")
            .ok()
            .as_deref()
            == Some("true"),
        "pure operation runner is disabled"
    );
    let raw_key = env::var("SITE_ARCHITECT_NATIVE_MCP_SIGNING_KEY_HEX")
        .context("missing private native MCP key")?;
    ensure!(
        raw_key.len() == 64
            && raw_key
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
        "invalid private native MCP key"
    );
    let decoded = hex::decode(raw_key)?;
    let key: [u8; 32] = decoded
        .try_into()
        .map_err(|_| anyhow::anyhow!("invalid native MCP key length"))?;
    let config = Config {
        key,
        issuer: env::var("SITE_ARCHITECT_NATIVE_MCP_ISSUER").context("missing pinned issuer")?,
        resource: env::var("SITE_ARCHITECT_NATIVE_MCP_RESOURCE")
            .context("missing pinned resource")?,
        subject: env::var("SITE_ARCHITECT_NATIVE_MCP_SUBJECT").context("missing pinned subject")?,
    };
    ensure!(
        config.issuer.starts_with("https://")
            && config.resource.starts_with("https://")
            && config.resource.ends_with("/mcp")
            && !config.subject.is_empty()
            && config.issuer.len() <= 512
            && config.resource.len() <= 512
            && config.subject.len() <= 256,
        "invalid pinned native MCP identity"
    );
    let bind: SocketAddr = env::var("SITE_ARCHITECT_NATIVE_MCP_BIND")
        .unwrap_or_else(|_| "127.0.0.1:8788".into())
        .parse()
        .context("invalid native MCP bind address")?;
    if bind.ip().is_unspecified()
        && env::var("SITE_ARCHITECT_NATIVE_MCP_ALLOW_PRIVATE_CONTAINER_BIND")
            .ok()
            .as_deref()
            != Some("true")
    {
        bail!("non-loopback native MCP binding requires explicit private container opt-in");
    }
    let listener = tokio::net::TcpListener::bind(bind)
        .await
        .context("bind private native MCP")?;
    axum::serve(listener, native_router(config))
        .await
        .context("serve private native MCP")
}

#[cfg(test)]
mod tests {
    use super::*;
    use hmac::{Hmac, Mac};
    use sha2::{Digest, Sha256};
    use std::{
        io::{Read, Write},
        net::TcpStream,
        time::Duration,
    };

    const TEST_KEY: [u8; 32] = [0xabu8; 32];

    fn signed_http_command(
        action: NativeMcpAction,
        payload_json: &str,
        now: i64,
    ) -> SignedNativeMcpCommandV1 {
        let payload_sha256_hex = hex::encode(Sha256::digest(payload_json.as_bytes()));
        let mut command = SignedNativeMcpCommandV1 {
            schema_revision: 1,
            request_id: "2b65f0b4-1e4d-40c3-8ef4-e8fe1a94d8cc".into(),
            issuer: "https://auth.example.test".into(),
            resource: "https://mcp.example.test/mcp".into(),
            subject: "32085907-1ada-4de0-89da-642cb58cbcba".into(),
            action,
            issued_at_unix_seconds: now,
            expires_at_unix_seconds: now + 30,
            nonce: "55af6d62-9968-407a-90d9-39b632a44f35".into(),
            payload_json: payload_json.into(),
            payload_sha256_hex: payload_sha256_hex.clone(),
            signature_hex: String::new(),
        };
        let message = format!(
            "site-architect-native-mcp-v1\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n",
            command.request_id,
            command.issuer,
            command.resource,
            command.subject,
            command.action.as_str(),
            command.issued_at_unix_seconds,
            command.expires_at_unix_seconds,
            command.nonce,
            payload_sha256_hex,
        );
        let mut mac = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(&TEST_KEY).unwrap();
        mac.update(message.as_bytes());
        command.signature_hex = hex::encode(mac.finalize().into_bytes());
        command
    }

    fn test_router() -> Router {
        native_router(Config {
            key: TEST_KEY,
            issuer: "https://auth.example.test".into(),
            resource: "https://mcp.example.test/mcp".into(),
            subject: "32085907-1ada-4de0-89da-642cb58cbcba".into(),
        })
    }

    async fn post_wire(wire: Vec<u8>) -> (StatusCode, Value) {
        // A genuine HTTP listener exercises Axum's body limit and routing,
        // without importing a forbidden external HTTP/Service SDK into the
        // Temporal owner. The blocking client is isolated from Tokio's tasks.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, test_router()).await.unwrap();
        });
        let outcome = tokio::task::spawn_blocking(move || {
            let mut socket = TcpStream::connect(address).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let headers = format!(
                "POST /v1/site-architect/command HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                wire.len()
            );
            socket.write_all(headers.as_bytes()).unwrap();
            socket.write_all(&wire).unwrap();
            let mut response = Vec::new();
            socket.read_to_end(&mut response).unwrap();
            let boundary = response
                .windows(4)
                .position(|bytes| bytes == b"\r\n\r\n")
                .unwrap();
            let status_line = String::from_utf8_lossy(&response[..boundary]);
            let status = status_line
                .split_whitespace()
                .nth(1)
                .unwrap()
                .parse::<u16>()
                .unwrap();
            let reply = serde_json::from_slice(&response[boundary + 4..]).unwrap_or(Value::Null);
            (StatusCode::from_u16(status).unwrap(), reply)
        })
        .await
        .unwrap();
        server.abort();
        outcome
    }

    #[tokio::test]
    async fn private_http_ingress_accepts_signed_diagnostics_without_temporal_or_catalog() {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let wire = serde_json::to_vec(&signed_http_command(
            NativeMcpAction::Diagnostics,
            "{}",
            now,
        ))
        .unwrap();
        let (status, reply) = post_wire(wire).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(reply["schema_revision"], 1);
        assert_eq!(reply["action"], "diagnostics");
        assert_eq!(reply["status"], "available");
        assert_eq!(reply["result"]["transport_signature_verified"], true);
        assert_eq!(reply["result"]["no_per_run_approval_or_grant"], true);
        assert_eq!(reply["result"]["owner_heartbeat_verified"], false);
        assert_eq!(
            reply["result"]["checks"]["owner_pollers"]["verdict"],
            "not_checked"
        );
        assert_eq!(
            reply["result"]["checks"]["history_receipt"]["verdict"],
            "not_checked"
        );
        assert!(reply.get("code").is_none());
    }

    #[tokio::test]
    async fn private_http_ingress_rejects_tampering_identity_expiry_and_oversize() {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let valid = signed_http_command(NativeMcpAction::Diagnostics, "{}", now);
        let mut tampered_action = valid.clone();
        tampered_action.action = NativeMcpAction::Execute;
        let mut tampered_payload = valid.clone();
        tampered_payload.payload_json = r#"{"tenant":"attacker"}"#.into();
        let mut forged_subject = valid.clone();
        forged_subject.subject = "another_subject".into();
        let expired = signed_http_command(NativeMcpAction::Diagnostics, "{}", now - 120);
        for forged in [tampered_action, tampered_payload, forged_subject, expired] {
            let (status, reply) = post_wire(serde_json::to_vec(&forged).unwrap()).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
            assert_eq!(reply, json!({"error": "invalid_signed_native_command"}));
        }

        let mut oversize = serde_json::to_vec(&valid).unwrap();
        oversize.extend(std::iter::repeat_n(
            b' ',
            NATIVE_MCP_MAX_WIRE_BYTES + 1 - oversize.len(),
        ));
        let (status, _) = post_wire(oversize).await;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    }

    fn command(action: NativeMcpAction) -> SignedNativeMcpCommandV1 {
        SignedNativeMcpCommandV1 {
            schema_revision: 1,
            request_id: "2b65f0b4-1e4d-40c3-8ef4-e8fe1a94d8cc".into(),
            issuer: "https://example.test".into(),
            resource: "https://example.test/mcp".into(),
            subject: "verified-user".into(),
            action,
            issued_at_unix_seconds: 10,
            expires_at_unix_seconds: 20,
            nonce: "55af6d62-9968-407a-90d9-39b632a44f35".into(),
            payload_json: "{}".into(),
            payload_sha256_hex: "0".repeat(64),
            signature_hex: "0".repeat(64),
        }
    }

    #[test]
    fn native_mcp_does_not_accept_implicit_run_ids() {
        assert!(uuid_v4(&Uuid::new_v4().to_string()));
        assert!(!uuid_v4("request-123"));
        assert!(!uuid_v4("00000000-0000-0000-0000-000000000000"));
    }

    #[test]
    fn native_diagnostics_never_elevates_temporal_visibility_to_owner_proof() {
        let no_runtime = serde_json::to_value(native_diagnostic_result(None, false, None)).unwrap();
        assert_eq!(no_runtime["temporal_connection_verified"], false);
        assert_eq!(
            no_runtime["checks"]["temporal_read"]["verdict"],
            "not_checked"
        );
        assert_eq!(no_runtime["execution_readiness"], "not_ready");

        let namespace_verified = serde_json::to_value(native_diagnostic_result(
            Some((2, 1)),
            true,
            Some(direct_pure::TemporalReadProbe {
                verified: true,
                reason: direct_pure::TemporalReadProbeReason::NamespaceVisibilityReadVerified,
                elapsed_ms: 12,
            }),
        ))
        .unwrap();
        assert_eq!(namespace_verified["temporal_connection_verified"], true);
        assert_eq!(
            namespace_verified["checks"]["temporal_read"]["verdict"],
            "verified"
        );
        assert_eq!(
            namespace_verified["checks"]["temporal_read"]["elapsed_ms"],
            12
        );
        assert_eq!(namespace_verified["owner_heartbeat_verified"], false);
        assert_eq!(
            namespace_verified["checks"]["owner_pollers"]["verdict"],
            "not_checked"
        );
        assert_eq!(
            namespace_verified["checks"]["history_receipt"]["verdict"],
            "not_checked"
        );
        assert_eq!(
            namespace_verified["execution_readiness"],
            "temporal_read_verified_owner_unverified"
        );
    }

    #[test]
    fn native_payload_rejects_nested_duplicate_keys_before_typed_decode() {
        let mut command = command(NativeMcpAction::Validate);
        for ambiguous in [
            r#"{"steps":[],"steps":[]}"#,
            r#"{"input":{"raw_text":"one","raw_text":"two"}}"#,
        ] {
            command.payload_json = ambiguous.into();
            assert!(parse_payload(&command).is_err());
        }
    }

    #[test]
    fn native_observation_and_error_replies_are_disjoint_typed_wire_shapes() {
        let command = command(NativeMcpAction::GetRun);
        let observation = serde_json::to_value(NativeReply::new(
            &command,
            NativeObservationStatus::CompletedHistoryObservedOwnerUnverified,
            json!({"receipt": {"plan_hash": "aabb"}}),
        ))
        .unwrap();
        assert_eq!(
            observation["status"],
            "completed_history_observed_owner_unverified"
        );
        assert_eq!(observation["action"], "get_run");
        assert_eq!(observation["request_id"], command.request_id);
        assert!(observation.get("result").is_some());
        assert!(observation.get("code").is_none());

        let failure = serde_json::to_value(NativeReply::error(
            &command,
            NativeErrorStatus::Unavailable,
            NativeErrorCode::TemporalHistoryStateUnknown,
        ))
        .unwrap();
        assert_eq!(failure["status"], "unavailable");
        assert_eq!(failure["code"], "temporal_history_state_unknown");
        assert_eq!(failure["action"], "get_run");
        assert!(failure.get("result").is_none());
    }

    #[test]
    fn history_terminal_failures_are_observations_not_transport_errors() {
        for state in [
            "temporal_failed",
            "temporal_canceled",
            "temporal_terminated",
            "temporal_timed_out",
        ] {
            assert_eq!(
                observed_history_status(&json!({"status": state})),
                Some(NativeObservationStatus::Failed)
            );
        }
        assert_eq!(
            observed_history_status(&json!({"status": "temporal_running"})),
            Some(NativeObservationStatus::Running)
        );
        assert_eq!(
            observed_history_status(&json!({
                "status": "completed_history_observed_owner_unverified"
            })),
            Some(NativeObservationStatus::CompletedHistoryObservedOwnerUnverified)
        );
        for unknown in [
            json!({}),
            json!({"status": "completed_owner_verified"}),
            json!({"status": null}),
        ] {
            assert_eq!(observed_history_status(&unknown), None);
        }
    }

    #[tokio::test]
    async fn malformed_native_payload_never_reaches_a_runner() {
        let mut command = command(NativeMcpAction::ExecuteDag);
        command.payload_json = r#"{"steps":[],"tenant":"attacker"}"#.into();
        // The native runner's catalog/tenant might not be configured in a
        // unit test. An opaque error never attests an owner; any invalid
        // compilation returns the strict error variant without a result.
        let reply = serde_json::to_value(run_command(&command).await).unwrap();
        assert_eq!(reply["status"], "invalid");
        assert_eq!(reply["code"], "operation_or_recipe_not_runnable");
        assert!(reply.get("result").is_none());
    }
}
