//! Read-only, tenant-scoped proof of a native V2 Temporal operation DAG.
//!
//! This operator does not issue root authority, start a Workflow, signal a
//! Child, invoke a provider or claim that an owner's durable external effect
//! was independently verified. Only the exact server History is observed.

use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    path::Path,
};

#[cfg(unix)]
use std::{
    os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
    time::Duration,
};

use anyhow::{bail, ensure, Context, Result};
use dataforseo_contracts::demand::{
    DemandPageRequestV1, DemandResultPageV1, DemandRunPageRequestV1, DemandRunPageStatusV1,
    DemandRunPageV1, KEYWORD_IDEAS_ID, KEYWORD_METRICS_ID,
};
use dataforseo_contracts::demand_wire::{DemandStoredEvidence, DemandTaskRequest};
use operation_protocol::{
    operation_dag_parent_workflow_id_v2, owner_child_workflow_id_v2, owner_content_hash,
    owner_validation_child_workflow_id_v1, ArtifactBinding, ExecutionPlan, ObservedStepOutcome,
    OperationDagMachine, OperationDagReadChildPhaseV2, OperationDagReadChildProgressV1,
    OperationDagReadEffectAttestationV2, OperationDagReadProgressStepV1,
    OperationDagReadProgressV1, OperationDagReadStepV1, OperationDagReadStepV2,
    OperationDagReadTraceV1, OperationDagReadTraceV2, OperationDagRunV6, OperationRef,
    OwnerInvocationV1, OwnerResultV1, OwnerValidationRequestV1, OwnerValidationResultV1,
    TemporalExecutionIdentityV4, DAG_MAX_INPUT_BYTES, DAG_MAX_RESULT_BYTES,
    DAG_READ_MAX_REPLY_BYTES, DAG_READ_PROGRESS_SCHEMA_REVISION_V1,
    DAG_READ_TRACE_SCHEMA_REVISION_V1, DAG_READ_TRACE_SCHEMA_REVISION_V2,
    OPERATION_DAG_PARENT_QUEUE_V2, OPERATION_DAG_PARENT_TYPE_V2,
    OPERATION_DAG_RUN_SCHEMA_REVISION_V6, OWNER_OPERATION_CHILD_TYPE_V1,
    OWNER_VALIDATION_CHILD_TYPE_V1,
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sqlx::{PgPool, Row};
use temporalio_client::Client;
use temporalio_common::protos::temporal::api::common::v1::{Payloads, WorkflowExecution};
use temporalio_common::protos::temporal::api::history::v1::{
    history_event::Attributes, History, StartChildWorkflowExecutionInitiatedEventAttributes,
};
use uuid::Uuid;

#[cfg(unix)]
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    sync::Semaphore,
    time::timeout,
};

use super::operator_dag_governance::{
    read_operator_owned_catalog, read_private_operator_file, validate_local_temporal_endpoint,
};
use super::operator_v4::{fetch_exact_history, first_started_payload};

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RunLocator {
    canonical_run_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    include_progress: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    demand_page: Option<DemandPageRequestV1>,
}

#[derive(Debug, Serialize)]
struct SafeRunInspection {
    operation: &'static str,
    status: &'static str,
    canonical_run_id: Uuid,
    parent_workflow_run_id: String,
    plan_hash: String,
    parent_start_sha256: String,
    step_count: usize,
    owner_result_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    result_blake3: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    trace: Option<OperationDagReadTraceV1>,
    /// Additive per-step server-observed phase and timing. The V1 `trace`
    /// field and its immutable wire shape remain unchanged for old readers.
    #[serde(skip_serializing_if = "Option::is_none")]
    trace_v2: Option<OperationDagReadTraceV2>,
    #[serde(skip_serializing_if = "Option::is_none")]
    progress: Option<OperationDagReadProgressV1>,
    governance_currently_active: bool,
    temporal_history_attestation: &'static str,
    owner_receipt_attestation: &'static str,
    source_authentication: &'static str,
    next_action: &'static str,
    // Returned only by the explicit Demand read request, never in status.
    #[serde(skip)]
    demand_page: Option<DemandRunPageV1>,
}

const OPERATION: &str = "read_operation_dag_run_v2";

// A separately privileged, opt-in *read-only* Unix endpoint is the sole
// transport available to an untrusted local MCP authoring process. The
// operator account retains the private tenant-bound SELECT-only SQL login;
// MCP never receives the database URL, Temporal credentials or raw receipts.
// A dedicated 02710 directory lets an explicitly configured peer group
// traverse a known path, without revealing directory entries. A 0660 socket
// requires group membership, and SO_PEERCRED restricts admission to one exact
// *different* OS user even if that group has several members.
#[cfg(unix)]
const SOCKET_PARENT_MODE: u32 = 0o2710;
#[cfg(unix)]
const SOCKET_MODE: u32 = 0o660;
#[cfg(unix)]
const MAX_SOCKET_REQUEST_BYTES: usize = 256;

#[derive(Serialize)]
struct SafeRunRefusal {
    operation: &'static str,
    status: &'static str,
    code: &'static str,
    next_action: &'static str,
}

fn refusal_diagnostic() -> SafeRunRefusal {
    SafeRunRefusal {
        operation: OPERATION,
        status: "refused",
        code: "run_unavailable_or_untrusted",
        next_action: "Check the tenant-bound read-only role, installed catalog and exact Temporal/SQL run records with the operator.",
    }
}

/// A dedicated, local-only status bridge. There is deliberately no TCP
/// listener, user-supplied tenant, DSN, Workflow Run ID, provider credential,
/// arbitrary file path or write/Start/Signal capability here. A same-UID MCP
/// and operator is refused because it would not isolate operator credentials.
#[cfg(unix)]
pub(super) async fn serve_socket() -> Result<()> {
    ensure!(
        env::var("ALEGRIA_ENABLE_OPERATION_DAG_READ_V2")
            .ok()
            .as_deref()
            == Some("true"),
        "native V2 read-only operator disabled"
    );
    let path = env::var("OPERATION_DAG_READ_V2_SOCKET_PATH")?;
    let socket_path = Path::new(&path);
    ensure!(
        socket_path.is_absolute(),
        "V2 status socket path must be absolute"
    );
    let parent = socket_path
        .parent()
        .context("V2 status socket has no parent")?;
    ensure!(
        socket_path.file_name().is_some()
            && !socket_path.as_os_str().is_empty()
            && path.as_bytes().len() <= 100
            && socket_path.components().all(|component| {
                !matches!(
                    component,
                    std::path::Component::ParentDir | std::path::Component::CurDir
                )
            }),
        "invalid or unbounded V2 status socket path"
    );
    let parent_meta = std::fs::symlink_metadata(parent)?;
    ensure!(
        parent_meta.file_type().is_dir()
            && parent_meta.permissions().mode() & 0o7777 == SOCKET_PARENT_MODE,
        "V2 status socket parent must be a private setgid 02710 directory"
    );
    // No unlink/replacement of an existing socket: a stale or ambiguous
    // endpoint is an operator intervention, never automatic authority.
    ensure!(
        std::fs::symlink_metadata(socket_path)
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound),
        "V2 status socket path already exists or cannot be inspected"
    );
    let client_uid_text = env::var("OPERATION_DAG_READ_V2_ALLOWED_CLIENT_UID")?;
    let allowed_client_uid: u32 = client_uid_text.parse()?;
    ensure!(
        allowed_client_uid > 0
            && allowed_client_uid != parent_meta.uid()
            && client_uid_text == allowed_client_uid.to_string(),
        "V2 status client UID must be a canonical nonroot distinct OS user"
    );
    // Establish that the configured operator can read only its own tenant and
    // that the installed catalog and Temporal destination are trusted BEFORE
    // exposing the socket. Every request rechecks the SQL boundary as well.
    let tenant = env::var("OPERATION_DAG_READ_V2_TENANT_ID")?;
    ensure!(
        !tenant.is_empty() && tenant.trim() == tenant,
        "invalid reader tenant"
    );
    let preflight_pool = read_only_pool(&tenant).await?;
    preflight_pool.close().await;
    let catalog_file = env::var("OPERATION_DAG_READ_V2_TRUSTED_CATALOG_FILE")?;
    let _catalog = read_operator_owned_catalog(Path::new(&catalog_file))?;
    let temporal_url = env::var("OPERATION_DAG_READ_V2_TEMPORAL_URL")?;
    validate_local_temporal_endpoint(&temporal_url)?;
    let namespace = env::var("OPERATION_DAG_READ_V2_TEMPORAL_NAMESPACE")?;
    ensure!(
        !namespace.is_empty() && namespace.trim() == namespace,
        "invalid reader Temporal namespace"
    );
    let listener = UnixListener::bind(socket_path)?;
    std::fs::set_permissions(socket_path, std::fs::Permissions::from_mode(SOCKET_MODE))?;
    let socket_meta = std::fs::symlink_metadata(socket_path)?;
    ensure!(
        socket_meta.file_type().is_socket()
            && socket_meta.permissions().mode() & 0o777 == SOCKET_MODE
            && socket_meta.uid() == parent_meta.uid()
            && socket_meta.gid() == parent_meta.gid()
            && socket_meta.uid() != allowed_client_uid,
        "V2 socket owner/group must match private parent, with distinct authorized MCP UID"
    );
    let permits = std::sync::Arc::new(Semaphore::new(8));
    loop {
        let (mut stream, _) = listener.accept().await?;
        let peer = stream.peer_cred();
        if !peer.is_ok_and(|identity| {
            authorized_client_uid(allowed_client_uid, identity.uid(), socket_meta.uid())
        }) {
            // Do not reveal existence of a run or enumerate allowed UIDs.
            continue;
        }
        let Ok(permit) = permits.clone().try_acquire_owned() else {
            write_socket_diagnostic(&mut stream, &refusal_diagnostic()).await;
            continue;
        };
        tokio::spawn(async move {
            let _permit = permit;
            match timeout(Duration::from_secs(3), read_socket_locator(&mut stream)).await {
                Ok(Ok(locator)) => {
                    match timeout(Duration::from_secs(30), read_verified_run_locator(locator)).await
                    {
                        Ok(Ok(inspection)) => {
                            if let Some(page) = inspection.demand_page {
                                write_socket_diagnostic(&mut stream, &page).await;
                            } else {
                                write_socket_diagnostic(&mut stream, &inspection).await;
                            }
                        }
                        _ => write_socket_diagnostic(&mut stream, &refusal_diagnostic()).await,
                    }
                }
                _ => write_socket_diagnostic(&mut stream, &refusal_diagnostic()).await,
            }
        });
    }
}

