//! Independently deployable native Temporal pure Acquisition owner.
//!
//! Implements the frozen OwnerValidateV1 and OwnerOperationV1 child ABI on a
//! distinct queue. SQL, crawler and provider SDKs are absent. The generic V2
//! parent owns RunScope and route pins; the reviewed HTML Produced input
//! additionally requires a read-only native History Activity. Literal source
//! bytes remain unauthenticated, and no parser result certifies factual truth.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use acquisition::operation_owner_schema_json::{
    acquisition_owner_schemas, execute_acquisition_pure, validate_acquisition_pure_input,
    AcquisitionPureWireError,
};
use acquisition::operations::{acquisition_pure_contracts, SectionHtml};
use anyhow::{ensure, Context, Result};
use operation_protocol::{
    operation_dag_parent_workflow_id_v2, owner_child_workflow_id_v2, owner_content_hash,
    owner_validation_child_workflow_id_v1, AdmittedArtifactV1, ArtifactBinding, Operation,
    OperationContract, OperationDagReceiptV1, OperationRef, OwnerInvocationV1, OwnerResultV1,
    OwnerValidationRequestV1, OwnerValidationResultV1, PinnedOwnerRouteV1, PortId,
    TemporalExecutionIdentityV4, TrustedRouteCatalog, OPERATION_DAG_PARENT_QUEUE_V2,
    OPERATION_DAG_PARENT_TYPE_V2, OWNER_OPERATION_CHILD_TYPE_V1,
};
use temporalio_client::{
    Client, ClientOptions, Connection, ConnectionOptions, UntypedWorkflow,
    WorkflowFetchHistoryOptions, WorkflowGetResultOptions, WorkflowHistory,
    WorkflowIdConflictPolicy, WorkflowIdReusePolicy, WorkflowStartOptions,
};
use temporalio_common::data_converters::{PayloadConverter, RawValue};
use temporalio_common::RetryPolicy;
use temporalio_macros::{activities, workflow, workflow_methods};
use temporalio_sdk::activities::{ActivityContext, ActivityError};
use temporalio_sdk::runtime::RuntimeOptions;
use temporalio_sdk::workflow_replayer::{WorkflowReplayer, WorkflowReplayerOptions};
use temporalio_sdk::{
    ActivityCloseTimeouts, ActivityOptions, ApplicationFailure, Runtime, Worker, WorkerOptions,
    WorkflowContext, WorkflowContextView, WorkflowResult, WorkflowTermination,
};
use tokio::{net::TcpStream, time::timeout};
use url::Url;
use uuid::Uuid;

mod pilot_classify_fixture_json;
mod synthetic_one_step_json;

const OWNER_QUEUE_V1: &str = "alegria-acquisition-pure-owner-v1";
const OWNER_LIVE_OPT_IN: &str = "ALEGRIA_ENABLE_ACQUISITION_PURE_OWNER_V1";
static TRUSTED_ACQUISITION: OnceLock<TrustedRouteCatalog> = OnceLock::new();
const PRODUCED_HISTORY_PATCH: &str = "acquisition-pg-html-history-v1";

fn supports_produced(operation: &OperationRef, port: &PortId) -> bool {
    operation == &SectionHtml::contract().reference && port.as_str() == "source"
}

fn invalid_input(reason: impl std::fmt::Display) -> WorkflowTermination {
    WorkflowTermination::failed_application(ApplicationFailure::non_retryable(
        std::io::Error::other(format!(
            "Acquisition pure owner denied typed input: {reason}"
        )),
    ))
}

fn validation_diagnostic(
    error: &anyhow::Error,
) -> operation_protocol::owner_failure_diagnostic::OwnerFailureDiagnosticV1 {
    use acquisition::operations::PrepareEntitySpanInputFailure;
    use operation_protocol::owner_failure_diagnostic::OwnerFailureDiagnosticV1;

    let code = match error.downcast_ref::<PrepareEntitySpanInputFailure>() {
        Some(PrepareEntitySpanInputFailure::PageDisallowsExtraction) => {
            "acquisition.page_disallows_extraction"
        }
        Some(PrepareEntitySpanInputFailure::BlockDisallowsExtraction) => {
            "acquisition.block_disallows_extraction"
        }
        Some(PrepareEntitySpanInputFailure::InvalidBlockId) => "acquisition.invalid_block_id",
        Some(PrepareEntitySpanInputFailure::BlankRawText) => "acquisition.blank_raw_text",
        None => return OwnerFailureDiagnosticV1::validation_rejected(),
    };
    OwnerFailureDiagnosticV1 {
        code: code.into(),
        item_index: None,
    }
}

fn contract(operation: &OperationRef) -> Result<OperationContract> {
    acquisition_pure_contracts()?
        .contract(operation)
        .cloned()
        .context("unregistered Acquisition pure operation")
}

/// Settings are empty. Operation input is the immutable typed artifact on the
/// input port. The source URL serves only as page-classification data.
fn verify_owner_validation_with_produced(
    request: &OwnerValidationRequestV1,
    produced_enabled: bool,
) -> Result<()> {
    request.validate_shape()?;
    let installed = contract(&request.operation)?;
    ensure!(
        request.owner == installed.owner
            && request.contract_hash == installed.fingerprint()?
            && request.input_schemas == installed.inputs
            && request.command_bytes == b"{}",
        "Acquisition ValidateOnly rejects foreign contract or settings"
    );
    // Only the exact HTML source port may receive a Produced artifact.
    // The concrete producer identity is independently checked in History.
    ensure!(
        request
            .produced_input_ports
            .iter()
            .all(|port| produced_enabled && supports_produced(&request.operation, port)),
        "Acquisition Produced input requires independently attested Temporal History"
    );
    if !request.produced_input_ports.is_empty() {
        let catalog = TRUSTED_ACQUISITION
            .get()
            .context("Acquisition catalog missing")?;
        let source_operation = OperationRef {
            id: "pg.truth_source.observe".into(),
            revision: 1,
        };
        let source = catalog
            .catalog()
            .contract(&source_operation)
            .context("independent PG HTML source route missing")?;
        ensure!(
            source.owner.as_str() == "postgres_store"
                && source.outputs.get(&PortId::from("html_snapshot"))
                    == installed.inputs.get(&PortId::from("source")),
            "PG HTML source route schema differs"
        );
    }
    for (port, external) in &request.external_inputs {
        ensure!(
            installed.inputs.contains_key(port),
            "foreign Acquisition port"
        );
        validate_acquisition_pure_input(&request.operation, &external.payload).map_err(
            |error| match error {
                AcquisitionPureWireError::PreparationRejected(reason) => anyhow::Error::new(reason),
                _ => anyhow::anyhow!("invalid Acquisition typed input: {error:?}"),
            },
        )?;
    }
    Ok(())
}

