//! Native V2 owner for pure semantic and independent EX-07 signal extraction.
//! Every execution uses a read-only History Activity before running its DTO
//! codec. Its receipt covers the transformation and preserves unverified
//! external provenance.

use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, OnceLock},
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use operation_protocol::{
    operation_dag_parent_workflow_id_v2, owner_child_workflow_id_v2, owner_content_hash,
    owner_validation_child_workflow_id_v1, AdmittedArtifactV1, ArtifactBinding, IdempotencyPolicy,
    OperationContract, OperationRef, OwnerInvocationV1, OwnerResultV1, OwnerValidationRequestV1,
    OwnerValidationResultV1, PinnedOwnerOperationSchemaV3, PinnedOwnerRouteV1, PortId,
    TemporalExecutionIdentityV4, TrustedRouteCatalog, OWNER_OPERATION_CHILD_TYPE_V1,
};
use seo_application::operation_adapter::knowledge_wire::{
    canonical_enrichment_contract, decode_peer_cluster, execute_canonical_enrichment,
    execute_peer_cluster, execute_peer_similarity, peer_cluster_contract,
    peer_cluster_owner_schema, peer_similarity_contract, peer_similarity_owner_schema,
    validate_enrichment_port, validate_peer_port,
};
use seo_application::operation_adapter::{
    commercial_signal_extraction_registry, execute_semantic_operation, execute_signal_operation,
    knowledge_owner_schemas, semantic_extraction_owner_schemas, semantic_extraction_registry,
    seo_signal_extraction_registry, signal_extraction_owner_schemas,
    validate_semantic_operation_input, validate_signal_operation_input,
};
use serde::Serialize;
use temporalio_client::{Client, ClientOptions, Connection, ConnectionOptions, WorkflowHistory};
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

const SEMANTIC_QUEUE: &str = "alegria-semantic-pure-owner-v1";
const ENTITY_SPANS_PRODUCED_PATCH: &str = "semantic-entity-spans-produced-v1";
static OWNER_CATALOG: OnceLock<TrustedRouteCatalog> = OnceLock::new();

/// Each queue retains its pinned contracts and schemas even when workers
/// share the same process, catalog and Temporal connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkerKind {
    Semantic,
    SeoSignals,
    CommercialSignals,
}

impl WorkerKind {
    const ALL: [Self; 3] = [Self::Semantic, Self::SeoSignals, Self::CommercialSignals];

