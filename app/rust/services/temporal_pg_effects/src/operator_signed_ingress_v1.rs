//! Opt-in, private-only HTTP transport for the existing signed one-use native
//! Temporal Start. No authoring, SQL grant issuance, tenant selection, proxy,
//! dynamic URL or automatic retry exists at this edge.

use std::{
    env,
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use axum::{
    body::{to_bytes, Body},
    extract::{Request, State},
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use operation_protocol::{
    signed_mcp_admission_v1::{IngressDispositionV1, IngressReplyV1},
    SignedInlinePurePreviewV1, SignedOneStepAdmissionV1,
};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    time::timeout,
};
use uuid::Uuid;

use super::{operator_dag_governance, operator_single_step_start_v2};

const ENABLE_ENV: &str = "ALEGRIA_ENABLE_SITE_ARCHITECT_SIGNED_INGRESS_V1";
const PORT_ENV: &str = "SITE_ARCHITECT_SIGNED_INGRESS_V1_PORT";
const INTENT_DIR_ENV: &str = "SITE_ARCHITECT_SIGNED_INGRESS_V1_INTENT_DIR";
const KEY_FILE_ENV: &str = "SITE_ARCHITECT_SIGNED_ADMISSION_V1_KEY_FILE";
const MAX_PROOF_BYTES: usize = 2048;
const MAX_INLINE_PREVIEW_BYTES: usize = 16_384;
const NIL_REQUEST_ID: &str = "00000000-0000-0000-0000-000000000000";

#[derive(Clone)]
struct IngressState {
    intent_dir: PathBuf,
    // Start may reserve SQL and dispatch Temporal, so it is serialized.
    start_permit: Arc<Semaphore>,
    // Read-only SQL/History inspection may take 60s; bound it separately so
    // it cannot starve an authorized one-use Start admission.
    status_permit: Arc<Semaphore>,
}

fn reply(request_id: &str, disposition: IngressDispositionV1, http: StatusCode) -> Response {
    let payload = IngressReplyV1::new(request_id, disposition);
    secure_json_response((http, Json(payload)).into_response())
}

fn secure_json_response(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    response
}

fn status_refusal(request_id: &str, http: StatusCode) -> Response {
    let payload = serde_json::json!({
        "schema_revision": 1,
        "request_id": request_id,
        "status": "refused",
        "code": "status_unavailable_or_untrusted",
        "execution": "not_confirmed",
    });
    secure_json_response((http, Json(payload)).into_response())
}

fn checked_port(value: &str) -> Result<u16> {
    let port: u16 = value.parse().context("invalid signed ingress port")?;
    ensure!(
        port >= 1024 && value == port.to_string(),
        "signed ingress requires canonical unprivileged TCP port"
    );
    Ok(port)
}

fn checked_intent_dir(value: &str) -> Result<PathBuf> {
    let path = PathBuf::from(value);
    ensure!(
        path.is_absolute()
            && path
                .components()
                .all(|component| !matches!(component, Component::ParentDir | Component::CurDir)),
        "signed ingress intent directory must be absolute and unambiguous"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let metadata = std::fs::symlink_metadata(&path)?;
        ensure!(
            metadata.file_type().is_dir() && metadata.permissions().mode() & 0o077 == 0,
            "signed ingress intent directory must be a private, non-symlink directory"
        );
        for ancestor in path.ancestors() {
            let parent = std::fs::symlink_metadata(ancestor)?;
            ensure!(
                parent.file_type().is_dir()
                    && parent.permissions().mode() & 0o022 == 0
                    && (parent.uid() == 0 || parent.uid() == metadata.uid()),
                "signed ingress intent ancestry is writable or unowned"
            );
        }
    }
    #[cfg(windows)]
    {
        operator_dag_governance::checked_private_operator_directory(&path)?;
    }
    #[cfg(not(any(unix, windows)))]
    {
        anyhow::bail!("signed ingress requires native private-file access");
    }
    Ok(path)
}

fn request_id_from_proof(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() || bytes.len() > MAX_PROOF_BYTES {
        return None;
    }
    let proof: SignedOneStepAdmissionV1 = serde_json::from_slice(bytes).ok()?;
    let id = Uuid::parse_str(&proof.request_id).ok()?;
    (!id.is_nil() && id.to_string() == proof.request_id).then_some(proof.request_id)
}

fn request_id_from_inline_proof(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() || bytes.len() > MAX_INLINE_PREVIEW_BYTES {
        return None;
    }
    let proof: SignedInlinePurePreviewV1 = serde_json::from_slice(bytes).ok()?;
    let id = Uuid::parse_str(&proof.request_id).ok()?;
    (!id.is_nil() && id.get_version_num() == 4 && id.to_string() == proof.request_id)
        .then_some(proof.request_id)
}

async fn post_admission(State(state): State<IngressState>, request: Request) -> Response {
    if request.uri().query().is_some()
        || request
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            != Some("application/json")
    {
        return reply(
            NIL_REQUEST_ID,
            IngressDispositionV1::UntrustedRequest,
            StatusCode::BAD_REQUEST,
        );
    }
    // Bound the stream even when Content-Length is missing or misleading.
    let Ok(bytes) = to_bytes(request.into_body(), MAX_PROOF_BYTES).await else {
        return reply(
            NIL_REQUEST_ID,
            IngressDispositionV1::UntrustedRequest,
            StatusCode::BAD_REQUEST,
        );
    };
    let Some(request_id) = request_id_from_proof(&bytes) else {
        return reply(
            NIL_REQUEST_ID,
            IngressDispositionV1::UntrustedRequest,
            StatusCode::BAD_REQUEST,
        );
    };
    let Ok(_permit) = state.start_permit.clone().try_acquire_owned() else {
        return reply(
            &request_id,
            IngressDispositionV1::OperatorBusy,
            StatusCode::SERVICE_UNAVAILABLE,
        );
    };
    // The UUID can select only a separately provisioned private file. The
    // native operator validates HMAC/subject *before opening that file* and
    // retains Unix no-follow/mode or Windows no-reparse/private-ACL checks.
    let intent_path = state.intent_dir.join(format!("{request_id}.json"));
    match operator_single_step_start_v2::admit_signed_one_step_bytes(&bytes, &intent_path).await {
        Err(_) => reply(
            &request_id,
            IngressDispositionV1::AdmissionDenied,
            StatusCode::OK,
        ),
        Ok(true) => reply(
            &request_id,
            IngressDispositionV1::RequestReserved,
            StatusCode::OK,
        ),
        Ok(false) => reply(
            &request_id,
            IngressDispositionV1::OutcomeUnknown,
            StatusCode::OK,
        ),
    }
}

/// Execute the exact selected installed pure step under a previously issued,
/// independent one-shot SQL grant. No operator intent file is needed for this
/// authenticated path; it still cannot mint a business root, SQL approval or
/// grant. The 30-second execution signature is not a preview/approval proof.
async fn post_inline_execution(State(state): State<IngressState>, request: Request) -> Response {
    if request.uri().query().is_some()
        || request
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            != Some("application/json")
    {
        return reply(
            NIL_REQUEST_ID,
            IngressDispositionV1::UntrustedRequest,
            StatusCode::BAD_REQUEST,
        );
    }
    let Ok(bytes) = to_bytes(request.into_body(), MAX_INLINE_PREVIEW_BYTES).await else {
        return reply(
            NIL_REQUEST_ID,
            IngressDispositionV1::UntrustedRequest,
            StatusCode::BAD_REQUEST,
        );
    };
    let Some(request_id) = request_id_from_inline_proof(&bytes) else {
        return reply(
            NIL_REQUEST_ID,
            IngressDispositionV1::UntrustedRequest,
            StatusCode::BAD_REQUEST,
        );
    };
    let Ok(_permit) = state.start_permit.clone().try_acquire_owned() else {
        return reply(
            &request_id,
            IngressDispositionV1::OperatorBusy,
            StatusCode::SERVICE_UNAVAILABLE,
        );
    };
    match operator_single_step_start_v2::admit_signed_inline_pure_execution_bytes(&bytes).await {
        Err(_) => reply(
            &request_id,
            IngressDispositionV1::AdmissionDenied,
            StatusCode::OK,
        ),
        Ok(true) => reply(
            &request_id,
            IngressDispositionV1::RequestReserved,
            StatusCode::OK,
        ),
        Ok(false) => reply(
            &request_id,
            IngressDispositionV1::OutcomeUnknown,
            StatusCode::OK,
        ),
    }
}

/// The same private listener, but a separately signed READ scope. It cannot
/// issue/confirm a grant, call Temporal Start or load the private Start intent.
/// The native status reader independently binds tenant, principal, SQL login
/// and exact server History; all failures are indistinguishable to the caller.
async fn post_status(State(state): State<IngressState>, request: Request) -> Response {
    if request.uri().query().is_some()
        || request
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            != Some("application/json")
    {
        return status_refusal(NIL_REQUEST_ID, StatusCode::BAD_REQUEST);
    }
    let Ok(bytes) = to_bytes(request.into_body(), MAX_PROOF_BYTES).await else {
        return status_refusal(NIL_REQUEST_ID, StatusCode::BAD_REQUEST);
    };
    let Some(request_id) = request_id_from_proof(&bytes) else {
        return status_refusal(NIL_REQUEST_ID, StatusCode::BAD_REQUEST);
    };
    let Ok(_permit) = state.status_permit.clone().try_acquire_owned() else {
        return status_refusal(&request_id, StatusCode::SERVICE_UNAVAILABLE);
    };
    match operator_single_step_start_v2::read_signed_granted_single_status_bytes(&bytes).await {
        Ok(body) => {
            let mut response = Response::new(Body::from(body));
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
            secure_json_response(response)
        }
        Err(_) => status_refusal(&request_id, StatusCode::FORBIDDEN),
    }
}

/// Signed, independently scoped and side-effect-free discovery. No SQL
/// connection, grant, private intent or Temporal RPC occurs on this route.
async fn post_catalog(State(state): State<IngressState>, request: Request) -> Response {
    if request.uri().query().is_some()
        || request
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            != Some("application/json")
    {
        return status_refusal(NIL_REQUEST_ID, StatusCode::BAD_REQUEST);
    }
    let Ok(bytes) = to_bytes(request.into_body(), MAX_PROOF_BYTES).await else {
        return status_refusal(NIL_REQUEST_ID, StatusCode::BAD_REQUEST);
    };
    if request_id_from_proof(&bytes).is_none() {
        return status_refusal(NIL_REQUEST_ID, StatusCode::BAD_REQUEST);
    }
    let Ok(_permit) = state.status_permit.clone().try_acquire_owned() else {
        return status_refusal(NIL_REQUEST_ID, StatusCode::SERVICE_UNAVAILABLE);
    };
    match operator_single_step_start_v2::read_signed_installed_pure_catalog_bytes(&bytes) {
        Ok(body) => {
            let mut response = Response::new(Body::from(body));
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
            secure_json_response(response)
        }
        Err(_) => status_refusal(NIL_REQUEST_ID, StatusCode::FORBIDDEN),
    }
}

/// Separately authenticated candidate authoring, never SQL/Temporal Start.
/// In particular, a preview message cannot select an operator intent file or
/// mint a one-use grant; only the installed native catalog supplies routes.
async fn post_preview(State(state): State<IngressState>, request: Request) -> Response {
    if request.uri().query().is_some()
        || request
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            != Some("application/json")
    {
        return status_refusal(NIL_REQUEST_ID, StatusCode::BAD_REQUEST);
    }
    let Ok(bytes) = to_bytes(request.into_body(), MAX_INLINE_PREVIEW_BYTES).await else {
        return status_refusal(NIL_REQUEST_ID, StatusCode::BAD_REQUEST);
    };
    let Ok(_permit) = state.status_permit.clone().try_acquire_owned() else {
        return status_refusal(NIL_REQUEST_ID, StatusCode::SERVICE_UNAVAILABLE);
    };
    match operator_single_step_start_v2::preview_signed_installed_pure_operation_bytes(&bytes) {
        Ok(body) => {
            let mut response = Response::new(Body::from(body));
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
            secure_json_response(response)
        }
        Err(_) => status_refusal(NIL_REQUEST_ID, StatusCode::FORBIDDEN),
    }
}

/// Never creates a public listener. A local cloudflared/approved private
/// connector must share the loopback network namespace with this ingress.
pub(super) async fn serve_private_ingress() -> Result<()> {
    ensure!(
        env::var(ENABLE_ENV).ok().as_deref() == Some("true"),
        "private signed ingress disabled"
    );
    let port = checked_port(&env::var(PORT_ENV).context("missing private ingress port")?)?;
    let intent_dir =
        checked_intent_dir(&env::var(INTENT_DIR_ENV).context("missing private intent directory")?)?;
    let key_file = env::var(KEY_FILE_ENV).context("missing installed HMAC verification key")?;
    // Fail at startup if key file access is not isolated. Never echo its bytes.
    let _ = operator_dag_governance::read_private_operator_file(
        Path::new(&key_file),
        "signed ingress verification key",
    )?;
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).await?;
    let state = IngressState {
        intent_dir,
        start_permit: Arc::new(Semaphore::new(1)),
        status_permit: Arc::new(Semaphore::new(1)),
    };
    axum::serve(
        listener,
        Router::new()
            .route("/v1/one-step", post(post_admission))
            .route("/v1/one-step/execute", post(post_inline_execution))
            .route("/v1/one-step/status", post(post_status))
            .route("/v1/one-step/catalog", post(post_catalog))
            .route("/v1/one-step/preview", post(post_preview))
            .with_state(state),
    )
    .await?;
    Ok(())
}