#[cfg(test)]
fn verify_owner_validation(request: &OwnerValidationRequestV1) -> Result<()> {
    verify_owner_validation_with_produced(request, false)
}

fn checked_invocation(
    invocation: &OwnerInvocationV1,
    produced_enabled: bool,
) -> Result<(&'static TrustedRouteCatalog, OperationContract)> {
    let catalog = TRUSTED_ACQUISITION
        .get()
        .context("Acquisition owner catalog is not installed")?;
    invocation.verify_integrity(catalog)?;
    ensure!(
        invocation.bound_inputs.iter().all(|(port, bound)| {
            matches!(&bound.source, ArtifactBinding::External { .. })
                || (produced_enabled
                    && supports_produced(&invocation.checked_dispatch.operation, port))
        }),
        "Acquisition Produced input requires independently attested Temporal History"
    );
    let checked = &invocation.checked_dispatch;
    let installed = contract(&checked.operation)?;
    ensure!(
        checked.owner == installed.owner
            && checked.scope.tenant_id.trim() != ""
            && checked.scope.run_id.trim() != ""
            && invocation.parent.workflow_id
                == operation_dag_parent_workflow_id_v2(&checked.scope.run_id)
            && checked.effects.is_empty()
            && checked.idempotency == operation_protocol::IdempotencyPolicy::Pure
            && invocation.command_bytes == b"{}",
        "Acquisition owner refuses foreign scope, owner or settings"
    );
    Ok((catalog, installed))
}

fn execute_checked(
    invocation: &OwnerInvocationV1,
    catalog: &TrustedRouteCatalog,
    installed: &OperationContract,
) -> Result<OwnerResultV1> {
    let checked = &invocation.checked_dispatch;
    let input_port = installed
        .inputs
        .keys()
        .next()
        .context("Acquisition input schema missing")?;
    ensure!(
        installed.inputs.len() == 1,
        "Acquisition requires one input port"
    );
    let source = invocation
        .bound_inputs
        .get(input_port)
        .context("Acquisition owner requires one typed input artifact")?;
    let output_bytes = execute_acquisition_pure(&checked.operation, &source.artifact.payload)
        .map_err(|error| anyhow::anyhow!("Acquisition pure execution rejected: {error:?}"))?;
    let output_hash = owner_content_hash(&output_bytes);
    // A deterministic *pure* receipt, not a durable provider receipt or
    // attestation of the authenticity of an external source document.
    let receipt_bytes = serde_json::to_vec(&(
        1u16,
        &checked.operation,
        &checked.scope,
        &checked.execution_key,
        &output_hash,
    ))?;
    ensure!(
        installed.outputs.len() == 1,
        "Acquisition requires one output port"
    );
    let (output_port, output_schema) = installed
        .outputs
        .iter()
        .next()
        .context("Acquisition output schema missing")?;
    let result = OwnerResultV1 {
        dispatch_execution_key: checked.execution_key.clone(),
        outputs: BTreeMap::from([(
            output_port.clone(),
            AdmittedArtifactV1 {
                schema: output_schema.clone(),
                scope: checked.scope.clone(),
                provenance: "acquisition.pure.v1:unattested_source".to_owned(),
                payload: output_bytes,
            },
        )]),
        receipt_bytes,
    };
    result.verify_integrity(checked, catalog)?;
    Ok(result)
}

#[cfg(test)]
fn verify_owner_invocation(invocation: &OwnerInvocationV1) -> Result<OwnerResultV1> {
    let (catalog, installed) = checked_invocation(invocation, false)?;
    execute_checked(invocation, catalog, &installed)
}

#[workflow]
struct AlegriaOwnerValidateV1Workflow {
    request: OwnerValidationRequestV1,
}

#[workflow_methods]
impl AlegriaOwnerValidateV1Workflow {
    #[init]
    fn new(_ctx: &WorkflowContextView, request: OwnerValidationRequestV1) -> Self {
        Self { request }
    }

    #[run]
    async fn run(ctx: &mut WorkflowContext<Self>) -> WorkflowResult<OwnerValidationResultV1> {
        let request = ctx.state(|state| state.request.clone());
        let produced_enabled = !request.produced_input_ports.is_empty()
            && request
                .produced_input_ports
                .iter()
                .all(|port| supports_produced(&request.operation, port))
            && ctx.patched(PRODUCED_HISTORY_PATCH);
        if produced_enabled
            && ctx.info().workflow_id()
                != owner_validation_child_workflow_id_v1(
                    &request.parent,
                    &request.plan_hash,
                    &request.instance,
                )
        {
            return Err(invalid_input(
                "unexpected Acquisition ValidateOnly identity",
            ));
        }
        verify_owner_validation_with_produced(&request, produced_enabled).map_err(|error| {
            let diagnostic = validation_diagnostic(&error);
            WorkflowTermination::failed_application(ApplicationFailure::non_retryable(
                std::io::Error::other(diagnostic.temporal_message()),
            ))
        })?;
        OwnerValidationResultV1::accepted(&request).map_err(invalid_input)
    }
}

#[workflow]
struct AlegriaOwnerOperationV1Workflow {
    immutable_invocation: OwnerInvocationV1,
}