    fn for_queue(queue: &str) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.queue() == queue)
            .context("unrecognized semantic owner queue")
    }

    fn require_enabled(self) -> Result<()> {
        ensure!(
            std::env::var(self.opt_in()).as_deref() == Ok("true"),
            "{} requires explicit {}=true",
            self.owner(),
            self.opt_in()
        );
        Ok(())
    }

    fn from_env() -> Result<Self> {
        match std::env::var("ALEGRIA_SEMANTIC_PURE_WORKER_KIND") {
            Err(std::env::VarError::NotPresent) => Ok(Self::Semantic),
            Ok(value) if value == "semantic" => Ok(Self::Semantic),
            Ok(value) if value == "seo_signals" => Ok(Self::SeoSignals),
            Ok(value) if value == "commercial_signals" => Ok(Self::CommercialSignals),
            other => anyhow::bail!("unsupported semantic pure worker kind: {other:?}"),
        }
    }

    const fn owner(self) -> &'static str {
        match self {
            Self::Semantic => "semantic_extraction",
            Self::SeoSignals => "seo_signal_extraction",
            Self::CommercialSignals => "commercial_signal_extraction",
        }
    }

    const fn queue(self) -> &'static str {
        match self {
            Self::Semantic => SEMANTIC_QUEUE,
            Self::SeoSignals => "alegria-seo-signal-pure-owner-v1",
            Self::CommercialSignals => "alegria-commercial-signal-pure-owner-v1",
        }
    }

    const fn opt_in(self) -> &'static str {
        match self {
            Self::Semantic => "ALEGRIA_ENABLE_SEMANTIC_PURE_OWNER_V1",
            Self::SeoSignals => "ALEGRIA_ENABLE_SEO_SIGNAL_PURE_OWNER_V1",
            Self::CommercialSignals => "ALEGRIA_ENABLE_COMMERCIAL_SIGNAL_PURE_OWNER_V1",
        }
    }

    fn registry(self) -> Result<seo_application::operation_adapter::OperationRegistry> {
        Ok(match self {
            Self::Semantic => semantic_extraction_registry()?,
            Self::SeoSignals => seo_signal_extraction_registry()?,
            Self::CommercialSignals => commercial_signal_extraction_registry()?,
        })
    }

    fn owner_schemas(self) -> Result<BTreeMap<OperationRef, PinnedOwnerOperationSchemaV3>> {
        let mut schemas = match self {
            Self::Semantic => {
                let mut schemas = semantic_extraction_owner_schemas()?;
                schemas.extend(knowledge_owner_schemas()?);
                let peer = peer_similarity_owner_schema()?;
                schemas.insert(peer.schema.operation.clone(), peer);
                let cluster = peer_cluster_owner_schema()?;
                schemas.insert(cluster.schema.operation.clone(), cluster);
                schemas
            }
            Self::SeoSignals | Self::CommercialSignals => signal_extraction_owner_schemas()?,
        };
        schemas.retain(|_, schema| schema.schema.owner.as_str() == self.owner());
        Ok(schemas)
    }

    fn validate(self, operation: &OperationRef, payload: &[u8]) -> Result<()> {
        ensure!(
            self.registry()?.catalog().contract(operation).is_some(),
            "operation is not installed for {}",
            self.owner()
        );
        match self {
            Self::Semantic => validate_semantic_operation_input(operation, payload)?,
            Self::SeoSignals | Self::CommercialSignals => {
                validate_signal_operation_input(operation, payload)?
            }
        }
        Ok(())
    }

    fn execute(self, operation: &OperationRef, payload: &[u8]) -> Result<Vec<u8>> {
        ensure!(
            self.registry()?.catalog().contract(operation).is_some(),
            "operation is not installed for {}",
            self.owner()
        );
        Ok(match self {
            Self::Semantic => execute_semantic_operation(operation, payload)?,
            Self::SeoSignals | Self::CommercialSignals => {
                execute_signal_operation(operation, payload)?
            }
        })
    }
}

fn fail(error: impl std::fmt::Display) -> WorkflowTermination {
    WorkflowTermination::failed_application(ApplicationFailure::non_retryable(
        std::io::Error::other(format!("semantic_owner_validation_rejected: {error}")),
    ))
}

fn installed_catalog() -> Result<&'static TrustedRouteCatalog> {
    OWNER_CATALOG
        .get()
        .context("semantic owner catalog is unavailable")
}

fn is_canonical_enrichment(operation: &OperationRef) -> bool {
    operation.revision == 1 && operation.id.as_str() == "knowledge.canonical_enrich"
}

fn is_peer_similarity(operation: &OperationRef) -> bool {
    operation == &peer_similarity_contract().reference
}

fn is_entity_spans(operation: &OperationRef) -> bool {
    operation.revision == 1 && operation.id.as_str() == "semantic.entity_spans"
}

fn supports_produced(operation: &OperationRef, spans_produced_enabled: bool) -> bool {
    (operation.revision == 1 && operation.id.as_str() == "semantic.canonicalize_mentions")
        || (spans_produced_enabled && is_entity_spans(operation))
}