/// A side-effect-free readiness signal for the local TCP listener only.
/// It never reads signing secrets, accepts a signed intent, requests an HTTP
/// operation or asserts Access/SQL/Temporal operator authorization.
pub(super) async fn check_private_ingress_listener() -> Result<()> {
    ensure!(
        env::var(ENABLE_ENV).ok().as_deref() == Some("true"),
        "private signed ingress health disabled"
    );
    let port = checked_port(&env::var(PORT_ENV).context("missing private ingress port")?)?;
    timeout(
        Duration::from_millis(1200),
        TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port)),
    )
    .await
    .context("private ingress TCP listener probe timed out")??;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_ingress_accepts_only_canonical_port_and_uuid() {
        assert_eq!(checked_port("9527").unwrap(), 9527);
        for value in ["0", "80", "09527", "-1", "65536", "abc"] {
            assert!(checked_port(value).is_err());
        }
        let id = Uuid::new_v4().to_string();
        let proof = serde_json::json!({
            "schema_revision":1,
            "request_id":id,
            "issuer":"https://example.org",
            "audience":"https://mcp.example.org/mcp",
            "subject":"human",
            "scope":"site_architect.run_one",
            "issued_at_unix_seconds":1900000000,
            "expires_at_unix_seconds":1900000030,
            "nonce":Uuid::new_v4().to_string(),
            "signature_hex":"ab".repeat(32),
        });
        let bytes = serde_json::to_vec(&proof).unwrap();
        assert_eq!(request_id_from_proof(&bytes), Some(id.clone()));
        for rejected in [
            serde_json::json!({"request_id":format!("../{id}")}),
            serde_json::json!({"request_id":id.to_uppercase()}),
            serde_json::json!({"request_id":NIL_REQUEST_ID}),
            serde_json::json!({"request_id":format!("{id}/../../other")}),
        ] {
            assert!(request_id_from_proof(&serde_json::to_vec(&rejected).unwrap()).is_none());
        }
        assert!(request_id_from_proof(&vec![b'a'; MAX_PROOF_BYTES + 1]).is_none());
    }

    #[test]
    fn executable_input_requires_canonical_v4_request_id_and_bounded_proof() {
        let id = Uuid::new_v4().to_string();
        let proof = serde_json::json!({
            "schema_revision":1,
            "request_id":id,
            "issuer":"https://issuer.example.org",
            "audience":"https://mcp.example.org/mcp",
            "subject":"human",
            "scope":"site_architect.execute_pure",
            "issued_at_unix_seconds":1900000000i64,
            "expires_at_unix_seconds":1900000030i64,
            "nonce":Uuid::new_v4().to_string(),
            "operation":{"id":"semantic.entity_spans","revision":1},
            "input_json":"{\"section_id\":\"s1\",\"raw_text\":\"EUR\"}",
            "input_sha256_hex":"ab".repeat(32),
            "signature_hex":"cd".repeat(32),
        });
        assert_eq!(
            request_id_from_inline_proof(&serde_json::to_vec(&proof).unwrap()),
            Some(id)
        );
        for bad_id in ["../escape", NIL_REQUEST_ID] {
            let mut invalid = proof.clone();
            invalid["request_id"] = serde_json::json!(bad_id);
            assert!(request_id_from_inline_proof(&serde_json::to_vec(&invalid).unwrap()).is_none());
        }
        assert!(request_id_from_inline_proof(&vec![b'x'; MAX_INLINE_PREVIEW_BYTES + 1]).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn private_ingress_requires_private_intent_directory_without_symlinks() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let directory = env::current_dir()
            .unwrap()
            .join(format!(".ci-site-architect-ingress-{}", Uuid::new_v4()));
        std::fs::create_dir(&directory).unwrap();
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            checked_intent_dir(directory.to_str().unwrap()).unwrap(),
            directory
        );

        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(checked_intent_dir(directory.to_str().unwrap()).is_err());
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).unwrap();

        let symlink_path = directory.with_extension("link");
        symlink(&directory, &symlink_path).unwrap();
        assert!(checked_intent_dir(symlink_path.to_str().unwrap()).is_err());
        std::fs::remove_file(&symlink_path).unwrap();
        std::fs::remove_dir(&directory).unwrap();
    }

    #[tokio::test]
    async fn malformed_http_request_cannot_reach_operator() {
        let state = IngressState {
            intent_dir: PathBuf::from("/nonexistent"),
            start_permit: Arc::new(Semaphore::new(1)),
            status_permit: Arc::new(Semaphore::new(1)),
        };
        for (header_value, body) in [
            ("text/plain", Body::from("hello")),
            (
                "application/json",
                Body::from(vec![b'x'; MAX_PROOF_BYTES + 1]),
            ),
            ("application/json", Body::from("{}")),
        ] {
            let request = Request::builder()
                .method("POST")
                .uri("/v1/one-step")
                .header(header::CONTENT_TYPE, header_value)
                .body(body)
                .unwrap();
            let response = post_admission(State(state.clone()), request).await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        }
        for bad_body in ["{}", "not-json"] {
            let request = Request::builder()
                .method("POST")
                .uri("/v1/one-step/status")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(bad_body))
                .unwrap();
            let response = post_status(State(state.clone()), request).await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        }
        for (content_type, body) in [
            ("text/plain", Body::from("{}")),
            (
                "application/json",
                Body::from(vec![b'x'; MAX_INLINE_PREVIEW_BYTES + 1]),
            ),
        ] {
            let request = Request::builder()
                .method("POST")
                .uri("/v1/one-step/preview")
                .header(header::CONTENT_TYPE, content_type)
                .body(body)
                .unwrap();
            let response = post_preview(State(state.clone()), request).await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        }
        for (content_type, body) in [
            ("text/plain", Body::from("{}")),
            ("application/json", Body::from("{}")),
            (
                "application/json",
                Body::from(vec![b'x'; MAX_INLINE_PREVIEW_BYTES + 1]),
            ),
        ] {
            let request = Request::builder()
                .method("POST")
                .uri("/v1/one-step/execute")
                .header(header::CONTENT_TYPE, content_type)
                .body(body)
                .unwrap();
            let response = post_inline_execution(State(state.clone()), request).await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        }
        let busy_state = IngressState {
            intent_dir: PathBuf::from("/nonexistent"),
            start_permit: Arc::new(Semaphore::new(1)),
            status_permit: Arc::new(Semaphore::new(0)),
        };
        // A long SQL/Temporal status inspection cannot hold the only Start
        // admission permit. Both routes retain fail-closed per-route bounds.
        let start_guard = busy_state.start_permit.clone().try_acquire_owned().unwrap();
        assert!(busy_state.start_permit.try_acquire().is_err());
        drop(start_guard);
        let request_id = Uuid::new_v4();
        let proof = serde_json::json!({
            "schema_revision": 1,
            "request_id": request_id,
            "issuer": "https://issuer.example.org",
            "audience": "https://mcp.example.org/mcp",
            "subject": "a-user",
            "scope": "site_architect.status_one",
            "issued_at_unix_seconds": 1900000000,
            "expires_at_unix_seconds": 1900000030,
            "nonce": Uuid::new_v4(),
            "signature_hex": "11".repeat(32),
        });
        let response = post_status(
            State(busy_state),
            Request::builder()
                .method("POST")
                .uri("/v1/one-step/status")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(serde_json::to_vec(&proof).unwrap()))
                .unwrap(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(
            response.headers()[header::X_CONTENT_TYPE_OPTIONS],
            "nosniff"
        );
    }
}