#[workflow_methods]
impl AlegriaOwnerOperationV1Workflow {
    #[init]
    fn new(_ctx: &WorkflowContextView, invocation: OwnerInvocationV1) -> Self {
        Self {
            immutable_invocation: invocation,
        }
    }

    #[run]
    async fn run(ctx: &mut WorkflowContext<Self>) -> WorkflowResult<OwnerResultV1> {
        let invocation = ctx.state(|state| state.immutable_invocation.clone());
        let produced_enabled = invocation.bound_inputs.iter().any(|(port, bound)| {
            matches!(&bound.source, ArtifactBinding::Produced { .. })
                && supports_produced(&invocation.checked_dispatch.operation, port)
        }) && ctx.patched(PRODUCED_HISTORY_PATCH);
        let (catalog, installed) =
            checked_invocation(&invocation, produced_enabled).map_err(invalid_input)?;
        if produced_enabled {
            if ctx.info().workflow_id()
                != owner_child_workflow_id_v2(&invocation.checked_dispatch.execution_key)
            {
                return Err(invalid_input(
                    "unexpected Acquisition operation Child identity",
                ));
            }
            let mut options = ActivityOptions::start_to_close_timeout(Duration::from_secs(15));
            options.close_timeouts = ActivityCloseTimeouts::ScheduleAndStartToClose {
                schedule_to_close: Duration::from_secs(45),
                start_to_close: Duration::from_secs(15),
            };
            options.retry_policy = Some(RetryPolicy::builder().maximum_attempts(3).build());
            ctx.execute_activity(
                AcquisitionHistoryActivities::attest_acquisition_pg_html_history_v1,
                invocation.clone(),
                options,
            )
            .await?;
        }
        execute_checked(&invocation, catalog, &installed).map_err(invalid_input)
    }
}

struct AcquisitionHistoryActivities {
    client: Client,
    namespace: String,
}

#[activities]
impl AcquisitionHistoryActivities {
    #[activity(name = "attest_acquisition_pg_html_history_v1")]
    async fn attest_acquisition_pg_html_history_v1(
        self: Arc<Self>,
        ctx: ActivityContext,
        invocation: OwnerInvocationV1,
    ) -> Result<(), ActivityError> {
        self.verify_history(&ctx, &invocation).await.map_err(|_| {
            ActivityError::application(ApplicationFailure::non_retryable(std::io::Error::other(
                "acquisition_pg_html_history_unverified",
            )))
        })
    }
}

impl AcquisitionHistoryActivities {
    async fn verify_history(
        &self,
        ctx: &ActivityContext,
        invocation: &OwnerInvocationV1,
    ) -> Result<()> {
        let (catalog, _) = checked_invocation(invocation, true)?;
        ensure!(
            supports_produced(
                &invocation.checked_dispatch.operation,
                &PortId::from("source")
            ),
            "History Activity restricted to the HTML source port"
        );
        let info = ctx.info();
        ensure!(
            info.workflow_type.as_deref() == Some(OWNER_OPERATION_CHILD_TYPE_V1)
                && info.task_queue == OWNER_QUEUE_V1,
            "History attestation belongs to Acquisition Child"
        );
        let execution = TemporalExecutionIdentityV4 {
            workflow_id: info
                .workflow_id
                .clone()
                .context("Child Workflow ID missing")?,
            run_id: info
                .workflow_run_id
                .clone()
                .context("Child Run ID missing")?,
        };
        temporal_owner_history::attest_owner_invocation_from(
            &self.client,
            &self.namespace,
            invocation,
            &execution,
            catalog,
            &PortId::from("source"),
            &OperationRef {
                id: "pg.truth_source.observe".into(),
                revision: 1,
            },
            &PortId::from("html_snapshot"),
        )
        .await
    }
}

fn immutable_build_id(value: &str) -> bool {
    value.len() == 40
        && value.bytes().all(|byte| byte.is_ascii_hexdigit())
        && value.bytes().any(|byte| byte != b'0')
}

/// Route the compiled Acquisition contracts to this worker's fixed Task Queue.
fn trusted_owner_catalog(build_id: &str) -> Result<TrustedRouteCatalog> {
    ensure!(
        immutable_build_id(build_id),
        "WORKER_BUILD_ID must be 40-hex Git SHA"
    );
    let contracts = acquisition_pure_contracts()?;
    let schemas = acquisition_owner_schemas()?;
    ensure!(
        schemas.len() == contracts.contracts().count(),
        "compiled Acquisition contracts and owner schemas differ"
    );
    let mut trusted = TrustedRouteCatalog::default();
    for installed in contracts.contracts() {
        schemas
            .get(&installed.reference)
            .context("compiled Acquisition structural schema missing")?
            .validate(installed)?;
        trusted.register(
            installed.clone(),
            PinnedOwnerRouteV1 {
                operation: installed.reference.clone(),
                owner: installed.owner.clone(),
                contract_hash: installed.fingerprint()?,
                workflow_type: OWNER_OPERATION_CHILD_TYPE_V1.to_owned(),
                task_queue: OWNER_QUEUE_V1.to_owned(),
                build_id: build_id.to_owned(),
            },
        )?;
    }
    Ok(trusted)
}

/// Export exactly this binary's compiled owner contracts, routes and DTO
/// schemas. Printing a catalog does not install it or authorize execution:
/// the operator must independently install it under the trusted root.
fn trusted_catalog_document_v3(build_id: &str) -> Result<serde_json::Value> {
    let routes = trusted_owner_catalog(build_id)?;
    let schemas = acquisition_owner_schemas()?;
    let mut entries = Vec::with_capacity(schemas.len());
    for installed in routes.catalog().contracts() {
        let operation = &installed.reference;
        let route = routes
            .trusted_snapshot_for([operation])?
            .into_iter()
            .next()
            .context("compiled Acquisition route missing")?;
        let owner_schema = schemas
            .get(operation)
            .context("compiled Acquisition owner DTO schema missing")?;
        owner_schema.validate(installed)?;
        entries.push(serde_json::json!({
            "contract": installed,
            "route": route,
            "parameter_schema": {"type": "object", "additionalProperties": false},
            "owner_schema": owner_schema,
        }));
    }
    ensure!(
        entries.len() == schemas.len(),
        "unexpected Acquisition owner DTO schema count"
    );
    Ok(serde_json::json!({"schema_revision": 3, "entries": entries}))
}