fn verify_validation(
    kind: WorkerKind,
    catalog: &TrustedRouteCatalog,
    request: &OwnerValidationRequestV1,
    spans_produced_enabled: bool,
) -> Result<()> {
    request.validate_shape()?;
    let contract = catalog
        .catalog()
        .contract(&request.operation)
        .context("unknown semantic owner operation")?;
    ensure!(
        request.parent.workflow_id == operation_dag_parent_workflow_id_v2(&request.scope.run_id)
            && contract.owner.as_str() == kind.owner()
            && request.owner == contract.owner
            && request.contract_hash == contract.fingerprint()?
            && request.input_schemas == contract.inputs
            && request.command_bytes == b"{}"
            && (request.produced_input_ports.is_empty()
                || supports_produced(&request.operation, spans_produced_enabled)
                || (is_peer_similarity(&request.operation)
                    && request
                        .produced_input_ports
                        .iter()
                        .all(|port| port.as_str() == "embeddings"))),
        "semantic ValidateOnly rejected its pinned contract, settings or input binding"
    );
    let pinned = catalog.trusted_snapshot_for([&request.operation])?;
    ensure!(
        pinned.len() == 1 && pinned[0].task_queue == kind.queue(),
        "ValidateOnly cannot execute on another owner's queue"
    );
    if is_peer_similarity(&request.operation) {
        ensure!(kind == WorkerKind::Semantic, "foreign peer analysis owner");
        for (port, artifact) in &request.external_inputs {
            validate_peer_port(port, &artifact.payload, &request.scope.tenant_id)?;
        }
    } else if request.operation == peer_cluster_contract().reference {
        ensure!(
            kind == WorkerKind::Semantic,
            "foreign peer clustering owner"
        );
        let input = request
            .external_inputs
            .get(&PortId::from("input"))
            .context("peer clustering input port is absent")?;
        decode_peer_cluster(&input.payload, &request.scope.tenant_id)?;
    } else if is_canonical_enrichment(&request.operation) {
        ensure!(kind == WorkerKind::Semantic, "foreign Knowledge owner");
        let inputs = request
            .external_inputs
            .iter()
            .map(|(port, artifact)| {
                validate_enrichment_port(port, &artifact.payload)?;
                Ok((port.clone(), artifact.payload.clone()))
            })
            .collect::<Result<BTreeMap<_, _>>>()?;
        execute_canonical_enrichment(&inputs)?;
    } else {
        for artifact in request.external_inputs.values() {
            kind.validate(&request.operation, &artifact.payload)?;
        }
    }
    Ok(())
}

fn checked_input(
    kind: WorkerKind,
    catalog: &TrustedRouteCatalog,
    invocation: &OwnerInvocationV1,
    spans_produced_enabled: bool,
) -> Result<()> {
    invocation.verify_integrity(catalog)?;
    let checked = &invocation.checked_dispatch;
    ensure!(
        invocation.parent.workflow_id == operation_dag_parent_workflow_id_v2(&checked.scope.run_id)
            && checked.owner.as_str() == kind.owner()
            && catalog.route_for_dispatch(checked)?.task_queue == kind.queue()
            && checked.effects.is_empty()
            && checked.idempotency == IdempotencyPolicy::Pure
            && invocation.command_bytes == b"{}",
        "semantic owner expects a pure V2 invocation with empty settings"
    );
    if is_peer_similarity(&checked.operation) {
        ensure!(kind == WorkerKind::Semantic, "foreign peer analysis owner");
        ensure!(
            invocation.bound_inputs.len() == 2
                && invocation
                    .bound_inputs
                    .contains_key(&PortId::from("embeddings"))
                && invocation
                    .bound_inputs
                    .get(&PortId::from("policy"))
                    .is_some_and(|input| matches!(input.source, ArtifactBinding::External { .. })),
            "peer analysis requires embeddings and an explicit external policy"
        );
    } else if is_canonical_enrichment(&checked.operation) {
        ensure!(kind == WorkerKind::Semantic, "foreign Knowledge owner");
        ensure!(
            invocation.bound_inputs.len() == 2
                && invocation
                    .bound_inputs
                    .contains_key(&PortId::from("mentions"))
                && invocation
                    .bound_inputs
                    .contains_key(&PortId::from("matches"))
                && invocation
                    .bound_inputs
                    .values()
                    .all(|input| { matches!(input.source, ArtifactBinding::External { .. }) }),
            "Knowledge enrichment requires both independently admitted external ports"
        );
    } else {
        let input = invocation
            .bound_inputs
            .get(&PortId::from("input"))
            .context("semantic input port is absent")?;
        ensure!(
            matches!(input.source, ArtifactBinding::External { .. })
                || supports_produced(&checked.operation, spans_produced_enabled),
            "semantic owner cannot accept this Produced binding"
        );
    }
    Ok(())
}