#[cfg(unix)]
fn authorized_client_uid(expected_uid: u32, peer_uid: u32, operator_uid: u32) -> bool {
    expected_uid > 0 && expected_uid != operator_uid && peer_uid == expected_uid
}

#[cfg(not(unix))]
pub(super) async fn serve_socket() -> Result<()> {
    bail!("read-only V2 operator socket requires Unix SO_PEERCRED and filesystem ACLs")
}

#[cfg(unix)]
async fn read_socket_locator(stream: &mut UnixStream) -> Result<RunLocator> {
    let mut request = Vec::with_capacity(80);
    let mut chunk = [0_u8; 64];
    loop {
        let count = stream.read(&mut chunk).await?;
        if count == 0 {
            break;
        }
        ensure!(
            request.len().saturating_add(count) <= MAX_SOCKET_REQUEST_BYTES,
            "unbounded V2 status request"
        );
        request.extend_from_slice(&chunk[..count]);
    }
    decode_socket_locator_line(&request)
}

#[cfg(unix)]
fn decode_socket_locator_line(request: &[u8]) -> Result<RunLocator> {
    ensure!(
        request.len() >= 2
            && request.len() <= MAX_SOCKET_REQUEST_BYTES
            && request.last() == Some(&b'\n'),
        "one complete bounded canonical V2 status line required"
    );
    decode_canonical_run_locator(&request[..request.len() - 1])
}

#[cfg(unix)]
async fn write_socket_diagnostic<T: Serialize>(stream: &mut UnixStream, response: &T) {
    let Ok(mut payload) = serde_json::to_vec(&response) else {
        return;
    };
    if payload.len() >= DAG_READ_MAX_REPLY_BYTES {
        return;
    }
    payload.push(b'\n');
    let _ = timeout(Duration::from_secs(3), stream.write_all(&payload)).await;
    let _ = stream.shutdown().await;
}

fn decode_canonical_run_locator(bytes: &[u8]) -> Result<RunLocator> {
    ensure!(
        bytes.len() <= 256,
        "V2 run locator exceeds bounded UUID request"
    );
    let locator: RunLocator = serde_json::from_slice(bytes)?;
    ensure!(
        !locator.canonical_run_id.is_nil() && serde_json::to_vec(&locator)?.as_slice() == bytes,
        "business run locator must be canonical JSON with a nonnil UUID"
    );
    if let Some(demand_page) = locator.demand_page {
        ensure!(
            locator.include_progress.is_none()
                && DemandRunPageRequestV1 {
                    canonical_run_id: locator.canonical_run_id,
                    demand_page,
                }
                .valid(),
            "invalid independent Demand page locator"
        );
    }
    Ok(locator)
}

/// Even a refused lookup must not echo raw Workflow/SQL/provider errors or
/// distinguish a nonexistent run from somebody else's tenant-scoped run.
pub(super) async fn read_from_file(path: &Path) -> Result<()> {
    match read_verified_run(path).await {
        Ok(report) => {
            if let Some(page) = report.demand_page {
                println!("{}", serde_json::to_string(&page)?);
            } else {
                println!("{}", serde_json::to_string(&report)?);
            }
            Ok(())
        }
        Err(_) => {
            println!("{}", serde_json::to_string(&refusal_diagnostic())?);
            bail!("read-only V2 run proof refused; see redacted JSON diagnostic")
        }
    }
}

async fn read_verified_run(path: &Path) -> Result<SafeRunInspection> {
    // File transport has exactly the same opt-in boundary as the socket.
    ensure!(
        env::var("ALEGRIA_ENABLE_OPERATION_DAG_READ_V2")
            .ok()
            .as_deref()
            == Some("true"),
        "native V2 read-only operator disabled"
    );
    let bytes = read_private_operator_file(path, "V2 read-only run locator")?;
    read_verified_run_locator(decode_canonical_run_locator(&bytes)?).await
}