fn install_catalog() -> Result<()> {
    let build_id = std::env::var("WORKER_BUILD_ID")?;
    let compiled = trusted_owner_catalog(&build_id)?;
    let catalog = if let Some(path) = std::env::var_os("TEMPORAL_OPERATION_DAG_CATALOG_PATH") {
        let bundle = trusted_owner_catalog::load_trusted_owner_bundle(Path::new(&path))?;
        bundle.verify_compiled_owner_routes(&compiled, &acquisition_owner_schemas()?)?;
        bundle.routes
    } else {
        compiled
    };
    TRUSTED_ACQUISITION
        .set(catalog)
        .map_err(|_| anyhow::anyhow!("Acquisition owner catalog already installed"))
}

async fn connect_client(endpoint: &str, namespace: &str) -> Result<Client> {
    let options = ConnectionOptions::new(Url::parse(endpoint)?)
        .identity(format!(
            "alegria-acquisition-pure-owner:{}",
            std::process::id()
        ))
        .build();
    let connection = Connection::connect(options).await?;
    Client::new(connection, ClientOptions::new(namespace).build())
        .map_err(|error| anyhow::anyhow!("{error}"))
}

/// Docker container liveness/dependency probe only: validates the same
/// opt-in, exact queue and compiled catalog as startup, then requires that
/// Temporal accepts a TCP connection. It never registers a worker, starts a
/// Workflow, probes SQL or claims task-queue registration/admission.
async fn check_owner_dependency_health() -> Result<()> {
    ensure!(
        std::env::var(OWNER_LIVE_OPT_IN).as_deref() == Ok("true"),
        "Acquisition owner health requires explicit opt-in"
    );
    if let Ok(queue) = std::env::var("TEMPORAL_ACQUISITION_OWNER_QUEUE") {
        ensure!(queue == OWNER_QUEUE_V1, "untrusted Acquisition Task Queue");
    }
    let source = std::env::var("WORKER_BUILD_ID")?;
    trusted_owner_catalog(&source)?;
    let namespace = std::env::var("TEMPORAL_NAMESPACE")?;
    ensure!(!namespace.is_empty() && namespace.trim() == namespace);
    let url = Url::parse(&std::env::var("TEMPORAL_URL")?)?;
    let host = url.host_str().context("Temporal URL host missing")?;
    let port = url
        .port_or_known_default()
        .context("Temporal URL port missing")?;
    timeout(
        Duration::from_millis(1500),
        TcpStream::connect((host, port)),
    )
    .await
    .context("Temporal TCP probe timed out")??;
    Ok(())
}

fn checked_synthetic_test_configuration(
    read: impl Fn(&str) -> Option<String>,
) -> Result<(String, String)> {
    ensure!(
        read("ALEGRIA_ENABLE_SYNTHETIC_ACQ_ONE_V1").as_deref() == Some("true")
            && read(OWNER_LIVE_OPT_IN).as_deref() == Some("true"),
        "synthetic Acquisition smoke requires explicit opt-in"
    );
    let namespace = read("TEMPORAL_NAMESPACE").context("missing test namespace")?;
    ensure!(
        namespace == synthetic_one_step_json::PILOT_TENANT,
        "synthetic test requires isolated pilot namespace"
    );
    let endpoint = read("TEMPORAL_URL").context("missing test Temporal endpoint")?;
    ensure!(
        endpoint == "http://temporal-server:7233",
        "synthetic test requires private Temporal service"
    );
    Ok((namespace, endpoint))
}