fn execute_checked(
    kind: WorkerKind,
    catalog: &TrustedRouteCatalog,
    invocation: &OwnerInvocationV1,
) -> Result<OwnerResultV1> {
    let dispatch = &invocation.checked_dispatch;
    let enrichment = is_canonical_enrichment(&dispatch.operation);
    let output = PortId::from(if enrichment { "mapping" } else { "output" });
    let schema = catalog
        .catalog()
        .contract(&dispatch.operation)
        .and_then(|contract| contract.outputs.get(&output))
        .context("semantic output schema is absent")?;
    let payload = if is_peer_similarity(&dispatch.operation) {
        let inputs = invocation
            .bound_inputs
            .iter()
            .map(|(port, input)| (port.clone(), input.artifact.payload.clone()))
            .collect();
        execute_peer_similarity(&inputs, &dispatch.scope.tenant_id)?
    } else if enrichment {
        ensure!(kind == WorkerKind::Semantic, "foreign Knowledge owner");
        let inputs = invocation
            .bound_inputs
            .iter()
            .map(|(port, input)| (port.clone(), input.artifact.payload.clone()))
            .collect();
        execute_canonical_enrichment(&inputs)?
    } else {
        let input = invocation
            .bound_inputs
            .get(&PortId::from("input"))
            .context("semantic input port is absent")?;
        if dispatch.operation == peer_cluster_contract().reference {
            execute_peer_cluster(&input.artifact.payload, &dispatch.scope.tenant_id)?
        } else {
            kind.execute(&dispatch.operation, &input.artifact.payload)?
        }
    };
    let receipt = serde_json::to_vec(&(
        1u16,
        &dispatch.operation,
        &dispatch.scope,
        &dispatch.execution_key,
        owner_content_hash(&payload),
    ))?;
    let result = OwnerResultV1 {
        dispatch_execution_key: dispatch.execution_key.clone(),
        outputs: BTreeMap::from([(
            output,
            AdmittedArtifactV1 {
                schema: schema.clone(),
                scope: dispatch.scope.clone(),
                provenance: format!("{}.pure.v1:unattested_external_source", kind.owner()),
                payload,
            },
        )]),
        receipt_bytes: receipt,
    };
    result.verify_integrity(dispatch, catalog)?;
    Ok(result)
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
        let expected = owner_validation_child_workflow_id_v1(
            &request.parent,
            &request.plan_hash,
            &request.instance,
        );
        if ctx.info().workflow_id() != expected {
            return Err(fail("unexpected ValidateOnly identity"));
        }
        let spans_produced_enabled = is_entity_spans(&request.operation)
            && !request.produced_input_ports.is_empty()
            && ctx.patched(ENTITY_SPANS_PRODUCED_PATCH);
        verify_validation(
            WorkerKind::for_queue(ctx.info().task_queue()).map_err(fail)?,
            installed_catalog().map_err(fail)?,
            &request,
            spans_produced_enabled,
        )
        .map_err(|_| {
            let diagnostic =
                operation_protocol::owner_failure_diagnostic::OwnerFailureDiagnosticV1::validation_rejected();
            WorkflowTermination::failed_application(ApplicationFailure::non_retryable(
                std::io::Error::other(diagnostic.temporal_message()),
            ))
        })?;
        OwnerValidationResultV1::accepted(&request).map_err(fail)
    }
}

#[workflow]
struct AlegriaOwnerOperationV1Workflow {
    invocation: OwnerInvocationV1,
}

#[workflow_methods]
impl AlegriaOwnerOperationV1Workflow {
    #[init]
    fn new(_ctx: &WorkflowContextView, invocation: OwnerInvocationV1) -> Self {
        Self { invocation }
    }