async fn read_verified_run_locator(locator: RunLocator) -> Result<SafeRunInspection> {
    ensure!(
        env::var("ALEGRIA_ENABLE_OPERATION_DAG_READ_V2")
            .ok()
            .as_deref()
            == Some("true"),
        "native V2 read-only operator disabled"
    );
    let tenant = env::var("OPERATION_DAG_READ_V2_TENANT_ID")?;
    ensure!(
        !tenant.is_empty() && tenant.trim() == tenant,
        "reader tenant must be configured"
    );
    let pool = read_only_pool(&tenant).await?;
    // The PostgreSQL LOGIN, not a caller-provided tenant field or mutable
    // session GUC, establishes identity. Missing/cross-tenant RLS rows are
    // deliberately indistinguishable in the public diagnostic.
    let root = sqlx::query(
        "SELECT tenant_id,context_key,plan_hash,parent_workflow_id,
                expires_at,revoked_at
         FROM pipeline.operation_dag_business_runs_v1 WHERE run_id=$1",
    )
    .bind(locator.canonical_run_id)
    .fetch_optional(&pool)
    .await?
    .context("tenant-owned business run not found")?;
    let workflow_id = operation_dag_parent_workflow_id_v2(&locator.canonical_run_id.to_string());
    let context = root.get::<String, _>("context_key");
    let plan_hash = root.get::<String, _>("plan_hash");
    ensure!(
        root.get::<String, _>("tenant_id") == tenant
            && root.get::<String, _>("parent_workflow_id") == workflow_id,
        "business root identity mismatch"
    );
    let governance = sqlx::query(
        "SELECT tenant_id,context_key,plan_hash,parent_workflow_id,
                parent_workflow_run_id,parent_workflow_type,parent_task_queue,
                parent_start_sha256,expires_at,revoked_at
         FROM pipeline.operation_dag_run_governance_v2
         WHERE canonical_run_id=$1 ORDER BY issued_at DESC LIMIT 2",
    )
    .bind(locator.canonical_run_id)
    .fetch_all(&pool)
    .await?;
    ensure!(
        governance.len() == 1,
        "none or ambiguous independent Temporal governance identity"
    );
    let admitted = &governance[0];
    ensure!(
        admitted.get::<String, _>("tenant_id") == tenant
            && admitted.get::<String, _>("context_key") == context
            && admitted.get::<String, _>("plan_hash") == plan_hash
            && admitted.get::<String, _>("parent_workflow_id") == workflow_id
            && admitted.get::<String, _>("parent_workflow_type") == OPERATION_DAG_PARENT_TYPE_V2
            && admitted.get::<String, _>("parent_task_queue") == OPERATION_DAG_PARENT_QUEUE_V2,
        "trusted governance differs from the canonical business root"
    );
    let temporal_run_id = admitted.get::<String, _>("parent_workflow_run_id");
    ensure!(
        Uuid::parse_str(&temporal_run_id)
            .is_ok_and(|id| id.to_string() == temporal_run_id && !id.is_nil()),
        "noncanonical Temporal server Run ID"
    );
    let governance_active = root
        .get::<Option<chrono::DateTime<chrono::Utc>>, _>("revoked_at")
        .is_none()
        && admitted
            .get::<Option<chrono::DateTime<chrono::Utc>>, _>("revoked_at")
            .is_none()
        && root.get::<chrono::DateTime<chrono::Utc>, _>("expires_at") > chrono::Utc::now()
        && admitted.get::<chrono::DateTime<chrono::Utc>, _>("expires_at") > chrono::Utc::now();

    let temporal_url = env::var("OPERATION_DAG_READ_V2_TEMPORAL_URL")?;
    validate_local_temporal_endpoint(&temporal_url)?;
    let namespace = env::var("OPERATION_DAG_READ_V2_TEMPORAL_NAMESPACE")?;
    ensure!(
        !namespace.is_empty() && namespace.trim() == namespace,
        "reader Temporal namespace invalid"
    );
    let catalog_path = env::var("OPERATION_DAG_READ_V2_TRUSTED_CATALOG_FILE")?;
    let catalog = read_operator_owned_catalog(Path::new(&catalog_path))?;
    let client = crate::connect_client(
        &temporal_url,
        format!("alegria-v2-read-only-{}", std::process::id()),
        &namespace,
    )
    .await?;
    let history = fetch_exact_history(&client, &namespace, &workflow_id, &temporal_run_id).await?;
    let start = first_started_payload(
        &history,
        OPERATION_DAG_PARENT_TYPE_V2,
        OPERATION_DAG_PARENT_QUEUE_V2,
    )?;
    ensure!(
        !start.is_empty() && start.len() <= DAG_MAX_INPUT_BYTES,
        "unbounded native V2 parent Start input"
    );
    let start_sha256: String =
        sqlx::query_scalar("SELECT encode(public.digest($1::bytea,'sha256'),'hex')")
            .bind(&start)
            .fetch_one(&pool)
            .await?;
    ensure!(
        start_sha256 == admitted.get::<String, _>("parent_start_sha256"),
        "server Start bytes differ from independently issued SQL governance"
    );
    let run: OperationDagRunV6 = serde_json::from_slice(&start)?;
    ensure!(
        run.schema_revision == OPERATION_DAG_RUN_SCHEMA_REVISION_V6
            && serde_json::to_vec(&run)? == start
            && run.plan.scope.run_id == locator.canonical_run_id.to_string()
            && run.plan.scope.tenant_id == tenant
            && run.plan.hash.as_str() == plan_hash,
        "server Start is not the exact canonical V2 run"
    );
    let step_count = run.plan.nodes.len();
    ensure!(
        step_count != 1 || history.events.len() <= 1_000,
        "one-step server History is too large"
    );
    let plan = run.plan.clone();
    let machine = OperationDagMachine::new_v2_with_owner_validation(&workflow_id, run, catalog)?;
    let (status, receipt_bytes, temporal_proof, next_action) = classify_server_result(&history)?;
    let reader = DagHistoryReader {
        client: &client,
        namespace: &namespace,
        history: &history,
        parent: TemporalExecutionIdentityV4 {
            workflow_id,
            run_id: temporal_run_id.clone(),
        },
    };
    if locator.demand_page.is_some() {
        ensure!(
            step_count == 1
                && receipt_bytes.is_some()
                && plan.nodes[0].operation.revision == 1
                && matches!(
                    plan.nodes[0].operation.id.as_str(),
                    KEYWORD_IDEAS_ID | KEYWORD_METRICS_ID
                ),
            "Demand page requires an exact completed independent Demand operation"
        );
    }
    let mut verified_demand_page = None;
    let (trace, trace_v2, progress) = if let Some(bytes) = receipt_bytes {
        let (trace, trace_v2, page) = reader
            .attest_completed_dag(
                machine,
                &plan,
                bytes,
                locator.demand_page.map(|page| (page, &pool)),
            )
            .await?;
        if let Some(page) = page {
            let response = DemandRunPageV1 {
                status: DemandRunPageStatusV1::VerifiedDemandPage,
                canonical_run_id: locator.canonical_run_id,
                parent_workflow_run_id: Uuid::parse_str(&temporal_run_id)?,
                page,
            };
            ensure!(
                response.matches_request(&DemandRunPageRequestV1 {
                    canonical_run_id: locator.canonical_run_id,
                    demand_page: locator.demand_page.context("unexpected Demand page")?,
                }) && serde_json::to_vec(&response)?.len() < DAG_READ_MAX_REPLY_BYTES,
                "Demand page exceeds the existing bounded response or identity differs; use a smaller page"
            );
            verified_demand_page = Some(response);
        }
        ensure!(
            trace_v2.has_valid_shape(step_count),
            "invalid V2 observed per-step trace"
        );
        if step_count > 1 {
            ensure!(trace.has_valid_shape(step_count), "invalid V2 trace shape");
            (Some(trace), Some(trace_v2), None)
        } else {
            // A single independently authorized action needs the same
            // diagnostic phase/timing as a multi-step DAG, without changing
            // the original V1 read response that omitted one-step traces.
            (None, Some(trace_v2), None)
        }
    } else if locator.include_progress == Some(true) {
        let progress = reader.observe_progress(machine).ok();
        (None, None, progress)
    } else {
        (None, None, None)
    };
    let owner_result_count = if receipt_bytes.is_some() {
        step_count
    } else {
        0
    };
    let mut inspection = SafeRunInspection {
        operation: OPERATION,
        status,
        canonical_run_id: locator.canonical_run_id,
        parent_workflow_run_id: temporal_run_id,
        plan_hash,
        parent_start_sha256: start_sha256,
        step_count,
        owner_result_count,
        result_blake3: receipt_bytes.map(owner_content_hash),
        trace,
        trace_v2,
        progress,
        governance_currently_active: governance_active,
        temporal_history_attestation: temporal_proof,
        owner_receipt_attestation: "not_independently_verified",
        source_authentication: "not_independently_attested",
        next_action,
        demand_page: verified_demand_page,
    };
    // The V2 extension is best-effort *diagnostics*, never authorization.
    // Preserve the old verified V1 reply when both views together exceed the
    // existing 64-KiB socket/file budget; never truncate a JSON envelope.
    if serde_json::to_vec(&inspection)?.len() >= DAG_READ_MAX_REPLY_BYTES {
        inspection.trace_v2 = None;
        inspection.progress = None;
    }
    ensure!(
        serde_json::to_vec(&inspection)?.len() < DAG_READ_MAX_REPLY_BYTES,
        "verified native V2 status exceeds existing reply budget"
    );
    Ok(inspection)
}

/// An internal, independently authenticated read for a previously scoped
/// one-use request. The request_id -> canonical run identity and exact
/// operation/plan must have come from the tenant/principal-scoped SQL grant,
/// never from the remote MCP caller. This does not expose a new listener or
/// promote a Temporal Child completion into provider/receipt attestation.
pub(super) struct ObservedGrantedOneStepProof {
    pub parent_workflow_run_id: String,
    pub parent_start_sha256: String,
    pub outcome: Option<ObservedStepOutcome>,
}

pub(super) async fn observed_granted_one_step(
    canonical_run_id: Uuid,
    expected_plan_hash: &str,
    expected_operation: &OperationRef,
) -> Result<ObservedGrantedOneStepProof> {
    let report = read_verified_run_locator(RunLocator {
        canonical_run_id,
        include_progress: Some(true),
        demand_page: None,
    })
    .await?;
    let outcome = project_granted_one_step(&report, expected_plan_hash, expected_operation)?;
    Ok(ObservedGrantedOneStepProof {
        parent_workflow_run_id: report.parent_workflow_run_id,
        parent_start_sha256: report.parent_start_sha256,
        outcome,
    })
}

