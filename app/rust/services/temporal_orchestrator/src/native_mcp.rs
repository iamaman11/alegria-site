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
    verify_signed_native_mcp_command_v1, NativeMcpAction, OperationRef, SignedNativeMcpCommandV1,
    NATIVE_MCP_MAX_WIRE_BYTES,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use trusted_owner_catalog::load_trusted_owner_bundle;
use uuid::Uuid;

use crate::direct_pure;

#[derive(Clone)]
struct Config {
    key: [u8; 32],
    issuer: String,
    resource: String,
    subject: String,
}

#[derive(Debug, Serialize)]
struct NativeReply {
    schema_revision: u16,
    action: NativeMcpAction,
    request_id: String,
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<&'static str>,
}

impl NativeReply {
    fn new(command: &SignedNativeMcpCommandV1, status: &'static str, result: Value) -> Self {
        Self {
            schema_revision: 1,
            action: command.action,
            request_id: command.request_id.clone(),
            status,
            result: Some(result),
            code: None,
        }
    }

    fn error(command: &SignedNativeMcpCommandV1, status: &'static str, code: &'static str) -> Self {
        Self {
            schema_revision: 1,
            action: command.action,
            request_id: command.request_id.clone(),
            status,
            result: None,
            code: Some(code),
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
    let payload: Value = serde_json::from_str(&command.payload_json)?;
    ensure!(
        payload.is_object(),
        "native command payload must be an object"
    );
    Ok(payload)
}

async fn run_command(command: &SignedNativeMcpCommandV1) -> NativeReply {
    let payload = match parse_payload(command) {
        Ok(value) => value,
        Err(_) => return NativeReply::error(command, "invalid", "invalid_payload"),
    };
    match command.action {
        NativeMcpAction::ListOperations => {
            if payload != json!({}) {
                return NativeReply::error(command, "invalid", "unexpected_payload");
            }
            let Ok(bundle) = pinned_catalog() else {
                return NativeReply::error(command, "not_ready", "catalog_unavailable");
            };
            let mut rows = Vec::new();
            for contract in bundle.routes.catalog().contracts() {
                let runnable = contract.effects.is_empty();
                rows.push(json!({"contract": contract, "status": if runnable { "installed_pure" } else { "effectful_requires_installed_runner" }}));
            }
            for contract in bundle.schema_only_contracts() {
                rows.push(json!({"contract": contract, "status": "schema_only_not_runnable"}));
            }
            NativeReply::new(
                command,
                "available",
                json!({"operations": rows, "readiness": "catalog_only; execution_requires_live_temporal_and_owner"}),
            )
        }
        NativeMcpAction::GetOperation => {
            let Ok(request) = serde_json::from_value::<OperationRequest>(payload) else {
                return NativeReply::error(command, "invalid", "invalid_operation_reference");
            };
            let Ok(bundle) = pinned_catalog() else {
                return NativeReply::error(command, "not_ready", "catalog_unavailable");
            };
            let operation = &request.operation;
            if let Some(contract) = bundle.routes.catalog().contract(operation) {
                NativeReply::new(
                    command,
                    "available",
                    json!({"contract": contract, "runnable_pure": contract.effects.is_empty(), "owner_live": "not_attested"}),
                )
            } else if let Some(contract) = bundle
                .schema_only_contracts()
                .find(|c| &c.reference == operation)
            {
                NativeReply::new(
                    command,
                    "available",
                    json!({"contract": contract, "runnable_pure": false, "status": "schema_only"}),
                )
            } else {
                NativeReply::error(command, "unavailable", "operation_not_installed")
            }
        }
        NativeMcpAction::Validate => {
            let input = match serde_json::to_vec(&payload) {
                Ok(bytes) => bytes,
                Err(_) => return NativeReply::error(command, "invalid", "invalid_recipe"),
            };
            match direct_pure::validate_native_input(&input, true, &command.request_id) {
                Ok(result) => NativeReply::new(command, "valid", result),
                Err(_) => NativeReply::error(command, "invalid", "recipe_or_installation_invalid"),
            }
        }
        NativeMcpAction::Execute | NativeMcpAction::ExecuteDag => {
            let recipe_mode = command.action == NativeMcpAction::ExecuteDag;
            let input = match serde_json::to_vec(&payload) {
                Ok(bytes) => bytes,
                Err(_) => return NativeReply::error(command, "invalid", "invalid_execution_input"),
            };
            // Validate synchronously before any Temporal Start. A transport
            // timeout AFTER dispatch is uncertain, not a reason to auto-retry.
            if direct_pure::validate_native_input(&input, recipe_mode, &command.request_id).is_err()
            {
                return NativeReply::error(command, "invalid", "operation_or_recipe_not_runnable");
            }
            match direct_pure::execute_native_start(&input, recipe_mode, false, &command.request_id)
                .await
            {
                Ok(result) => NativeReply::new(command, "accepted", result),
                Err(_) => NativeReply::error(
                    command,
                    "start_outcome_unknown",
                    "temporal_start_unconfirmed",
                ),
            }
        }
        NativeMcpAction::GetRun => {
            if payload != json!({}) {
                return NativeReply::error(command, "invalid", "unexpected_payload");
            }
            match direct_pure::observe_native_run(&command.request_id).await {
                Ok(result) => {
                    let status = match result["status"].as_str() {
                        Some("completed_history_observed_owner_unverified") => {
                            "completed_history_observed_owner_unverified"
                        }
                        Some("temporal_running") => "running",
                        Some(
                            "temporal_failed"
                            | "temporal_canceled"
                            | "temporal_terminated"
                            | "temporal_timed_out",
                        ) => "failed",
                        _ => "unavailable",
                    };
                    NativeReply::new(command, status, result)
                }
                Err(_) => {
                    NativeReply::error(command, "unavailable", "temporal_history_not_observed")
                }
            }
        }
        NativeMcpAction::CancelRun => {
            if payload != json!({}) {
                return NativeReply::error(command, "invalid", "unexpected_payload");
            }
            match direct_pure::cancel_native_run(&command.request_id).await {
                Ok(result) => NativeReply::new(command, "cancel_requested", result),
                Err(_) => {
                    NativeReply::error(command, "unavailable", "cancel_outcome_not_confirmed")
                }
            }
        }
        NativeMcpAction::Diagnostics => {
            if payload != json!({}) {
                return NativeReply::error(command, "invalid", "unexpected_payload");
            }
            let catalog = pinned_catalog();
            let configured =
                env::var("TEMPORAL_URL").is_ok() && env::var("TEMPORAL_NAMESPACE").is_ok();
            NativeReply::new(
                command,
                if catalog.is_ok() && configured {
                    "available"
                } else {
                    "not_ready"
                },
                json!({
                    "private_ingress": true, "transport_signature_verified": true,
                    "installed_catalog_readable": catalog.is_ok(), "temporal_configured": configured,
                    "temporal_connection_verified": false, "owner_heartbeat_verified": false,
                    "no_per_run_approval_or_grant": true,
                }),
            )
        }
        NativeMcpAction::CompareRuns => {
            let Ok(request) = serde_json::from_value::<CompareRequest>(payload) else {
                return NativeReply::error(command, "invalid", "invalid_run_comparison");
            };
            if !uuid_v4(&request.first_request_id)
                || !uuid_v4(&request.second_request_id)
                || request.first_request_id == request.second_request_id
            {
                return NativeReply::error(command, "invalid", "invalid_run_comparison");
            }
            let Ok(first) = direct_pure::observe_native_run(&request.first_request_id).await else {
                return NativeReply::error(command, "unavailable", "first_history_not_observed");
            };
            let Ok(second) = direct_pure::observe_native_run(&request.second_request_id).await
            else {
                return NativeReply::error(command, "unavailable", "second_history_not_observed");
            };
            if first["status"] != "completed_history_observed_owner_unverified"
                || second["status"] != "completed_history_observed_owner_unverified"
            {
                return NativeReply::error(command, "unavailable", "runs_not_both_completed");
            }
            NativeReply::new(
                command,
                "available",
                json!({
                    "first_request_id": request.first_request_id,
                    "second_request_id": request.second_request_id,
                    "same_plan": first["receipt"]["plan_hash"] == second["receipt"]["plan_hash"],
                    "same_observed_owner_results": first["receipt"]["owner_results"] == second["receipt"]["owner_results"],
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
    let app = Router::new()
        .route("/v1/site-architect/command", post(handle))
        .layer(DefaultBodyLimit::max(NATIVE_MCP_MAX_WIRE_BYTES))
        .with_state(Arc::new(config));
    axum::serve(listener, app)
        .await
        .context("serve private native MCP")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_mcp_does_not_accept_implicit_run_ids() {
        assert!(uuid_v4(&Uuid::new_v4().to_string()));
        assert!(!uuid_v4("request-123"));
        assert!(!uuid_v4("00000000-0000-0000-0000-000000000000"));
    }
}