    #[run]
    async fn run(ctx: &mut WorkflowContext<Self>) -> WorkflowResult<OwnerResultV1> {
        let invocation = ctx.state(|state| state.invocation.clone());
        let catalog = installed_catalog().map_err(fail)?;
        let spans_produced_enabled = is_entity_spans(&invocation.checked_dispatch.operation)
            && invocation
                .bound_inputs
                .values()
                .any(|bound| matches!(bound.source, ArtifactBinding::Produced { .. }))
            && ctx.patched(ENTITY_SPANS_PRODUCED_PATCH);
        let kind = WorkerKind::for_queue(ctx.info().task_queue()).map_err(fail)?;
        checked_input(kind, catalog, &invocation, spans_produced_enabled).map_err(fail)?;
        if ctx.info().workflow_id()
            != owner_child_workflow_id_v2(&invocation.checked_dispatch.execution_key)
        {
            return Err(fail("unexpected operation Child identity"));
        }
        let mut options = ActivityOptions::start_to_close_timeout(Duration::from_secs(15));
        options.close_timeouts = ActivityCloseTimeouts::ScheduleAndStartToClose {
            schedule_to_close: Duration::from_secs(45),
            start_to_close: Duration::from_secs(15),
        };
        // A Child can reach its Activity before the parent observes its start.
        options.retry_policy = Some(RetryPolicy::builder().maximum_attempts(3).build());
        ctx.execute_activity(
            SemanticHistoryActivities::attest_semantic_owner_history_v1,
            invocation.clone(),
            options,
        )
        .await?;
        execute_checked(kind, catalog, &invocation).map_err(fail)
    }
}

struct SemanticHistoryActivities {
    client: Client,
    namespace: String,
}

#[activities]
impl SemanticHistoryActivities {
    #[activity]
    async fn attest_semantic_owner_history_v1(
        self: Arc<Self>,
        ctx: ActivityContext,
        invocation: OwnerInvocationV1,
    ) -> Result<(), ActivityError> {
        self.verify_history(&ctx, &invocation).await.map_err(|_| {
            ActivityError::application(ApplicationFailure::new(std::io::Error::other(
                "semantic_owner_history_unverified",
            )))
        })
    }
}