/// A separate, explicitly enabled operator smoke in the *same native image*.
/// The long-lived Acquisition worker does not start parents; this CLI command
/// is invoked once by the test operator with its own canonical request UUID.
async fn run_synthetic_one_step(request_id: &str) -> Result<()> {
    let (namespace, endpoint) =
        checked_synthetic_test_configuration(|key| std::env::var(key).ok())?;
    let id = Uuid::parse_str(request_id)?;
    ensure!(
        id.to_string() == request_id && !id.is_nil(),
        "noncanonical request ID"
    );
    let build_id = std::env::var("WORKER_BUILD_ID")?;
    let run = synthetic_one_step_json::synthetic_run(id, &build_id)?;
    let routes = trusted_owner_catalog(&build_id)?;
    let workflow_id = operation_dag_parent_workflow_id_v2(&run.plan.scope.run_id);
    let client = timeout(
        Duration::from_secs(10),
        connect_client(&endpoint, &namespace),
    )
    .await
    .context("synthetic Temporal connection timed out")??;
    // A lost Start acknowledgement is never a reason to replay this UUID.
    let handle = timeout(
        Duration::from_secs(15),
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
    .context("synthetic Temporal Start outcome unknown; inspect exact Workflow ID")??;
    let server_run_id = handle
        .info()
        .run_id
        .clone()
        .context("synthetic parent Run ID absent")?;
    let parsed_run_id = Uuid::parse_str(&server_run_id)?;
    ensure!(!parsed_run_id.is_nil() && parsed_run_id.to_string() == server_run_id);
    let completed = timeout(
        Duration::from_secs(30),
        handle.get_result(WorkflowGetResultOptions::default()),
    )
    .await
    .context("synthetic Workflow result pending; inspect exact Workflow ID")??;
    let receipt: OperationDagReceiptV1 = completed.to_value(&PayloadConverter::serde_json());
    let history = timeout(
        Duration::from_secs(10),
        handle
            .fetch_history(WorkflowFetchHistoryOptions::builder().build())
            .into_events(),
    )
    .await
    .context("synthetic parent History unreadable")??;
    let (classified, validation, execution) = synthetic_one_step_json::verify_history(
        run,
        routes,
        TemporalExecutionIdentityV4 {
            workflow_id: workflow_id.clone(),
            run_id: server_run_id.clone(),
        },
        &history,
        &receipt,
    )
    .context("synthetic ACQ-01 History proof failed")?;
    println!(
        "{}",
        serde_json::json!({
            "schema_revision": 1,
            "status": "completed",
            "operation": "acquisition.classify_source_page@1",
            "tenant_id": synthetic_one_step_json::PILOT_TENANT,
            "request_id": request_id,
            "workflow_id": workflow_id,
            "temporal_run_id": server_run_id,
            "output": classified,
            "source": "fixed-synthetic-example.test",
            "external_effects": 0,
            "validated_children": 1,
            "executed_children": 1,
            "parent_history": {
                "validation": validation,
                "execution": execution
            },
        })
    );
    Ok(())
}

async fn run_worker() -> Result<()> {
    ensure!(
        std::env::var(OWNER_LIVE_OPT_IN).as_deref() == Ok("true"),
        "Acquisition pure owner requires explicit opt-in"
    );
    if let Ok(queue) = std::env::var("TEMPORAL_ACQUISITION_OWNER_QUEUE") {
        ensure!(queue == OWNER_QUEUE_V1, "untrusted Acquisition Task Queue");
    }
    install_catalog()?;
    let endpoint = std::env::var("TEMPORAL_URL")?;
    let namespace = std::env::var("TEMPORAL_NAMESPACE")?;
    ensure!(!endpoint.is_empty() && !namespace.is_empty());
    let runtime = Runtime::from_current_tokio(
        RuntimeOptions::builder()
            .build()
            .map_err(|error| anyhow::anyhow!("{error}"))?,
    )?;
    let client = connect_client(&endpoint, &namespace).await?;
    let mut options = WorkerOptions::new(OWNER_QUEUE_V1)
        .register_activities(AcquisitionHistoryActivities {
            client: client.clone(),
            namespace,
        })
        .build();
    options.register_workflow::<AlegriaOwnerValidateV1Workflow>()?;
    options.register_workflow::<AlegriaOwnerOperationV1Workflow>()?;
    let mut worker =
        Worker::new(&runtime, client, options).map_err(|error| anyhow::anyhow!("{error}"))?;
    worker.run().await?;
    Ok(())
}

async fn replay_history(path: &Path) -> Result<()> {
    install_catalog()?;
    let history = WorkflowHistory::from_json(&std::fs::read(path)?)
        .map_err(|error| anyhow::anyhow!("invalid Acquisition owner History: {error}"))?;
    let mut options = WorkflowReplayerOptions::new()
        .namespace("default".to_owned())
        .task_queue(OWNER_QUEUE_V1.to_owned())
        .build();
    options.register_workflow::<AlegriaOwnerValidateV1Workflow>()?;
    options.register_workflow::<AlegriaOwnerOperationV1Workflow>()?;
    WorkflowReplayer::new(options)
        .map_err(|error| anyhow::anyhow!("{error}"))?
        .replay_workflow(history)
        .await
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    if let Some(argument) = args.next() {
        if argument == "--healthcheck" {
            ensure!(args.next().is_none(), "unexpected healthcheck arguments");
            check_owner_dependency_health().await?;
            return Ok(());
        }
        if argument == "--export-pilot-classify-fixture-v1" {
            let path = args
                .next()
                .context("missing pilot fixture input file or - for stdin")?;
            ensure!(args.next().is_none(), "unexpected pilot fixture arguments");
            let build_id = std::env::var("WORKER_BUILD_ID")?;
            let document = if path == "-" {
                pilot_classify_fixture_json::export_pilot_fixture_from_reader(
                    std::io::stdin().lock(),
                    &build_id,
                )?
            } else {
                pilot_classify_fixture_json::export_pilot_fixture(Path::new(&path), &build_id)?
            };
            println!("{document}");
            return Ok(());
        }
        if argument == "--prepare-pilot-classify-source-v1" {
            ensure!(
                args.next().is_none(),
                "expected captured source JSON on stdin"
            );
            let build_id = std::env::var("WORKER_BUILD_ID")?;
            let document = pilot_classify_fixture_json::prepare_captured_source_from_reader(
                std::io::stdin().lock(),
                &build_id,
            )?;
            println!("{document}");
            return Ok(());
        }
        if argument == "--export-trusted-catalog-v3" {
            ensure!(args.next().is_none(), "unexpected catalog export arguments");
            let build_id = std::env::var("WORKER_BUILD_ID")?;
            println!("{}", trusted_catalog_document_v3(&build_id)?);
            return Ok(());
        }
        if argument == "--synthetic-classify-once-v1" {
            let request_id = args.next().context("missing synthetic test request ID")?;
            ensure!(args.next().is_none(), "unexpected synthetic test argument");
            run_synthetic_one_step(
                request_id
                    .to_str()
                    .context("synthetic test request ID must be UTF-8")?,
            )
            .await?;
            return Ok(());
        }
        ensure!(
            argument == "--replay-history",
            "unknown Acquisition owner command"
        );
        let path = args.next().context("missing Acquisition History path")?;
        ensure!(
            args.next().is_none(),
            "unexpected Acquisition replay argument"
        );
        replay_history(Path::new(&path)).await?;
        println!("CI_TEMPORAL_ACQUISITION_PURE_OWNER_REPLAY=PASS");
        return Ok(());
    }
    run_worker().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use acquisition::operations::{
        ClassifySourcePage, DocumentSectionsV1, EvaluateDomBlocks, ParsePdf,
        PrepareEntitySpanInput, SectionHtml, SectionText,
    };
    use acquisition::source_relevance::{DomBlockRelevanceOutput, PageUtilityClassifierOutput};
    use acquisition::source_version_comparison::{
        CompareSourceVersions, SourceVersionComparisonResultV1,
    };
    use operation_protocol::{
        canonical_owner_dispatch_input_bytes, checked_execution_key, ArtifactId, BoundArtifactV1,
        CheckedDispatch, Operation, OperationInstanceId, OperationOwnerId, PlanHash, PortId,
        RunScope, TemporalExecutionIdentityV4, OWNER_INVOCATION_SCHEMA_REVISION,
        OWNER_VALIDATION_SCHEMA_REVISION_V1,
    };
    use std::collections::BTreeSet;

    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../crates/acquisition/tests/fixtures/source_comparison_sample.rs"
    ));

    fn valid_owner_validation() -> OwnerValidationRequestV1 {
        let installed = ClassifySourcePage::contract();
        let scope = RunScope {
            tenant_id: "tenant-a".to_owned(),
            run_id: "business-run".to_owned(),
        };
        OwnerValidationRequestV1 {
            schema_revision: OWNER_VALIDATION_SCHEMA_REVISION_V1,
            parent: TemporalExecutionIdentityV4 {
                workflow_id: operation_dag_parent_workflow_id_v2(&scope.run_id),
                run_id: "server-run-id".to_owned(),
            },
            plan_hash: PlanHash("sealed-plan".to_owned()),
            scope: scope.clone(),
            instance: OperationInstanceId::from("classify"),
            operation: installed.reference.clone(),
            owner: installed.owner.clone(),
            contract_hash: installed.fingerprint().unwrap(),
            command_bytes: b"{}".to_vec(),
            input_schemas: installed.inputs.clone(),
            external_inputs: BTreeMap::from([(
                PortId::from("input"),
                AdmittedArtifactV1 {
                    schema: installed.inputs[&PortId::from("input")].clone(),
                    scope,
                    provenance: "unattested-test-source".to_owned(),
                    payload: br#"{"url":"https://example.org","title":"Content","raw_text":"Visa fee EUR 25"}"#.to_vec(),
                },
            )]),
            produced_input_ports: Default::default(),
        }
    }

    fn acquisition_samples() -> Vec<(OperationRef, Vec<u8>)> {
        vec![
            (
                ClassifySourcePage::contract().reference,
                br#"{"url":"https://example.org/visa","title":"Visa","raw_text":"Visa fee EUR 25"}"#.to_vec(),
            ),
            (
                EvaluateDomBlocks::contract().reference,
                br#"{"blocks":[{"dom_block_id":"body","block_role":"content_main","text":"Visa fee EUR 25"}]}"#.to_vec(),
            ),
            (
                PrepareEntitySpanInput::contract().reference,
                br#"{"page":{"url":"https://example.org/visa","title":"Visa","raw_text":"Visa fee EUR 25"},"block":{"dom_block_id":"body","block_role":"content_main","text":"Visa fee EUR 25"}}"#.to_vec(),
            ),
            (
                SectionHtml::contract().reference,
                br#"{"url":"https://example.org/visa","html":"<h1>Fees</h1><p>EUR 25</p>"}"#.to_vec(),
            ),
            (
                ParsePdf::contract().reference,
                serde_json::to_vec(&acquisition::pdf_parser::pdf_snapshot_v1(
                    include_bytes!("../../../crates/acquisition/tests/fixtures/two_text_pages.pdf").to_vec(),
                )).unwrap(),
            ),
            (
                SectionText::contract().reference,
                br#"{"text":"  Customer question\nExact answer  "}"#.to_vec(),
            ),
            (
                CompareSourceVersions::contract().reference,
                serde_json::to_vec(&source_comparison_sample()).unwrap(),
            ),
        ]
    }

    fn validation_for(operation: &OperationRef, input: &[u8]) -> OwnerValidationRequestV1 {
        let installed = contract(operation).unwrap();
        let mut request = valid_owner_validation();
        let (port, schema) = installed.inputs.iter().next().unwrap();
        request.operation = operation.clone();
        request.contract_hash = installed.fingerprint().unwrap();
        request.owner = installed.owner.clone();
        request.input_schemas = installed.inputs.clone();
        request.external_inputs = BTreeMap::from([(
            port.clone(),
            AdmittedArtifactV1 {
                schema: schema.clone(),
                scope: request.scope.clone(),
                provenance: "unattested-external-test-input".to_owned(),
                payload: input.to_vec(),
            },
        )]);
        request
    }

    fn one_node_invocation(operation: &OperationRef, input: &[u8]) -> OwnerInvocationV1 {
        let installed = contract(operation).unwrap();
        let scope = RunScope {
            tenant_id: "tenant-a".to_owned(),
            run_id: "acquisition-one-node".to_owned(),
        };
        let (port, schema) = installed.inputs.iter().next().unwrap();
        let artifact_id = ArtifactId::from("captured-source");
        let bound_inputs = BTreeMap::from([(
            port.clone(),
            BoundArtifactV1 {
                artifact_id: artifact_id.clone(),
                source: ArtifactBinding::External {
                    artifact: artifact_id,
                },
                artifact: AdmittedArtifactV1 {
                    schema: schema.clone(),
                    scope: scope.clone(),
                    provenance: "unattested-external-test-input".to_owned(),
                    payload: input.to_vec(),
                },
                produced_evidence: None,
            },
        )]);
        let mut checked_dispatch = CheckedDispatch {
            plan_hash: PlanHash("sealed-plan".to_owned()),
            scope: scope.clone(),
            instance: OperationInstanceId::from("acquisition-one-step"),
            operation: operation.clone(),
            owner: installed.owner.clone(),
            effects: BTreeSet::new(),
            idempotency: operation_protocol::IdempotencyPolicy::Pure,
            input_hash: String::new(),
            execution_key: String::new(),
        };
        let command_bytes = b"{}".to_vec();
        let bytes = canonical_owner_dispatch_input_bytes(&bound_inputs, &command_bytes).unwrap();
        checked_dispatch.input_hash = owner_content_hash(&bytes);
        checked_dispatch.execution_key =
            checked_execution_key(&checked_dispatch, &checked_dispatch.input_hash).unwrap();
        OwnerInvocationV1 {
            schema_revision: OWNER_INVOCATION_SCHEMA_REVISION,
            parent: TemporalExecutionIdentityV4 {
                workflow_id: operation_dag_parent_workflow_id_v2(&scope.run_id),
                run_id: "server-parent-run-id".to_owned(),
            },
            checked_dispatch,
            command_bytes,
            bound_inputs,
        }
    }

    #[test]
    fn all_compiled_acquisition_operations_have_independent_validate_only() {
        for (operation, input) in acquisition_samples() {
            let request = validation_for(&operation, &input);
            verify_owner_validation(&request).unwrap();

            let mut foreign_owner = request.clone();
            foreign_owner.owner = OperationOwnerId::from("semantic");
            assert!(verify_owner_validation(&foreign_owner).is_err());

            let mut foreign_contract = request.clone();
            foreign_contract.contract_hash = operation_protocol::ContractHash::from("forged");
            assert!(verify_owner_validation(&foreign_contract).is_err());

            let mut unknown_parameter = request.clone();
            unknown_parameter
                .external_inputs
                .values_mut()
                .next()
                .unwrap()
                .payload = br#"{"extra":"untrusted"}"#.to_vec();
            assert!(verify_owner_validation(&unknown_parameter).is_err());

            let mut produced = request.clone();
            produced.external_inputs.clear();
            let input_port = produced.input_schemas.keys().next().unwrap().clone();
            produced.produced_input_ports.insert(input_port);
            produced.validate_shape().unwrap();
            assert!(verify_owner_validation(&produced).is_err());

            let mut foreign_port = request;
            let artifact = foreign_port.external_inputs.pop_first().unwrap().1;
            foreign_port
                .external_inputs
                .insert(PortId::from("unregistered"), artifact);
            assert!(verify_owner_validation(&foreign_port).is_err());
        }
    }

    #[test]
    fn five_compiled_acquisition_one_node_dispatches_have_typed_deterministic_receipts() {
        TRUSTED_ACQUISITION.get_or_init(|| trusted_owner_catalog(&"a".repeat(40)).unwrap());
        for (operation, input) in acquisition_samples() {
            let invocation = one_node_invocation(&operation, &input);
            let first = verify_owner_invocation(&invocation).unwrap();
            let repeated = verify_owner_invocation(&invocation).unwrap();
            assert_eq!(first.receipt_bytes, repeated.receipt_bytes);
            assert_eq!(first.outputs, repeated.outputs);
            assert_eq!(
                first.dispatch_execution_key,
                invocation.checked_dispatch.execution_key
            );
            assert_eq!(first.outputs.len(), 1);

            let installed = contract(&operation).unwrap();
            let output_port = installed.outputs.keys().next().unwrap();
            let output = &first.outputs[output_port];
            assert_eq!(output.schema, installed.outputs[output_port]);
            assert_eq!(output.scope, invocation.checked_dispatch.scope);
            if operation == ClassifySourcePage::contract().reference {
                serde_json::from_slice::<PageUtilityClassifierOutput>(&output.payload).unwrap();
            } else if operation == EvaluateDomBlocks::contract().reference {
                serde_json::from_slice::<DomBlockRelevanceOutput>(&output.payload).unwrap();
            } else if operation == PrepareEntitySpanInput::contract().reference {
                serde_json::from_slice::<<PrepareEntitySpanInput as Operation>::Output>(
                    &output.payload,
                )
                .unwrap();
            } else if operation == CompareSourceVersions::contract().reference {
                let report: SourceVersionComparisonResultV1 =
                    serde_json::from_slice(&output.payload).unwrap();
                assert!(matches!(
                    report,
                    SourceVersionComparisonResultV1::Compared { differences, .. }
                        if differences.len() == 1
                ));
            } else {
                serde_json::from_slice::<DocumentSectionsV1>(&output.payload).unwrap();
            }

            let mut changed_command = invocation.clone();
            changed_command.command_bytes = br#"{"unexpected":true}"#.to_vec();
            assert!(verify_owner_invocation(&changed_command).is_err());
            let mut changed_scope = invocation.clone();
            changed_scope.checked_dispatch.scope.tenant_id = "forged-tenant".to_owned();
            assert!(verify_owner_invocation(&changed_scope).is_err());
            let mut changed_bytes = invocation;
            changed_bytes
                .bound_inputs
                .values_mut()
                .next()
                .unwrap()
                .artifact
                .payload = b"{}".to_vec();
            assert!(verify_owner_invocation(&changed_bytes).is_err());
        }
    }

    #[test]
    fn extraction_prelude_rejects_page_and_block_gate_failures_before_owner_execution() {
        let operation = PrepareEntitySpanInput::contract().reference;
        let valid: serde_json::Value = serde_json::from_slice(
            &acquisition_samples()
                .into_iter()
                .find(|(reference, _)| *reference == operation)
                .unwrap()
                .1,
        )
        .unwrap();

        for (field, denied_value, expected_failure, code) in [
            (
                "/page/title",
                "Login",
                "PageDisallowsExtraction",
                "acquisition.page_disallows_extraction",
            ),
            (
                "/block/block_role",
                "navigation",
                "BlockDisallowsExtraction",
                "acquisition.block_disallows_extraction",
            ),
            (
                "/block/dom_block_id",
                "  ",
                "InvalidBlockId",
                "acquisition.invalid_block_id",
            ),
            (
                "/block/text",
                "  ",
                "BlankRawText",
                "acquisition.blank_raw_text",
            ),
        ] {
            let mut denied = valid.clone();
            *denied.pointer_mut(field).unwrap() =
                serde_json::Value::String(denied_value.to_owned());
            let input = serde_json::to_vec(&denied).unwrap();
            let request = validation_for(&operation, &input);
            let err = verify_owner_validation(&request).unwrap_err();
            assert!(err.to_string().contains(expected_failure));
            assert_eq!(validation_diagnostic(&err).code, code);
            assert!(format!(
                "{:?}",
                execute_acquisition_pure(&operation, &input).unwrap_err()
            )
            .contains(expected_failure));
        }
    }

    #[test]
    fn synthetic_smoke_fails_closed_without_exact_test_configuration() {
        let values = BTreeMap::from([
            ("ALEGRIA_ENABLE_SYNTHETIC_ACQ_ONE_V1", "true"),
            (OWNER_LIVE_OPT_IN, "true"),
            ("TEMPORAL_NAMESPACE", synthetic_one_step_json::PILOT_TENANT),
            ("TEMPORAL_URL", "http://temporal-server:7233"),
        ]);
        assert!(checked_synthetic_test_configuration(|key| {
            values.get(key).map(|v| (*v).to_owned())
        })
        .is_ok());
        for (key, value) in [
            ("ALEGRIA_ENABLE_SYNTHETIC_ACQ_ONE_V1", "false"),
            (OWNER_LIVE_OPT_IN, "false"),
            ("TEMPORAL_NAMESPACE", "default"),
            ("TEMPORAL_URL", "http://evil.example:7233"),
        ] {
            assert!(checked_synthetic_test_configuration(|candidate| {
                Some(
                    if candidate == key {
                        value
                    } else {
                        values[candidate]
                    }
                    .to_owned(),
                )
            })
            .is_err());
        }
    }

    #[test]
    fn validate_only_checks_exact_owner_command_tenant_and_nested_dto() {
        let good = valid_owner_validation();
        verify_owner_validation(&good).unwrap();
        let mut changed = good.clone();
        changed.command_bytes = br#"{"unexpected":true}"#.to_vec();
        assert!(verify_owner_validation(&changed).is_err());
        let mut changed = good.clone();
        changed.owner = OperationOwnerId::from("seo_domain");
        assert!(verify_owner_validation(&changed).is_err());
        let mut changed = good.clone();
        changed.scope.tenant_id = "foreign-tenant".to_owned();
        assert!(verify_owner_validation(&changed).is_err());
        let mut changed = good;
        changed
            .external_inputs
            .get_mut(&PortId::from("input"))
            .unwrap()
            .payload =
            br#"{"url":"https://example.org","title":"Content","raw_text":"x","secret":true}"#
                .to_vec();
        assert!(verify_owner_validation(&changed).is_err());
    }

    #[test]
    fn validate_only_accepts_named_html_source_port() {
        let mut request = valid_owner_validation();
        let installed = SectionHtml::contract();
        let mut artifact = request
            .external_inputs
            .remove(&PortId::from("input"))
            .unwrap();
        artifact.schema = installed.inputs[&PortId::from("source")].clone();
        artifact.payload = br#"{"url":"https://example.org","html":"<h1>Fees</h1>"}"#.to_vec();
        request.operation = installed.reference.clone();
        request.contract_hash = installed.fingerprint().unwrap();
        request.input_schemas = installed.inputs.clone();
        request
            .external_inputs
            .insert(PortId::from("source"), artifact);
        verify_owner_validation(&request).unwrap();
        let artifact = request
            .external_inputs
            .remove(&PortId::from("source"))
            .unwrap();
        request
            .external_inputs
            .insert(PortId::from("input"), artifact);
        assert!(verify_owner_validation(&request).is_err());
    }

    #[test]
    fn validate_only_rejects_produced_input_before_child_start() {
        let mut request = valid_owner_validation();
        request.external_inputs.clear();
        request.produced_input_ports.insert(PortId::from("input"));
        // The generic V1 wire considers this an otherwise valid schema-only
        // request. This particular owner cannot yet attest its producer.
        request.validate_shape().unwrap();
        assert!(verify_owner_validation(&request).is_err());
    }

    #[test]
    fn owner_route_installation_is_exact_and_rejects_forged_build_id() {
        assert!(trusted_owner_catalog("dev").is_err());
        let installed = trusted_owner_catalog(&"a".repeat(40)).unwrap();
        assert_eq!(
            installed
                .catalog()
                .contract(&ClassifySourcePage::contract().reference)
                .unwrap()
                .owner
                .as_str(),
            "acquisition"
        );
        assert_eq!(
            installed
                .catalog()
                .contract(&EvaluateDomBlocks::contract().reference)
                .unwrap()
                .owner
                .as_str(),
            "acquisition"
        );
        assert!(installed
            .catalog()
            .contract(&OperationRef {
                id: "acquisition.fetch_remote".into(),
                revision: 1,
            })
            .is_none());
    }

    #[test]
    fn catalog_export_reuses_compiled_contracts_routes_and_schemas() {
        assert!(trusted_catalog_document_v3("dev").is_err());
        assert!(trusted_catalog_document_v3(&"0".repeat(40)).is_err());
        let build_id = "a".repeat(40);
        let document = trusted_catalog_document_v3(&build_id).unwrap();
        assert_eq!(document["schema_revision"], 3);
        let entries = document["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 7);
        for operation in [
            ClassifySourcePage::contract().reference,
            EvaluateDomBlocks::contract().reference,
            PrepareEntitySpanInput::contract().reference,
            SectionHtml::contract().reference,
            SectionText::contract().reference,
            ParsePdf::contract().reference,
            CompareSourceVersions::contract().reference,
        ] {
            let contract = contract(&operation).unwrap();
            let entry = entries
                .iter()
                .find(|entry| entry["contract"]["reference"]["id"] == operation.id.as_str())
                .unwrap();
            assert_eq!(entry["contract"], serde_json::to_value(&contract).unwrap());
            assert_eq!(entry["route"]["build_id"], build_id.as_str());
            assert_eq!(
                entry["route"]["workflow_type"],
                OWNER_OPERATION_CHILD_TYPE_V1
            );
            assert_eq!(entry["route"]["task_queue"], OWNER_QUEUE_V1);
            assert_eq!(
                entry["route"]["contract_hash"],
                serde_json::to_value(contract.fingerprint().unwrap()).unwrap()
            );
            assert_eq!(
                entry["owner_schema"],
                serde_json::to_value(&acquisition_owner_schemas().unwrap()[&operation]).unwrap()
            );
            assert_eq!(
                entry["parameter_schema"],
                serde_json::json!({
                    "type": "object", "additionalProperties": false
                })
            );
        }
    }
}