fn project_granted_one_step(
    report: &SafeRunInspection,
    expected_plan_hash: &str,
    expected_operation: &OperationRef,
) -> Result<Option<ObservedStepOutcome>> {
    ensure!(
        report.step_count == 1
            && report.plan_hash == expected_plan_hash
            && expected_operation.revision > 0,
        "grant and independently attested Temporal one-step plan differ"
    );
    let outcome = if let Some(trace) = &report.trace_v2 {
        ensure!(trace.has_valid_shape(1), "invalid completed one-step trace");
        trace.steps.first().map(|step| step.observed_outcome())
    } else if let Some(progress) = &report.progress {
        ensure!(progress.has_valid_shape(1), "invalid one-step progress");
        progress.steps.first().map(|step| step.observed_outcome())
    } else {
        None
    };
    if let Some(observed) = &outcome {
        ensure!(
            &observed.operation == expected_operation,
            "observed one-step operation differs from independently issued grant"
        );
    }
    Ok(outcome)
}

fn classify_server_result(
    history: &History,
) -> Result<(&'static str, Option<&[u8]>, &'static str, &'static str)> {
    let mut terminal = history.events.iter().filter_map(|event| {
        let status = match event.attributes.as_ref()? {
            Attributes::WorkflowExecutionCompletedEventAttributes(_) => {
                "temporal_completed_owner_unverified"
            }
            Attributes::WorkflowExecutionFailedEventAttributes(_) => "temporal_failed",
            Attributes::WorkflowExecutionCanceledEventAttributes(_) => "temporal_canceled",
            Attributes::WorkflowExecutionTimedOutEventAttributes(_) => "temporal_timed_out",
            Attributes::WorkflowExecutionTerminatedEventAttributes(_) => "temporal_terminated",
            Attributes::WorkflowExecutionContinuedAsNewEventAttributes(_) => {
                "temporal_continued_as_new"
            }
            _ => return None,
        };
        Some((event, status))
    });
    let Some((event, status)) = terminal.next() else {
        return Ok((
            "temporal_running",
            None,
            "exact_server_parent_start_only",
            "Wait for the native Temporal Workflow to finish, then read this same business run again.",
        ));
    };
    ensure!(
        terminal.next().is_none()
            && history
                .events
                .last()
                .is_some_and(|last| last.event_id == event.event_id),
        "contradictory native V2 terminal events"
    );
    if let Some(Attributes::WorkflowExecutionCompletedEventAttributes(done)) = &event.attributes {
        return Ok((
            status,
            Some(only_payload(done.result.as_ref(), DAG_MAX_RESULT_BYTES)?),
            "exact_server_parent_validation_and_effect_child_histories",
            "Ask the installed owner for an independently attested durable provider receipt before treating outputs as research evidence.",
        ));
    }
    Ok((
        status,
        None,
        "exact_server_parent_start_and_terminal_event",
        "Inspect the server-side terminal step without exposing raw Activity or provider errors to this reader.",
    ))
}

fn only_payload(payloads: Option<&Payloads>, limit: usize) -> Result<&[u8]> {
    let payloads = &payloads
        .context("Temporal history payload absent")?
        .payloads;
    ensure!(
        payloads.len() == 1 && !payloads[0].data.is_empty() && payloads[0].data.len() <= limit,
        "Temporal History must carry one bounded typed payload"
    );
    Ok(&payloads[0].data)
}

fn only_parent_event<'a, T>(
    history: &'a History,
    select: impl Fn(&'a Attributes) -> Option<&'a T>,
) -> Result<(i64, &'a T)> {
    let mut matches = history
        .events
        .iter()
        .filter_map(|event| Some((event.event_id, select(event.attributes.as_ref()?)?)));
    let matched = matches
        .next()
        .context("expected parent Child event absent")?;
    ensure!(matches.next().is_none(), "ambiguous parent Child event");
    Ok(matched)
}

fn checked_child_input<'a>(
    initiated: &'a StartChildWorkflowExecutionInitiatedEventAttributes,
    workflow_type: &str,
    queue: &str,
    request: &impl Serialize,
) -> Result<&'a [u8]> {
    let input = only_payload(initiated.input.as_ref(), DAG_MAX_INPUT_BYTES)?;
    ensure!(
        initiated
            .workflow_type
            .as_ref()
            .map(|kind| kind.name.as_str())
            == Some(workflow_type)
            && initiated.task_queue.as_ref().map(|q| q.name.as_str()) == Some(queue)
            && serde_json::to_vec(request)?.as_slice() == input,
        "Child invocation differs from the reconstructed DAG dispatch"
    );
    Ok(input)
}

use OperationDagReadChildProgressV1 as ChildProgress;

struct ObservedChild<'a> {
    progress: ChildProgress,
    initiated: Option<(i64, &'a [u8])>,
    started: Option<(i64, &'a WorkflowExecution)>,
    result: Option<&'a [u8]>,
}

/// A server ChildCompleted event does not imply a positive owner decision.
/// Preserve its actual event ID, but never expose untrusted response bytes.
fn observed_validation_result(
    event_id: i64,
    bytes: &[u8],
    request: &OwnerValidationRequestV1,
) -> (ChildProgress, Option<OwnerValidationResultV1>) {
    match serde_json::from_slice::<OwnerValidationResultV1>(bytes) {
        Ok(result) if result.verify_binding(request).is_ok() => {
            if result.accepted {
                (ChildProgress::Completed { event_id }, Some(result))
            } else {
                (ChildProgress::Rejected { event_id }, None)
            }
        }
        _ => (ChildProgress::InvalidResult { event_id }, None),
    }
}

/// Match only canonical dispatches. Keep server event IDs and a closed phase
/// enum in the report, never the owner's failure text or payloads.
fn observed_child<'a>(
    history: &'a History,
    workflow_id: &str,
    workflow_type: &str,
    queue: &str,
    request: &impl Serialize,
) -> Result<ObservedChild<'a>> {
    let mut initiations =
        history
            .events
            .iter()
            .filter_map(|event| match event.attributes.as_ref()? {
                Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(attributes)
                    if attributes.workflow_id == workflow_id =>
                {
                    Some((event.event_id, attributes))
                }
                _ => None,
            });
    let Some((initiated_id, initiated)) = initiations.next() else {
        return Ok(ObservedChild {
            progress: ChildProgress::NotObserved,
            initiated: None,
            started: None,
            result: None,
        });
    };
    ensure!(
        initiated_id > 0 && initiations.next().is_none(),
        "ambiguous Child initiation"
    );
    let input = checked_child_input(initiated, workflow_type, queue, request)?;

    let mut progress = ChildProgress::Initiated {
        event_id: initiated_id,
    };
    let mut started = None;
    let mut result = None;
    for event in &history.events {
        let event_id = event.event_id;
        let Some(attributes) = event.attributes.as_ref() else {
            continue;
        };
        match attributes {
            Attributes::ChildWorkflowExecutionStartedEventAttributes(a)
                if a.initiated_event_id == initiated_id =>
            {
                let execution = a
                    .workflow_execution
                    .as_ref()
                    .context("Child identity missing")?;
                let run_id = Uuid::parse_str(&execution.run_id)?;
                ensure!(
                    progress
                        == (ChildProgress::Initiated {
                            event_id: initiated_id
                        })
                        && event_id > initiated_id
                        && execution.workflow_id == workflow_id
                        && !run_id.is_nil()
                        && run_id.to_string() == execution.run_id
                        && a.workflow_type.as_ref().map(|kind| kind.name.as_str())
                            == Some(workflow_type),
                    "invalid Child Started event"
                );
                started = Some((event_id, execution));
                progress = ChildProgress::Running { event_id };
                continue;
            }
            Attributes::StartChildWorkflowExecutionFailedEventAttributes(a)
                if a.initiated_event_id == initiated_id =>
            {
                ensure!(
                    progress
                        == (ChildProgress::Initiated {
                            event_id: initiated_id
                        })
                        && event_id > initiated_id,
                    "invalid Child start failure"
                );
                progress = ChildProgress::StartFailed { event_id };
                continue;
            }
            _ => {}
        }
        let (start_id, execution, phase, payload) = match attributes {
            Attributes::ChildWorkflowExecutionCompletedEventAttributes(a)
                if a.initiated_event_id == initiated_id =>
            {
                (
                    a.started_event_id,
                    a.workflow_execution.as_ref(),
                    ChildProgress::Completed { event_id },
                    a.result.as_ref(),
                )
            }
            Attributes::ChildWorkflowExecutionFailedEventAttributes(a)
                if a.initiated_event_id == initiated_id =>
            {
                (
                    a.started_event_id,
                    a.workflow_execution.as_ref(),
                    ChildProgress::Failed { event_id },
                    None,
                )
            }
            Attributes::ChildWorkflowExecutionCanceledEventAttributes(a)
                if a.initiated_event_id == initiated_id =>
            {
                (
                    a.started_event_id,
                    a.workflow_execution.as_ref(),
                    ChildProgress::Canceled { event_id },
                    None,
                )
            }
            Attributes::ChildWorkflowExecutionTimedOutEventAttributes(a)
                if a.initiated_event_id == initiated_id =>
            {
                (
                    a.started_event_id,
                    a.workflow_execution.as_ref(),
                    ChildProgress::TimedOut { event_id },
                    None,
                )
            }
            Attributes::ChildWorkflowExecutionTerminatedEventAttributes(a)
                if a.initiated_event_id == initiated_id =>
            {
                (
                    a.started_event_id,
                    a.workflow_execution.as_ref(),
                    ChildProgress::Terminated { event_id },
                    None,
                )
            }
            _ => continue,
        };
        ensure!(
            progress == (ChildProgress::Running { event_id: start_id })
                && event_id > start_id
                && started
                    .is_some_and(|(id, identity)| start_id == id && execution == Some(identity)),
            "Child terminal event does not match its start"
        );
        progress = phase;
        if matches!(phase, ChildProgress::Completed { .. }) {
            result = Some(only_payload(payload, DAG_MAX_RESULT_BYTES)?);
        }
    }
    Ok(ObservedChild {
        progress,
        initiated: Some((initiated_id, input)),
        started,
        result,
    })
}