impl SemanticHistoryActivities {
    async fn verify_history(
        &self,
        ctx: &ActivityContext,
        invocation: &OwnerInvocationV1,
    ) -> Result<()> {
        let catalog = installed_catalog()?;
        // The operation Workflow records the patch before it schedules this Activity.
        let kind = WorkerKind::for_queue(&ctx.info().task_queue)?;
        checked_input(kind, catalog, invocation, true)?;
        let info = ctx.info();
        ensure!(
            info.workflow_type.as_deref() == Some(OWNER_OPERATION_CHILD_TYPE_V1),
            "History attestation belongs to the semantic owner Child"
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
        temporal_owner_history::attest_owner_invocation(
            &self.client,
            &self.namespace,
            invocation,
            &execution,
            catalog,
        )
        .await
    }
}

#[derive(Serialize)]
struct CatalogDocument {
    schema_revision: u16,
    entries: Vec<CatalogEntry>,
}

#[derive(Serialize)]
struct CatalogEntry {
    contract: OperationContract,
    route: PinnedOwnerRouteV1,
    parameter_schema: EmptyParameterSchema,
    owner_schema: PinnedOwnerOperationSchemaV3,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EmptyParameterSchema {
    #[serde(rename = "type")]
    kind: &'static str,
    additional_properties: bool,
}

fn build_catalog(
    kind: WorkerKind,
    build_id: &str,
) -> Result<(TrustedRouteCatalog, CatalogDocument)> {
    ensure!(
        build_id.len() == 40
            && build_id.bytes().all(|byte| byte.is_ascii_hexdigit())
            && build_id.bytes().any(|byte| byte != b'0'),
        "WORKER_BUILD_ID must be a nonzero 40-hex source SHA"
    );
    let registry = kind.registry()?;
    let mut schemas = kind.owner_schemas()?;
    let mut catalog = TrustedRouteCatalog::default();
    let mut entries = Vec::new();
    let mut contracts: Vec<_> = registry.catalog().contracts().cloned().collect();
    if kind == WorkerKind::Semantic {
        contracts.push(canonical_enrichment_contract());
        contracts.push(peer_similarity_contract());
        contracts.push(peer_cluster_contract());
    }
    contracts.sort_by(|left, right| left.reference.cmp(&right.reference));
    for contract in &contracts {
        ensure!(
            contract.owner.as_str() == kind.owner(),
            "pure owner must not export a different owner's contract"
        );
        let owner_schema = schemas
            .remove(&contract.reference)
            .context("compiled semantic DTO schema missing")?;
        owner_schema.validate(contract)?;
        let route = PinnedOwnerRouteV1 {
            operation: contract.reference.clone(),
            owner: contract.owner.clone(),
            contract_hash: contract.fingerprint()?,
            workflow_type: OWNER_OPERATION_CHILD_TYPE_V1.to_owned(),
            task_queue: kind.queue().to_owned(),
            build_id: build_id.to_owned(),
        };
        catalog.register(contract.clone(), route.clone())?;
        entries.push(CatalogEntry {
            contract: contract.clone(),
            route,
            parameter_schema: EmptyParameterSchema {
                kind: "object",
                additional_properties: false,
            },
            owner_schema,
        });
    }
    ensure!(
        schemas.is_empty() && !entries.is_empty(),
        "selected semantic owner has no complete compiled catalog"
    );
    Ok((
        catalog,
        CatalogDocument {
            schema_revision: 3,
            entries,
        },
    ))
}

async fn run_workers(kinds: &[WorkerKind]) -> Result<()> {
    for kind in kinds {
        kind.require_enabled()?;
    }
    let namespace = std::env::var("TEMPORAL_NAMESPACE")?;
    ensure!(
        !namespace.is_empty() && namespace.trim() == namespace,
        "invalid Temporal namespace"
    );
    let endpoint = url::Url::parse(&std::env::var("TEMPORAL_URL")?)?;
    let connection = Connection::connect(
        ConnectionOptions::new(endpoint)
            .identity(format!(
                "alegria-{}-pure-owner:{}",
                if kinds.len() == 1 {
                    kinds[0].owner()
                } else {
                    "semantic-group"
                },
                std::process::id()
            ))
            .build(),
    )
    .await?;
    let client = Client::new(connection, ClientOptions::new(namespace.clone()).build())
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    let runtime = Runtime::from_current_tokio(
        RuntimeOptions::builder()
            .build()
            .map_err(|error| anyhow::anyhow!("{error}"))?,
    )?;
    // Build every poller before starting any queue. A startup error must fail the group.
    let mut workers = Vec::with_capacity(kinds.len());
    for kind in kinds {
        let mut options = WorkerOptions::new(kind.queue())
            .register_activities(SemanticHistoryActivities {
                client: client.clone(),
                namespace: namespace.clone(),
            })
            .build();
        options.register_workflow::<AlegriaOwnerValidateV1Workflow>()?;
        options.register_workflow::<AlegriaOwnerOperationV1Workflow>()?;
        workers.push(
            Worker::new(&runtime, client.clone(), options)
                .map_err(|error| anyhow::anyhow!("{error}"))?,
        );
    }
    futures::future::try_join_all(workers.iter_mut().map(|worker| worker.run())).await?;
    Ok(())
}

/// Docker readiness is only a local configuration and Temporal dependency
/// probe. It does not start a Workflow, issue a grant or assert Access admission.
async fn check_owner_dependency_health(kind: WorkerKind) -> Result<()> {
    kind.require_enabled()?;
    let namespace = std::env::var("TEMPORAL_NAMESPACE")?;
    ensure!(
        !namespace.is_empty() && namespace.trim() == namespace,
        "invalid Temporal namespace"
    );
    let endpoint = url::Url::parse(&std::env::var("TEMPORAL_URL")?)?;
    let host = endpoint.host_str().context("Temporal URL host missing")?;
    let port = endpoint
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

fn runtime_catalog(kinds: &[WorkerKind], build_id: &str) -> Result<TrustedRouteCatalog> {
    let Some(path) = std::env::var_os("TEMPORAL_OPERATION_DAG_CATALOG_PATH") else {
        ensure!(
            kinds.len() == 1,
            "shared queues require a trusted operation catalog"
        );
        return Ok(build_catalog(kinds[0], build_id)?.0);
    };
    let bundle = trusted_owner_catalog::load_trusted_owner_bundle(Path::new(&path))?;
    for &kind in kinds {
        let (compiled, document) = build_catalog(kind, build_id)?;
        let schemas = document
            .entries
            .iter()
            .map(|entry| (entry.contract.reference.clone(), entry.owner_schema.clone()))
            .collect();
        bundle.verify_compiled_owner_routes(&compiled, &schemas)?;
    }
    Ok(bundle.routes)
}

async fn replay_history(path: &Path, kind: WorkerKind) -> Result<()> {
    let history = WorkflowHistory::from_json(&std::fs::read(path)?)
        .map_err(|error| anyhow::anyhow!("invalid semantic owner History: {error}"))?;
    let mut options = WorkflowReplayerOptions::new()
        .namespace("default".to_owned())
        .task_queue(kind.queue().to_owned())
        .build();
    options.register_workflow::<AlegriaOwnerValidateV1Workflow>()?;
    options.register_workflow::<AlegriaOwnerOperationV1Workflow>()?;
    WorkflowReplayer::new(options)
        .map_err(|error| anyhow::anyhow!("{error}"))?
        .replay_workflow(history)
        .await
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    println!(
        "CI_TEMPORAL_SEMANTIC_PURE_OWNER_REPLAY=PASS owner={}",
        kind.owner()
    );
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let kind = WorkerKind::from_env()?;
    let build_id = std::env::var("WORKER_BUILD_ID")?;
    let mut args = std::env::args_os().skip(1);
    let flag = args.next();
    if flag.as_deref() == Some(std::ffi::OsStr::new("--export-trusted-catalog-v3")) {
        ensure!(args.next().is_none(), "unexpected catalog export argument");
        let (_, document) = build_catalog(kind, &build_id)?;
        println!("{}", serde_json::to_string(&document)?);
        return Ok(());
    }
    let grouped = flag.as_deref() == Some(std::ffi::OsStr::new("--serve-all"));
    let kinds = if grouped {
        ensure!(
            args.next().is_none()
                && std::env::var_os("ALEGRIA_SEMANTIC_PURE_WORKER_KIND").is_none(),
            "--serve-all cannot select an individual semantic worker"
        );
        &WorkerKind::ALL[..]
    } else {
        std::slice::from_ref(&kind)
    };
    OWNER_CATALOG
        .set(runtime_catalog(kinds, &build_id)?)
        .map_err(|_| anyhow::anyhow!("semantic catalog already initialized"))?;
    if grouped {
        return run_workers(kinds).await;
    }
    if flag.as_deref() == Some(std::ffi::OsStr::new("--healthcheck")) {
        ensure!(args.next().is_none(), "unexpected healthcheck argument");
        return check_owner_dependency_health(kind).await;
    }
    if let Some(flag) = flag {
        ensure!(flag == "--replay-history", "unknown semantic owner command");
        let path = args.next().context("missing History path")?;
        ensure!(args.next().is_none(), "unexpected replay argument");
        return replay_history(Path::new(&path), kind).await;
    }
    run_workers(kinds).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_identity_is_unique_and_never_defaults_to_semantic() {
        for kind in WorkerKind::ALL {
            assert_eq!(WorkerKind::for_queue(kind.queue()).unwrap(), kind);
            assert!(WorkerKind::for_queue(kind.owner()).is_err());
        }
        assert!(WorkerKind::for_queue("").is_err());
    }

    #[test]
    fn each_pure_owner_exports_only_its_own_pinned_v3_routes() {
        let cases: &[(WorkerKind, &[(&str, u32)])] = &[
            (
                WorkerKind::Semantic,
                &[
                    ("knowledge.canonical_enrich", 1),
                    ("knowledge.peers.cluster", 1),
                    ("knowledge.vector_similarity.analyze", 1),
                    ("semantic.canonicalize_mentions", 1),
                    ("semantic.canonicalize_mentions", 2),
                    ("semantic.editorial_topics", 1),
                    ("semantic.entity_spans", 1),
                    ("semantic.entity_spans", 2),
                    ("semantic.layer_route", 1),
                    ("semantic.operational_entities", 1),
                ],
            ),
            (WorkerKind::SeoSignals, &[("semantic.seo_signals", 1)]),
            (
                WorkerKind::CommercialSignals,
                &[("semantic.commercial_signals", 1)],
            ),
        ];
        for (kind, expected) in cases {
            let (trusted, document) = build_catalog(*kind, &"a".repeat(40)).unwrap();
            assert_eq!(document.schema_revision, 3);
            let references: Vec<_> = document
                .entries
                .iter()
                .map(|entry| {
                    let reference = &entry.contract.reference;
                    (reference.id.as_str(), reference.revision)
                })
                .collect();
            assert_eq!(references.as_slice(), *expected);
            for entry in &document.entries {
                assert_eq!(entry.contract.owner.as_str(), kind.owner());
                assert_eq!(entry.route.owner.as_str(), kind.owner());
                assert_eq!(entry.route.task_queue, kind.queue());
                assert_eq!(entry.route.build_id, "a".repeat(40));
                assert_eq!(
                    entry.route.contract_hash,
                    entry.contract.fingerprint().unwrap()
                );
                entry.owner_schema.validate(&entry.contract).unwrap();
                assert_eq!(
                    trusted.catalog().contract(&entry.contract.reference),
                    Some(&entry.contract)
                );
            }
        }
    }

    #[test]
    fn knowledge_enrichment_uses_two_ports_and_is_not_a_signal_owner() {
        let (_, document) = build_catalog(WorkerKind::Semantic, &"a".repeat(40)).unwrap();
        let entry = document
            .entries
            .iter()
            .find(|entry| is_canonical_enrichment(&entry.contract.reference))
            .unwrap();
        assert_eq!(entry.contract.inputs.len(), 2);
        assert!(entry
            .contract
            .inputs
            .contains_key(&PortId::from("mentions")));
        assert!(entry.contract.inputs.contains_key(&PortId::from("matches")));
        assert!(entry
            .contract
            .outputs
            .contains_key(&PortId::from("mapping")));
        assert!(entry.contract.effects.is_empty());
        assert!(!supports_produced(&entry.contract.reference, true));
        for kind in [WorkerKind::SeoSignals, WorkerKind::CommercialSignals] {
            let (_, document) = build_catalog(kind, &"a".repeat(40)).unwrap();
            assert!(document
                .entries
                .iter()
                .all(|entry| !is_canonical_enrichment(&entry.contract.reference)));
        }
        let inputs = BTreeMap::from([
            ("mentions".into(), br#"{"mappings":[]}"#.to_vec()),
            (
                "matches".into(),
                br#"{"collection":"kb_canonical_4","embedding_model":"voyage-4-large","groups":[]}"#
                    .to_vec(),
            ),
        ]);
        assert_eq!(
            execute_canonical_enrichment(&inputs).unwrap(),
            br#"{"mappings":[]}"#
        );
    }

    #[test]
    fn signal_owners_have_distinct_typed_codecs_and_reject_ambiguous_json() {
        let seo = OperationRef {
            id: "semantic.seo_signals".into(),
            revision: 1,
        };
        let commercial = OperationRef {
            id: "semantic.commercial_signals".into(),
            revision: 1,
        };
        let input = br#"{"section_id":"s1","raw_text":"SEO SERP keyword, service price"}"#;
        WorkerKind::SeoSignals.validate(&seo, input).unwrap();
        WorkerKind::CommercialSignals
            .validate(&commercial, input)
            .unwrap();
        assert!(WorkerKind::Semantic.validate(&seo, input).is_err());
        assert!(WorkerKind::SeoSignals.validate(&commercial, input).is_err());
        assert!(WorkerKind::CommercialSignals.validate(&seo, input).is_err());
        let seo_result = WorkerKind::SeoSignals.execute(&seo, input).unwrap();
        let commercial_result = WorkerKind::CommercialSignals
            .execute(&commercial, input)
            .unwrap();
        assert!(String::from_utf8_lossy(&seo_result).contains("keyword_signal"));
        assert!(String::from_utf8_lossy(&seo_result).contains("ranking_signal"));
        assert!(String::from_utf8_lossy(&commercial_result).contains("service_offer"));
        assert!(String::from_utf8_lossy(&commercial_result).contains("commercial_price"));
        assert_ne!(seo_result, commercial_result);
        for malformed in [
            br#"{"section_id":"x","section_id":"forged","raw_text":"SEO"}"#.as_slice(),
            br#"{"section_id":"x","raw_text":"SEO","hidden":true}"#.as_slice(),
            br#"[]"#.as_slice(),
        ] {
            assert!(WorkerKind::SeoSignals.validate(&seo, malformed).is_err());
            assert!(WorkerKind::CommercialSignals
                .validate(&commercial, malformed)
                .is_err());
        }
        assert!(WorkerKind::Semantic.execute(&seo, input).is_err());
    }
}