/// Observed only from the already authenticated server parent History.
/// Missing timestamps never become inferred durations. Malformed time fields
/// or non-monotonic completed events fail closed instead of normalizing them.
fn observed_child_window_millis(
    history: &History,
    started_id: i64,
    completed_id: i64,
) -> Result<Option<(i64, i64, u64)>> {
    fn unix_millis(history: &History, event_id: i64) -> Result<Option<i64>> {
        let event = history
            .events
            .iter()
            .find(|event| event.event_id == event_id)
            .context("independently matched parent Child event missing")?;
        let Some(timestamp) = event.event_time.as_ref() else {
            return Ok(None);
        };
        ensure!(
            timestamp.seconds >= 0 && (0..1_000_000_000).contains(&timestamp.nanos),
            "server Child event timestamp is invalid"
        );
        let millis = timestamp
            .seconds
            .checked_mul(1000)
            .and_then(|millis| millis.checked_add(i64::from(timestamp.nanos / 1_000_000)))
            .context("server Child timestamp overflow")?;
        Ok(Some(millis))
    }
    match (
        unix_millis(history, started_id)?,
        unix_millis(history, completed_id)?,
    ) {
        (Some(start), Some(end)) => {
            ensure!(end >= start, "nonmonotonic server Child completion time");
            Ok(Some((start, end, u64::try_from(end - start)?)))
        }
        _ => Ok(None),
    }
}

struct CompletedChild<T> {
    result: T,
    run_id: Uuid,
    initiated_at: i64,
    completed_at: i64,
    observed_window_millis: Option<(i64, i64, u64)>,
}

struct DagHistoryReader<'a> {
    client: &'a Client,
    namespace: &'a str,
    history: &'a History,
    parent: TemporalExecutionIdentityV4,
}

impl DagHistoryReader<'_> {
    fn observe_progress(
        &self,
        mut machine: OperationDagMachine,
    ) -> Result<OperationDagReadProgressV1> {
        let validations = machine.v2_owner_validation_requests(self.parent.clone())?;
        let mut steps = Vec::with_capacity(validations.len());
        let mut indices = BTreeMap::new();
        let mut results = Vec::with_capacity(validations.len());
        let mut completed_through = 0;
        for (route, request) in validations {
            let child = observed_child(
                self.history,
                &owner_validation_child_workflow_id_v1(
                    &self.parent,
                    &request.plan_hash,
                    &request.instance,
                ),
                OWNER_VALIDATION_CHILD_TYPE_V1,
                &route.task_queue,
                &request,
            )?;
            let validation = if let (ChildProgress::Completed { event_id }, Some(bytes)) =
                (child.progress, child.result)
            {
                let (progress, result) = observed_validation_result(event_id, bytes, &request);
                if let Some(result) = result {
                    completed_through = completed_through.max(event_id);
                    results.push(result);
                }
                progress
            } else {
                child.progress
            };
            indices.insert(request.instance.clone(), steps.len());
            steps.push(OperationDagReadProgressStepV1 {
                instance: request.instance,
                operation: request.operation,
                validation,
                execution: ChildProgress::NotObserved,
            });
        }

        if results.len() == steps.len() {
            machine.complete_v2_owner_validation(self.parent.clone(), &results)?;
            'waves: while machine.next_instance().is_some() {
                let wave = machine.next_independent_owner_invocations(self.parent.clone())?;
                ensure!(!wave.is_empty(), "validated DAG has no ready Child");
                let mut results = Vec::with_capacity(wave.len());
                let wave_len = wave.len();
                let mut wave_completed_through = completed_through;
                for (route, invocation) in wave {
                    let dispatch = &invocation.checked_dispatch;
                    let child = observed_child(
                        self.history,
                        &owner_child_workflow_id_v2(&dispatch.execution_key),
                        &route.workflow_type,
                        &route.task_queue,
                        &invocation,
                    )?;
                    ensure!(
                        child.initiated.is_none_or(|(id, _)| id > completed_through),
                        "owner Child initiated before validation or dependencies completed"
                    );
                    steps[indices[&dispatch.instance]].execution = child.progress;
                    if let (ChildProgress::Completed { event_id }, Some(bytes)) =
                        (child.progress, child.result)
                    {
                        let index = indices[&dispatch.instance];
                        match serde_json::from_slice::<OwnerResultV1>(bytes) {
                            Ok(result) => {
                                wave_completed_through = wave_completed_through.max(event_id);
                                results.push((index, event_id, result));
                            }
                            Err(_) => {
                                steps[index].execution = ChildProgress::InvalidResult { event_id };
                            }
                        }
                    }
                }
                if results.len() != wave_len {
                    break;
                }
                for (index, event_id, result) in results {
                    if machine.advance_owner_result(result).is_err() {
                        steps[index].execution = ChildProgress::InvalidResult { event_id };
                        break 'waves;
                    }
                }
                completed_through = wave_completed_through;
            }
        }
        let report = OperationDagReadProgressV1 {
            schema_revision: DAG_READ_PROGRESS_SCHEMA_REVISION_V1,
            steps,
        };
        let observed_initiations = report
            .steps
            .iter()
            .flat_map(|step| [step.validation, step.execution])
            .filter_map(ChildProgress::event_id)
            .count();
        let actual_initiations = self
            .history
            .events
            .iter()
            .filter(|event| {
                matches!(
                    event.attributes.as_ref(),
                    Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(_))
                )
            })
            .count();
        ensure!(
            report.has_valid_shape(report.steps.len())
                && observed_initiations == actual_initiations,
            "could not match parent Child progress to the exact DAG"
        );
        Ok(report)
    }

    async fn completed_child<T: DeserializeOwned + Serialize>(
        &self,
        workflow_id: &str,
        workflow_type: &str,
        queue: &str,
        request: &impl Serialize,
    ) -> Result<CompletedChild<T>> {
        let ObservedChild {
            progress:
                ChildProgress::Completed {
                    event_id: completed_at,
                },
            initiated: Some((initiated_at, input)),
            started: Some((started_at, execution)),
            result: Some(parent_result),
        } = observed_child(self.history, workflow_id, workflow_type, queue, request)?
        else {
            bail!("expected completed Child in parent History");
        };
        let run_id = Uuid::parse_str(&execution.run_id)?;
        let history =
            fetch_exact_history(self.client, self.namespace, workflow_id, &execution.run_id)
                .await?;
        ensure!(
            history.events.len() <= 1_000,
            "Child History exceeds event budget"
        );
        ensure!(
            first_started_payload(&history, workflow_type, queue)? == input,
            "Child server Start differs from the parent ChildInitiated bytes"
        );
        let Some(Attributes::WorkflowExecutionStartedEventAttributes(own_start)) = history
            .events
            .first()
            .and_then(|event| event.attributes.as_ref())
        else {
            bail!("Child own History lacks Start");
        };
        let parent = own_start
            .parent_workflow_execution
            .as_ref()
            .context("Child own parent identity absent")?;
        ensure!(
            parent.workflow_id == self.parent.workflow_id
                && parent.run_id == self.parent.run_id
                && own_start.parent_initiated_event_id == initiated_at,
            "Child reciprocal server parent identity mismatches"
        );
        let (own_completed_at, own_completed) =
            only_parent_event(&history, |attributes| match attributes {
                Attributes::WorkflowExecutionCompletedEventAttributes(event) => Some(event),
                _ => None,
            })?;
        let own_result = only_payload(own_completed.result.as_ref(), DAG_MAX_RESULT_BYTES)?;
        ensure!(
            history
                .events
                .last()
                .is_some_and(|event| event.event_id == own_completed_at)
                && own_result == parent_result,
            "Child completed bytes differ across genuine server Histories"
        );
        let result: T = serde_json::from_slice(own_result)?;
        ensure!(
            serde_json::to_vec(&result)?.as_slice() == own_result,
            "noncanonical Child result"
        );
        Ok(CompletedChild {
            result,
            run_id,
            initiated_at,
            completed_at,
            observed_window_millis: observed_child_window_millis(
                self.history,
                started_at,
                completed_at,
            )?,
        })
    }

    async fn attest_completed_dag(
        &self,
        mut machine: OperationDagMachine,
        plan: &ExecutionPlan,
        receipt_bytes: &[u8],
        demand_page: Option<(DemandPageRequestV1, &PgPool)>,
    ) -> Result<(
        OperationDagReadTraceV1,
        OperationDagReadTraceV2,
        Option<DemandResultPageV1>,
    )> {
        let initiated_count = self
            .history
            .events
            .iter()
            .filter(|event| {
                matches!(
                    event.attributes.as_ref(),
                    Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(_))
                )
            })
            .count();
        ensure!(
            initiated_count == 2 * plan.nodes.len(),
            "unexpected V2 Child count"
        );

        let validations = machine.v2_owner_validation_requests(self.parent.clone())?;
        let mut validation_results = Vec::with_capacity(validations.len());
        let mut completed_through = 0;
        for (route, request) in validations {
            ensure!(
                route.workflow_type == OWNER_OPERATION_CHILD_TYPE_V1,
                "untrusted owner Child Workflow Type"
            );
            let workflow_id = owner_validation_child_workflow_id_v1(
                &self.parent,
                &request.plan_hash,
                &request.instance,
            );
            let child = self
                .completed_child::<OwnerValidationResultV1>(
                    &workflow_id,
                    OWNER_VALIDATION_CHILD_TYPE_V1,
                    &route.task_queue,
                    &request,
                )
                .await?;
            completed_through = completed_through.max(child.completed_at);
            validation_results.push(child.result);
        }
        machine.complete_v2_owner_validation(self.parent.clone(), &validation_results)?;

        let nodes: BTreeMap<_, _> = plan
            .nodes
            .iter()
            .map(|node| (&node.instance, node))
            .collect();
        let mut indices = BTreeMap::new();
        let mut steps = Vec::with_capacity(plan.nodes.len());
        let mut steps_v2 = Vec::with_capacity(plan.nodes.len());
        let mut attested_demand = None;
        while machine.next_instance().is_some() {
            let wave = machine.next_independent_owner_invocations(self.parent.clone())?;
            ensure!(!wave.is_empty(), "V2 DAG has no ready Child");
            let previous_wave = completed_through;
            for (route, invocation) in wave {
                let dispatch = &invocation.checked_dispatch;
                let workflow_id = owner_child_workflow_id_v2(&dispatch.execution_key);
                let child = self
                    .completed_child::<OwnerResultV1>(
                        &workflow_id,
                        &route.workflow_type,
                        &route.task_queue,
                        &invocation,
                    )
                    .await?;
                ensure!(
                    child.initiated_at > previous_wave,
                    "owner Child started before its validation or dependencies completed"
                );
                completed_through = completed_through.max(child.completed_at);

                let node = nodes[&dispatch.instance];
                let input_steps = node
                    .inputs
                    .values()
                    .filter_map(|binding| match binding {
                        ArtifactBinding::Produced { producer, .. } => Some(indices[producer]),
                        ArtifactBinding::External { .. } => None,
                    })
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect();
                let receipt_blake3 = owner_content_hash(&child.result.receipt_bytes);
                let observed_window = child.observed_window_millis;
                if demand_page.is_some() {
                    ensure!(
                        attested_demand.is_none(),
                        "Demand read requires exactly one owner result"
                    );
                    attested_demand = Some((invocation.clone(), child.result.clone()));
                }
                machine.advance_owner_result(child.result)?;
                indices.insert(dispatch.instance.clone(), steps.len());
                let step = OperationDagReadStepV1 {
                    operation: node.operation.clone(),
                    input_steps,
                    child_workflow_id: workflow_id,
                    child_run_id: child.run_id,
                    receipt_blake3,
                };
                steps_v2.push(OperationDagReadStepV2 {
                    operation: step.operation.clone(),
                    input_steps: step.input_steps.clone(),
                    child_workflow_id: step.child_workflow_id.clone(),
                    child_run_id: step.child_run_id,
                    receipt_blake3: step.receipt_blake3.clone(),
                    child_phase: OperationDagReadChildPhaseV2::ServerCompletedOwnerUnverified,
                    observed_started_unix_millis: observed_window.map(|(started, _, _)| started),
                    observed_completed_unix_millis: observed_window
                        .map(|(_, completed, _)| completed),
                    observed_duration_millis: observed_window.map(|(_, _, duration)| duration),
                });
                steps.push(step);
            }
        }
        // Reconstruct the entire typed receipt using the same reducer as the
        // parent. Comparing exact bytes also ties External and Produced
        // artifacts to independently fetched workflow events.
        ensure!(
            serde_json::to_vec(&machine.finish()?)?.as_slice() == receipt_bytes,
            "parent completion differs from the reconstructed DAG receipt"
        );
        let page = if let Some((page, pool)) = demand_page {
            let (invocation, result) =
                attested_demand.context("independent Demand owner result absent")?;
            Some(read_attested_demand_page(pool, &invocation, &result, page).await?)
        } else {
            None
        };
        Ok((
            OperationDagReadTraceV1 {
                schema_revision: DAG_READ_TRACE_SCHEMA_REVISION_V1,
                steps,
            },
            OperationDagReadTraceV2 {
                schema_revision: DAG_READ_TRACE_SCHEMA_REVISION_V2,
                effect_receipt_attestation:
                    OperationDagReadEffectAttestationV2::NotIndependentlyVerified,
                steps: steps_v2,
            },
            page,
        ))
    }
}

/// No paid worker secret or mutation privilege is needed here. The existing
/// exact function-only evidence boundary checks tenant and immutable bytes;
/// the separately authenticated reader has only its explicit EXECUTE grant.
async fn read_attested_demand_page(
    pool: &PgPool,
    invocation: &OwnerInvocationV1,
    child_result: &OwnerResultV1,
    page: DemandPageRequestV1,
) -> Result<DemandResultPageV1> {
    let allowed: bool = sqlx::query_scalar(
        "SELECT has_function_privilege(session_user,
            'pipeline.read_dataforseo_paid_evidence_v2(uuid,bytea,text)','EXECUTE')
         AND NOT EXISTS (
            SELECT 1 FROM pg_proc p JOIN pg_namespace n ON n.oid=p.pronamespace
            WHERE n.nspname='pipeline'
              AND p.proname IN ('begin_dataforseo_paid_owner_v2',
                  'record_dataforseo_paid_task_v2','confirm_dataforseo_paid_owner_v2',
                  'begin_dataforseo_owner_v1','record_stub_dataforseo_task_v1',
                  'confirm_dataforseo_owner_v1')
              AND has_function_privilege(session_user,p.oid,'EXECUTE')
         )",
    )
    .fetch_one(pool)
    .await?;
    ensure!(
        allowed,
        "Demand reader lacks isolated read-only evidence capability"
    );
    let request = DemandTaskRequest::from_invocation(invocation)?;
    let dispatch = &invocation.checked_dispatch.execution_key;
    let archive = request.archive_from_owner_result(dispatch, child_result)?;
    type EvidenceRow = (
        String,
        Vec<u8>,
        i64,
        Option<Vec<u8>>,
        Option<Vec<u8>>,
        Option<Vec<u8>>,
        Option<i64>,
    );
    let (task, post, post_cost, raw, output, receipt, actual_cost): EvidenceRow =
        sqlx::query_as("SELECT * FROM pipeline.read_dataforseo_paid_evidence_v2($1,$2,$3)")
            .bind(archive.admission_id)
            .bind(&invocation.command_bytes)
            .bind(dispatch)
            .fetch_one(pool)
            .await?;
    ensure!(
        receipt.as_deref() == Some(serde_json::to_vec(child_result)?.as_slice()),
        "Demand SQL receipt differs from exact server Child result"
    );
    Ok(request.verify_stored_page(
        &archive,
        page,
        DemandStoredEvidence {
            task_id: &task,
            post_raw: &post,
            post_cost,
            result_raw: raw.as_deref(),
            output_bytes: output.as_deref(),
            receipt_bytes: receipt.as_deref(),
            actual_cost,
        },
    )?)
}

async fn read_only_pool(expected_tenant: &str) -> Result<PgPool> {
    tenant_read_only_pool(
        expected_tenant,
        "OPERATION_DAG_READ_V2_DATABASE_URL_FILE",
        true,
    )
    .await
}

/// Identical fail-closed SQL principal check for the start preflight's own
/// SELECT-only tenant role. A starter need not read the governance table
/// because its own job is to prove a preexisting business root before Start;
/// it must never possess issuer INSERT/revocation permissions.
pub(super) async fn tenant_read_only_pool(
    expected_tenant: &str,
    dsn_file_env: &str,
    require_governance_read: bool,
) -> Result<PgPool> {
    let path = env::var(dsn_file_env)
        .context("read-only V2 operator requires private SQL credential file")?;
    let bytes = read_private_operator_file(Path::new(&path), "V2 read-only database DSN")?;
    let dsn = String::from_utf8(bytes)?;
    let dsn = dsn.trim_end_matches(|character| character == '\r' || character == '\n');
    ensure!(!dsn.is_empty() && dsn.trim() == dsn, "invalid reader DSN");
    let pool = PgPool::connect(dsn).await?;
    let role = sqlx::query(
        "SELECT current_user::text effective,session_user::text login,
                r.rolcanlogin login_enabled,r.rolinherit inherits_roles,
                r.rolsuper privileged,r.rolbypassrls bypass,
                r.rolcreaterole role_admin,r.rolcreatedb db_admin,
                r.rolreplication replication,
                has_table_privilege(session_user,
                    'pipeline.operation_dag_business_runs_v1','SELECT') can_read_root,
                has_table_privilege(session_user,
                    'pipeline.operation_dag_run_governance_v2','SELECT') can_read_governance
         FROM pg_catalog.pg_roles r WHERE r.rolname=current_user",
    )
    .fetch_one(&pool)
    .await?;
    ensure!(
        role.get::<String, _>("effective") == role.get::<String, _>("login")
            && role.get::<bool, _>("login_enabled")
            && !role.get::<bool, _>("inherits_roles")
            && !role.get::<bool, _>("privileged")
            && !role.get::<bool, _>("bypass")
            && !role.get::<bool, _>("role_admin")
            && !role.get::<bool, _>("db_admin")
            && !role.get::<bool, _>("replication")
            && role.get::<bool, _>("can_read_root")
            && role.get::<bool, _>("can_read_governance") == require_governance_read,
        "V2 reader is not a distinct nonprivileged SELECT-only tenant LOGIN"
    );
    let member_of_other_role: Option<String> = sqlx::query_scalar(
        "SELECT inherited.rolname::text
         FROM pg_catalog.pg_auth_members membership
         JOIN pg_catalog.pg_roles inherited ON inherited.oid=membership.roleid
         WHERE membership.member=(SELECT oid FROM pg_catalog.pg_roles
                                  WHERE rolname=session_user)
         LIMIT 1",
    )
    .fetch_optional(&pool)
    .await?;
    ensure!(
        member_of_other_role.is_none(),
        "V2 reader must not inherit or SET ROLE into another SQL principal"
    );
    let unexpected_mutation: Option<String> = sqlx::query_scalar(
        "SELECT n.nspname || '.' || c.relname
         FROM pg_catalog.pg_class c
         JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace
         WHERE n.nspname NOT IN ('information_schema')
           AND n.nspname !~ '^pg_'
           AND c.relkind IN ('r','p','v','m','f')
           AND (has_any_column_privilege(current_user,c.oid,'INSERT')
                OR has_any_column_privilege(current_user,c.oid,'UPDATE')
                OR has_table_privilege(current_user,c.oid,'DELETE')
                OR has_table_privilege(current_user,c.oid,'TRUNCATE'))
         ORDER BY n.nspname,c.relname LIMIT 1",
    )
    .fetch_optional(&pool)
    .await?;
    ensure!(
        unexpected_mutation.is_none(),
        "V2 reader has a mutation capability and cannot inspect runs"
    );
    let actual_tenant: Option<String> =
        sqlx::query_scalar("SELECT pipeline.current_session_tenant_v1()")
            .fetch_one(&pool)
            .await?;
    ensure!(
        actual_tenant.as_deref() == Some(expected_tenant),
        "reader SQL LOGIN tenant binding differs from the configured tenant"
    );
    Ok(pool)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reader_accepts_only_a_canonical_uuid_and_optional_progress_flag() {
        let id = Uuid::new_v4();
        let valid = format!("{{\"canonical_run_id\":\"{id}\"}}");
        assert_eq!(
            decode_canonical_run_locator(valid.as_bytes())
                .unwrap()
                .canonical_run_id,
            id
        );
        let extended = format!("{{\"canonical_run_id\":\"{id}\",\"include_progress\":true}}");
        assert_eq!(
            decode_canonical_run_locator(extended.as_bytes())
                .unwrap()
                .include_progress,
            Some(true)
        );
        assert!(decode_canonical_run_locator(
            format!("{{\"canonical_run_id\":\"{id}\",\"include_progress\":\"true\"}}").as_bytes()
        )
        .is_err());
        assert!(decode_canonical_run_locator(
            format!("{{\"canonical_run_id\":\"{id}\",\"tenant_id\":\"forged\"}}").as_bytes()
        )
        .is_err());
        assert!(decode_canonical_run_locator(
            format!("{{\"canonical_run_id\":\"{id}\",\"parent_workflow_run_id\":\"forged\"}}")
                .as_bytes()
        )
        .is_err());
        let uppercase_uuid = format!(
            "{{\"canonical_run_id\":\"{}\"}}",
            id.to_string().to_uppercase()
        );
        assert!(decode_canonical_run_locator(uppercase_uuid.as_bytes()).is_err());
        assert!(decode_canonical_run_locator(format!("{valid}\n").as_bytes()).is_err());
        assert!(decode_canonical_run_locator(&[b' '; 257]).is_err());
        assert!(decode_canonical_run_locator(
            b"{\"canonical_run_id\":\"00000000-0000-0000-0000-000000000000\"}"
        )
        .is_err());
    }

    #[test]
    fn demand_read_accepts_only_canonical_run_and_bounded_page() {
        let id = Uuid::new_v4();
        let request = DemandRunPageRequestV1 {
            canonical_run_id: id,
            demand_page: DemandPageRequestV1 {
                offset: 4,
                limit: 1,
            },
        };
        let bytes = serde_json::to_vec(&request).unwrap();
        let locator = decode_canonical_run_locator(&bytes).unwrap();
        assert_eq!(locator.demand_page, Some(request.demand_page));
        for invalid in [
            format!(r#"{{"canonical_run_id":"{id}","demand_page":{{"offset":0,"limit":0}}}}"#),
            format!(r#"{{"canonical_run_id":"{id}","demand_page":{{"offset":0,"limit":251}}}}"#),
            format!(
                r#"{{"canonical_run_id":"{id}","include_progress":true,"demand_page":{{"offset":0,"limit":1}}}}"#
            ),
            format!(
                r#"{{"canonical_run_id":"{id}","demand_page":{{"offset":0,"limit":1}},"admission_id":"forged"}}"#
            ),
        ] {
            assert!(decode_canonical_run_locator(invalid.as_bytes()).is_err());
        }
    }

    #[test]
    fn safe_diagnostic_has_no_history_payload_or_provider_success() {
        let report = SafeRunInspection {
            operation: OPERATION,
            status: "temporal_completed_owner_unverified",
            canonical_run_id: Uuid::new_v4(),
            parent_workflow_run_id: Uuid::new_v4().to_string(),
            plan_hash: "a".repeat(64),
            parent_start_sha256: "b".repeat(64),
            step_count: 1,
            owner_result_count: 1,
            result_blake3: Some("c".repeat(64)),
            trace: None,
            trace_v2: None,
            progress: None,
            governance_currently_active: false,
            temporal_history_attestation:
                "exact_server_parent_validation_and_effect_child_histories",
            owner_receipt_attestation: "not_independently_verified",
            source_authentication: "not_independently_attested",
            next_action: "Get an independently verified owner receipt.",
            demand_page: None,
        };
        let json = serde_json::to_string(&report).unwrap();
        assert!(json.contains("temporal_completed_owner_unverified"));
        assert!(json.contains("not_independently_verified"));
        assert!(!json.contains("receipt_bytes"));
        assert!(!json.contains("payload"));
        assert!(!json.contains("provider_success"));
        assert!(!json.contains("command_bytes"));
    }

    #[test]
    fn completed_validation_response_requires_exact_binding_and_positive_decision() {
        let scope = operation_protocol::RunScope {
            tenant_id: "tenant-a".into(),
            run_id: "run-a".into(),
        };
        let request = OwnerValidationRequestV1 {
            schema_revision: operation_protocol::OWNER_VALIDATION_SCHEMA_REVISION_V1,
            parent: TemporalExecutionIdentityV4 {
                workflow_id: operation_dag_parent_workflow_id_v2(&scope.run_id),
                run_id: Uuid::new_v4().to_string(),
            },
            scope,
            plan_hash: "plan-a".into(),
            instance: "only".into(),
            operation: OperationRef {
                id: "acquisition.classify_source_page".into(),
                revision: 1,
            },
            owner: "acquisition".into(),
            contract_hash: "contract-a".into(),
            command_bytes: b"{}".to_vec(),
            input_schemas: BTreeMap::new(),
            external_inputs: BTreeMap::new(),
            produced_input_ports: BTreeSet::new(),
        };
        let mut result = OwnerValidationResultV1::accepted(&request).unwrap();
        let event_id = 17;
        let (progress, accepted) =
            observed_validation_result(event_id, &serde_json::to_vec(&result).unwrap(), &request);
        assert_eq!(progress, ChildProgress::Completed { event_id });
        assert!(accepted.is_some());

        result.accepted = false;
        let (progress, accepted) =
            observed_validation_result(event_id, &serde_json::to_vec(&result).unwrap(), &request);
        assert_eq!(progress, ChildProgress::Rejected { event_id });
        assert!(accepted.is_none());

        result.request_hash = "forged".into();
        let (progress, accepted) =
            observed_validation_result(event_id, &serde_json::to_vec(&result).unwrap(), &request);
        assert_eq!(progress, ChildProgress::InvalidResult { event_id });
        assert!(accepted.is_none());
        let (progress, accepted) = observed_validation_result(event_id, b"not-json", &request);
        assert_eq!(progress, ChildProgress::InvalidResult { event_id });
        assert!(accepted.is_none());
    }

    #[test]
    fn granted_projection_requires_one_matching_sql_scoped_operation_and_plan() {
        use operation_protocol::{ObservedFailureKind, ObservedStepState};

        let operation = OperationRef {
            id: "acquisition.classify_source_page".into(),
            revision: 1,
        };
        let plan_hash = "a".repeat(64);
        let mut report = SafeRunInspection {
            operation: OPERATION,
            status: "temporal_failed_owner_unverified",
            canonical_run_id: Uuid::new_v4(),
            parent_workflow_run_id: Uuid::new_v4().to_string(),
            plan_hash: plan_hash.clone(),
            parent_start_sha256: "b".repeat(64),
            step_count: 1,
            owner_result_count: 0,
            result_blake3: None,
            trace: None,
            trace_v2: None,
            progress: Some(OperationDagReadProgressV1 {
                schema_revision: DAG_READ_PROGRESS_SCHEMA_REVISION_V1,
                steps: vec![OperationDagReadProgressStepV1 {
                    instance: "only".into(),
                    operation: operation.clone(),
                    validation: OperationDagReadChildProgressV1::Failed { event_id: 7 },
                    execution: OperationDagReadChildProgressV1::NotObserved,
                }],
            }),
            governance_currently_active: false,
            temporal_history_attestation: "independent_native_server_start",
            owner_receipt_attestation: "not_independently_verified",
            source_authentication: "not_independently_attested",
            next_action: "Inspect ValidateOnly History.",
            demand_page: None,
        };
        let observed = project_granted_one_step(&report, &plan_hash, &operation)
            .unwrap()
            .expect("verified Validation failure");
        assert_eq!(observed.state, ObservedStepState::ValidationFailed);
        assert_eq!(observed.failure_kind, Some(ObservedFailureKind::Failed));
        assert_eq!(observed.observed_event_id, Some(7));
        assert!(observed.receipt_blake3.is_none());

        assert!(project_granted_one_step(&report, &"f".repeat(64), &operation).is_err());
        assert!(project_granted_one_step(
            &report,
            &plan_hash,
            &OperationRef {
                id: "semantic.entity_spans".into(),
                revision: 1
            }
        )
        .is_err());
        report.step_count = 2;
        assert!(project_granted_one_step(&report, &plan_hash, &operation).is_err());
        report.step_count = 1;
        report.progress = None;
        assert!(project_granted_one_step(&report, &plan_hash, &operation)
            .unwrap()
            .is_none());
    }

    #[test]
    fn only_genuine_server_child_timestamps_produce_bounded_observed_duration() {
        let mut started = temporalio_common::protos::temporal::api::history::v1::HistoryEvent {
            event_id: 2,
            event_time: Some(Default::default()),
            ..Default::default()
        };
        let mut completed = temporalio_common::protos::temporal::api::history::v1::HistoryEvent {
            event_id: 3,
            event_time: Some(Default::default()),
            ..Default::default()
        };
        started.event_time.as_mut().unwrap().seconds = 1_700_000_000;
        completed.event_time.as_mut().unwrap().seconds = 1_700_000_001;
        completed.event_time.as_mut().unwrap().nanos = 250_000_000;
        let mut history = History::from(vec![started, completed]);
        assert_eq!(
            observed_child_window_millis(&history, 2, 3).unwrap(),
            Some((1_700_000_000_000, 1_700_000_001_250, 1_250))
        );
        history.events[1].event_time = None;
        assert_eq!(observed_child_window_millis(&history, 2, 3).unwrap(), None);
        history.events[1].event_time = Some(Default::default());
        assert!(observed_child_window_millis(&history, 2, 3).is_err());
        history.events[1].event_time.as_mut().unwrap().seconds = 1_700_000_002;
        history.events[1].event_time.as_mut().unwrap().nanos = 1_000_000_000;
        assert!(observed_child_window_millis(&history, 2, 3).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn socket_requires_one_bounded_canonical_uuid_line_and_exact_eof() {
        let id = Uuid::new_v4();
        let wire = format!("{{\"canonical_run_id\":\"{id}\"}}\n");
        assert_eq!(
            decode_socket_locator_line(wire.as_bytes())
                .unwrap()
                .canonical_run_id,
            id
        );
        for bad in [
            wire.trim_end_matches('\n').to_owned(),
            format!("{wire}\n"),
            format!("{wire}{{}}\n"),
            format!("{{\"canonical_run_id\":\"{id}\",\"tenant_id\":\"other\"}}\n"),
            format!(" {{\"canonical_run_id\":\"{id}\"}}\n"),
            format!(
                "{{\"canonical_run_id\":\"{}\"}}\n",
                id.to_string().to_uppercase()
            ),
            "x".repeat(MAX_SOCKET_REQUEST_BYTES + 1),
        ] {
            assert!(
                decode_socket_locator_line(bad.as_bytes()).is_err(),
                "unexpectedly accepted: {bad}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn refusal_diagnostic_is_constant_without_tenant_or_history_data() {
        let report = serde_json::to_value(refusal_diagnostic()).unwrap();
        let wire = report.to_string();
        assert_eq!(report["status"], "refused");
        assert_eq!(report["code"], "run_unavailable_or_untrusted");
        for forbidden in [
            "tenant_id",
            "run_id",
            "workflow_run_id",
            "sql",
            "dsn",
            "receipt_bytes",
            "provider_payload",
        ] {
            assert!(!wire.contains(forbidden), "refusal leaked {forbidden}");
        }
        assert!(wire.len() < DAG_READ_MAX_REPLY_BYTES);
    }

    #[cfg(unix)]
    #[test]
    fn unix_status_peer_must_be_exact_distinct_nonroot_uid() {
        assert!(authorized_client_uid(1042, 1042, 1017));
        assert!(!authorized_client_uid(1042, 1043, 1017));
        assert!(!authorized_client_uid(1042, 1042, 1042));
        assert!(!authorized_client_uid(0, 0, 1017));
        assert!(!authorized_client_uid(0, 1000, 0));
    }
}
