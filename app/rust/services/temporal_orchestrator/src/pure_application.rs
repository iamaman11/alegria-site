//! Provider-free application operations shared by native transport adapters.
//! No stdin/stdout, environment reads, HTTP, or provider selection belongs here.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    time::{Duration, Instant},
};

use crate::native_policy::NativePolicy;
use anyhow::{Context, Result};
use futures_util::StreamExt;
use operation_protocol::{
    compile_inline_pure_recipe, compile_inline_pure_step_v1, compile_unadmitted_inline_recipe,
    compile_unadmitted_inline_step_v1, operation_dag_parent_workflow_id_v2, InlinePureRecipe,
    InlinePureRecipeError, InlinePureRecipeStep, InlinePureSource, InlinePureStepV1Error,
    OperationDagReceiptV1, OperationDagRunV6, OperationRef, PlanHash, PortId, TrustedRouteCatalog,
    INLINE_RECIPE_MAX_LITERAL_BYTES, OPERATION_DAG_PARENT_QUEUE_V2, OPERATION_DAG_PARENT_TYPE_V2,
};
use serde::Serialize;
use temporalio_client::{
    Client, ClientOptions, Connection, ConnectionOptions, UntypedWorkflow,
    WorkflowGetResultOptions, WorkflowIdConflictPolicy, WorkflowIdReusePolicy, WorkflowListOptions,
    WorkflowStartOptions,
};
use temporalio_common::data_converters::{PayloadConverter, RawValue};
use tokio::time::timeout;
use url::Url;
use uuid::Uuid;

use trusted_owner_catalog::{
    load_trusted_owner_bundle, TrustedDeclarationKindV1, TrustedOperationDeclarationV1,
    TrustedOperationReadinessV1, TrustedOwnerCatalog,
};

mod history;
mod owner_schema_view;

use owner_schema_view::OwnerSchemaView;

/// Validated caller correlation; the installed tenant is not request-controlled.
pub(super) struct RequestId(String);

impl RequestId {
    pub(super) fn parse(value: &str) -> Result<Self, PureApplicationError> {
        if !operation_protocol::signed_native_mcp_v1::valid_run_correlation(value) {
            return Err(PureApplicationError::InvalidRequestId);
        }
        Ok(Self(value.to_owned()))
    }

    pub(super) fn new() -> Self {
        Self(Uuid::new_v4().to_string())
    }

    pub(super) fn as_str(&self) -> &str {
        &self.0
    }
}

/// Tenant scope belongs to the installed configuration, never the request.
#[derive(Clone)]
pub(super) struct TenantId(String);

impl TenantId {
    pub(super) fn parse(value: &str) -> Result<Self, PureApplicationError> {
        if value.is_empty()
            || value.len() > 128
            || value.trim() != value
            || !value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
        {
            return Err(PureApplicationError::InvalidTenant);
        }
        Ok(Self(value.to_owned()))
    }

    pub(super) fn as_str(&self) -> &str {
        &self.0
    }
}

/// One immutable installation-owned catalog snapshot for discovery, structural
/// validation and authoring. No request can replace this trust root.
pub(super) struct PureApplication {
    tenant: TenantId,
    catalog: TrustedOwnerCatalog,
}

#[derive(Serialize)]
pub(super) struct PureCatalogSnapshot {
    operations: Vec<TrustedOperationDeclarationV1>,
    operation_readiness: Vec<TrustedOperationReadinessV1>,
    readiness: &'static str,
}

#[derive(Serialize)]
pub(super) struct PureCatalogOperation {
    operation: TrustedOperationDeclarationV1,
    operation_readiness: TrustedOperationReadinessV1,
    owner_schema: Option<OwnerSchemaView>,
    structural_port_compatibility: Option<operation_protocol::OperationPortCompatibilityV1>,
    native_single_input: Option<NativeSingleInput>,
    #[serde(skip_serializing_if = "Option::is_none")]
    native_command_scope_path: Option<Vec<String>>,
    readiness: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum NativeSingleInputShape {
    OwnerDto,
    PortObjects,
}

#[derive(Serialize)]
struct NativeSingleInput {
    shape: NativeSingleInputShape,
    input_ports: BTreeMap<PortId, operation_protocol::ArtifactSchema>,
    output_ports: BTreeMap<PortId, operation_protocol::ArtifactSchema>,
    /// Upper bound before command-envelope and serialized DAG overhead.
    max_canonical_input_json_bytes: usize,
    max_command_json_bytes: usize,
    max_serialized_dag_input_bytes: usize,
    max_serialized_dag_result_bytes: usize,
}

impl NativeSingleInput {
    fn from_contract(contract: &operation_protocol::OperationContract) -> Self {
        Self {
            shape: if contract.inputs.len() == 1 {
                NativeSingleInputShape::OwnerDto
            } else {
                NativeSingleInputShape::PortObjects
            },
            input_ports: contract.inputs.clone(),
            output_ports: contract.outputs.clone(),
            max_canonical_input_json_bytes: INLINE_RECIPE_MAX_LITERAL_BYTES,
            max_command_json_bytes:
                operation_protocol::signed_native_mcp_v1::NATIVE_MCP_MAX_PAYLOAD_BYTES,
            max_serialized_dag_input_bytes: operation_protocol::DAG_MAX_INPUT_BYTES,
            max_serialized_dag_result_bytes: operation_protocol::DAG_MAX_RESULT_BYTES,
        }
    }
}

/// Read-only explanation derived from the exact compiled node and its pinned
/// owner contract. No DTO bytes, credentials or provider requests are exposed.
#[derive(Serialize)]
struct PlannedStepView {
    node: operation_protocol::OperationNode,
    owner: operation_protocol::OperationOwnerId,
    idempotency: operation_protocol::IdempotencyPolicy,
    invalidates: BTreeSet<operation_protocol::ArtifactTypeId>,
    input_schemas: BTreeMap<PortId, operation_protocol::ArtifactSchema>,
    output_schemas: BTreeMap<PortId, operation_protocol::ArtifactSchema>,
}

impl PlannedStepView {
    fn from_contract(
        node: &operation_protocol::OperationNode,
        contract: &operation_protocol::OperationContract,
    ) -> Self {
        Self {
            node: node.clone(),
            owner: contract.owner.clone(),
            idempotency: contract.idempotency,
            invalidates: contract.invalidates.clone(),
            input_schemas: contract.inputs.clone(),
            output_schemas: contract.outputs.clone(),
        }
    }
}

#[derive(Serialize)]
pub(super) struct PureValidation {
    validation_level: &'static str,
    step_count: usize,
    plan_hash: PlanHash,
    planned_steps: Vec<PlannedStepView>,
    owner_dto_validated: bool,
    owner_validation: &'static str,
    execution_started: bool,
    domain_outcome: &'static str,
    required_effects: std::collections::BTreeSet<operation_protocol::EffectId>,
    effect_policy: &'static str,
}

impl PureValidation {
    fn from_run(
        run: &OperationDagRunV6,
        catalog: &operation_protocol::ContractCatalog,
    ) -> Result<Self, PureApplicationError> {
        let planned_steps = run
            .plan
            .nodes
            .iter()
            .map(|node| {
                let contract = catalog
                    .contract(&node.operation)
                    .ok_or(PureApplicationError::OperationNotInstalled)?;
                Ok(PlannedStepView::from_contract(node, contract))
            })
            .collect::<Result<Vec<_>, PureApplicationError>>()?;
        Ok(Self {
            validation_level: "installed_contract_and_dag_structure_only",
            step_count: run.plan.nodes.len(),
            plan_hash: run.plan.hash.clone(),
            planned_steps,
            owner_dto_validated: false,
            owner_validation: "not_performed",
            execution_started: false,
            domain_outcome: "not_evaluated",
            required_effects: run.plan.allowed_effects.clone(),
            effect_policy: if run.plan.allowed_effects.is_empty() {
                "not_required"
            } else {
                "not_evaluated"
            },
        })
    }
}

impl PureApplication {
    pub(super) fn load(tenant: TenantId, path: &Path) -> Result<Self, PureApplicationError> {
        let catalog =
            load_trusted_owner_bundle(path).map_err(PureApplicationError::CatalogUnavailable)?;
        Ok(Self { tenant, catalog })
    }

    pub(super) fn tenant(&self) -> &TenantId {
        &self.tenant
    }

    pub(super) fn input_schema(
        &self,
        operation: &OperationRef,
        port: &PortId,
    ) -> Option<&operation_protocol::ArtifactSchema> {
        self.catalog
            .routes
            .catalog()
            .contract(operation)?
            .inputs
            .get(port)
    }

    pub(super) fn list_operations(&self) -> Result<PureCatalogSnapshot, PureApplicationError> {
        Ok(PureCatalogSnapshot {
            operations: self
                .catalog
                .operation_declarations()
                .map_err(PureApplicationError::CatalogUnavailable)?,
            operation_readiness: self
                .catalog
                .operation_readiness_declarations()
                .map_err(PureApplicationError::CatalogUnavailable)?,
            readiness: "declarations_only; live_temporal_owner_and_history_not_assessed",
        })
    }

    pub(super) fn get_operation(
        &self,
        operation: &OperationRef,
    ) -> Result<PureCatalogOperation, PureApplicationError> {
        let declaration = self
            .catalog
            .operation_declaration(operation)
            .map_err(PureApplicationError::CatalogUnavailable)?
            .ok_or(PureApplicationError::OperationNotInstalled)?;
        let readiness = self
            .catalog
            .operation_readiness(operation)
            .map_err(PureApplicationError::CatalogUnavailable)?
            .ok_or(PureApplicationError::OperationNotInstalled)?;
        Ok(PureCatalogOperation {
            operation: declaration,
            operation_readiness: readiness,
            owner_schema: self
                .catalog
                .owner_schema(operation)
                .map(OwnerSchemaView::from_pin)
                .transpose()
                .map_err(PureApplicationError::CatalogUnavailable)?,
            structural_port_compatibility: self
                .catalog
                .routes
                .catalog()
                .port_compatibility(operation),
            native_single_input: self
                .catalog
                .routes
                .catalog()
                .contract(operation)
                .map(NativeSingleInput::from_contract),
            native_command_scope_path: self
                .catalog
                .routes
                .native_command_scope_path(operation)
                .map(<[String]>::to_vec),
            readiness: "declaration_only; runtime_not_attested",
        })
    }

    /// Inspect any installed recipe without creating an executable capability.
    pub(super) fn validate_structure(
        &self,
        request_id: &RequestId,
        request: &PureRequest,
    ) -> Result<PureValidation, PureApplicationError> {
        PureValidation::from_run(
            &self.compile_structure(request_id, request)?,
            self.catalog.routes.catalog(),
        )
    }

    pub(super) fn validate_scheduled_structure(
        &self,
        request_id: &RequestId,
        recipe: &InlinePureRecipe,
    ) -> Result<PureValidation, PureApplicationError> {
        let recipe = recipe.bind_scheduled_scope(
            &self.catalog.routes,
            self.tenant.as_str(),
            request_id.as_str(),
            request_id.as_str(),
        )?;
        self.validate_structure(request_id, &PureRequest::Recipe(recipe))
    }

    fn compile_structure(
        &self,
        request_id: &RequestId,
        request: &PureRequest,
    ) -> Result<OperationDagRunV6, PureApplicationError> {
        let (run, _) = match request {
            PureRequest::Single { .. } => {
                return compile_single_request(
                    &self.catalog.routes,
                    self.tenant.as_str(),
                    request_id.as_str(),
                    request,
                    false,
                );
            }
            PureRequest::Recipe(recipe) => compile_unadmitted_inline_recipe(
                &self.catalog.routes,
                self.tenant.as_str(),
                request_id.as_str(),
                recipe,
            )?,
        };
        Ok(run)
    }

    /// The compiled run is not an authorization. The shared execute()
    /// applies the installed policy automatically when effects are required.
    pub(super) fn prepare_execution(
        &self,
        request_id: &RequestId,
        request: &PureRequest,
    ) -> Result<PreparedRun, PureApplicationError> {
        let run = self.compile_structure(request_id, request)?;
        for node in &run.plan.nodes {
            use trusted_owner_catalog::NativeStartModeV1;
            match self.catalog.native_start_mode(&node.operation) {
                Some(NativeStartModeV1::Pure | NativeStartModeV1::InstalledPolicy) => {}
                Some(NativeStartModeV1::Unavailable) => {
                    return Err(PureApplicationError::NativeAdmissionNotInstalled);
                }
                None => return Err(PureApplicationError::OperationNotInstalled),
            }
        }
        Ok(PreparedRun(run))
    }

    pub(super) fn prepare_scheduled_execution(
        &self,
        schedule_id: &RequestId,
        occurrence_id: &RequestId,
        recipe: &InlinePureRecipe,
    ) -> Result<PreparedRun, PureApplicationError> {
        let recipe = recipe.bind_scheduled_scope(
            &self.catalog.routes,
            self.tenant.as_str(),
            schedule_id.as_str(),
            occurrence_id.as_str(),
        )?;
        self.prepare_execution(occurrence_id, &PureRequest::Recipe(recipe))
    }

    pub(super) fn prepare(
        &self,
        request_id: &RequestId,
        request: &PureRequest,
    ) -> Result<PreparedRun, PureApplicationError> {
        let (run, _) = match request {
            PureRequest::Single { .. } => {
                return compile_single_request(
                    &self.catalog.routes,
                    self.tenant.as_str(),
                    request_id.as_str(),
                    request,
                    true,
                )
                .map(PreparedRun);
            }
            PureRequest::Recipe(recipe) => compile_inline_pure_recipe(
                &self.catalog.routes,
                self.tenant.as_str(),
                request_id.as_str(),
                recipe,
            )?,
        };
        Ok(PreparedRun(run))
    }
}

/// Author one node for every installed operation, including multiple
/// inputs/outputs. Preserve the existing single-port layout and use the
/// very same recipe compiler for all other declared port sets.
fn compile_single_request(
    installed: &TrustedRouteCatalog,
    tenant: &str,
    run_id: &str,
    request: &PureRequest,
    pure_only: bool,
) -> Result<OperationDagRunV6, PureApplicationError> {
    let PureRequest::Single {
        operation,
        input,
        port_inputs,
    } = request
    else {
        return Err(PureApplicationError::SingleCompile(
            InlinePureStepV1Error::InvalidInput,
        ));
    };
    let contract = installed
        .catalog()
        .contract(operation)
        .ok_or(PureApplicationError::OperationNotInstalled)?;
    if contract.inputs.len() == 1 && contract.outputs.len() == 1 {
        let (run, _) = if pure_only {
            compile_inline_pure_step_v1(installed, tenant, run_id, operation, input)?
        } else {
            compile_unadmitted_inline_step_v1(installed, tenant, run_id, operation, input)?
        };
        return Ok(run);
    }

    let inputs = if contract.inputs.len() == 1 {
        BTreeMap::from([(
            contract.inputs.keys().next().expect("one input").clone(),
            InlinePureSource::Literal {
                payload: input.clone(),
            },
        )])
    } else {
        port_inputs
            .as_ref()
            .ok_or(PureApplicationError::RecipeCompile(
                InlinePureRecipeError::InvalidBinding,
            ))?
            .iter()
            .map(|(port, payload)| {
                (
                    port.clone(),
                    InlinePureSource::Literal {
                        payload: payload.clone(),
                    },
                )
            })
            .collect()
    };
    let recipe = InlinePureRecipe {
        steps: vec![InlinePureRecipeStep {
            id: "one_step".into(),
            operation: operation.clone(),
            inputs,
            after: BTreeSet::new(),
        }],
    };
    let (run, _) = if pure_only {
        compile_inline_pure_recipe(installed, tenant, run_id, &recipe)?
    } else {
        compile_unadmitted_inline_recipe(installed, tenant, run_id, &recipe)?
    };
    Ok(run)
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum DiagnosticCheck {
    Verified,
    Unavailable,
    TimedOut,
    NotAssessed,
}

#[derive(Serialize)]
pub(super) struct PureRuntimeDiagnostic {
    catalog: DiagnosticCheck,
    declared_operations: Option<usize>,
    pinned_routes: Option<usize>,
    temporal_configuration: DiagnosticCheck,
    temporal_namespace_read: DiagnosticCheck,
    temporal_probe_elapsed_ms: Option<u64>,
    owner_runtime: DiagnosticCheck,
    owner_history: DiagnosticCheck,
    user_acceptance: DiagnosticCheck,
}

/// Independent read-only checks. Visibility access is not owner readiness.
pub(super) async fn diagnostics(
    application: Option<&PureApplication>,
    config: Option<&TemporalConfig>,
) -> PureRuntimeDiagnostic {
    let declarations = application.and_then(|app| app.catalog.operation_declarations().ok());
    let mut report = PureRuntimeDiagnostic {
        catalog: if declarations.is_some() {
            DiagnosticCheck::Verified
        } else {
            DiagnosticCheck::Unavailable
        },
        declared_operations: declarations.as_ref().map(Vec::len),
        pinned_routes: declarations.as_ref().map(|rows| {
            rows.iter()
                .filter(|row| row.declaration == TrustedDeclarationKindV1::PinnedRoute)
                .count()
        }),
        temporal_configuration: if config.is_some() {
            DiagnosticCheck::Verified
        } else {
            DiagnosticCheck::Unavailable
        },
        temporal_namespace_read: DiagnosticCheck::NotAssessed,
        temporal_probe_elapsed_ms: None,
        owner_runtime: DiagnosticCheck::NotAssessed,
        owner_history: DiagnosticCheck::NotAssessed,
        user_acceptance: DiagnosticCheck::NotAssessed,
    };
    if let Some(config) = config {
        let start = Instant::now();
        let observed = timeout(Duration::from_secs(3), async {
            let client = config.connect().await?;
            let mut rows =
                client.list_workflows("", WorkflowListOptions::builder().limit(1).build());
            if let Some(row) = rows.next().await {
                row.context("Temporal namespace visibility read failed")?;
            }
            Ok::<(), anyhow::Error>(())
        })
        .await;
        report.temporal_namespace_read = match observed {
            Ok(Ok(())) => DiagnosticCheck::Verified,
            Ok(Err(_)) => DiagnosticCheck::Unavailable,
            Err(_) => DiagnosticCheck::TimedOut,
        };
        report.temporal_probe_elapsed_ms =
            Some(start.elapsed().as_millis().min(u128::from(u64::MAX)) as u64);
    }
    report
}

pub(super) async fn observe(
    client: Client,
    config: &TemporalConfig,
    request_id: &RequestId,
    tenant: &TenantId,
    policy: Option<&NativePolicy>,
) -> Result<history::PureRunObservation, PureApplicationError> {
    history::observe(client, config, request_id.as_str(), tenant.as_str(), policy)
        .await
        .map_err(|error| {
            error
                .downcast::<PureApplicationError>()
                .unwrap_or_else(PureApplicationError::HistoryUnavailable)
        })
}

#[cfg(feature = "native-policy")]
pub(super) async fn read_paid_archive(
    client: Client,
    config: &TemporalConfig,
    request_id: &RequestId,
    tenant: &TenantId,
    policy: &NativePolicy,
    application: &PureApplication,
    request: crate::native_policy::ArchiveReadRequest,
) -> Result<crate::native_policy::VerifiedArchivePage> {
    let (proof, child_run_id) = history::attest_archive_owner(
        client,
        config,
        request_id.as_str(),
        tenant.as_str(),
        policy,
        &application.catalog.routes,
        &request.archive_page.step,
    )
    .await?;
    policy
        .read_paid_archive(request, &proof, &child_run_id)
        .await
}

pub(super) async fn cancel(
    client: Client,
    config: &TemporalConfig,
    request_id: &RequestId,
    tenant: &TenantId,
    policy: Option<&NativePolicy>,
) -> Result<history::PureCancelRequested, PureApplicationError> {
    let observation = observe(client.clone(), config, request_id, tenant, policy).await?;
    history::cancel_observed(client, config, observation).await
}

pub(super) async fn compare(
    client: Client,
    config: &TemporalConfig,
    first: &RequestId,
    second: &RequestId,
    tenant: &TenantId,
    policy: Option<&NativePolicy>,
) -> Result<history::PureRunComparison, PureApplicationError> {
    if first.as_str() == second.as_str() {
        return Err(PureApplicationError::InvalidRunComparison);
    }
    let (first, second) = tokio::try_join!(
        observe(client.clone(), config, first, tenant, policy),
        observe(client, config, second, tenant, policy),
    )?;
    history::compare_observed(first, second)
}

/// The application receives a typed command with bounded, opaque owner DTO bytes.
/// The owner remains responsible for concrete Input/Output/Failure semantics.
pub(super) enum PureRequest {
    Single {
        operation: OperationRef,
        input: Vec<u8>,
        /// Opaque port payloads extracted only at the native JSON boundary.
        port_inputs: Option<BTreeMap<PortId, Vec<u8>>>,
    },
    Recipe(InlinePureRecipe),
}

/// A compiled plan, not an effect authorization.
pub(super) struct PreparedRun(OperationDagRunV6);

impl PreparedRun {
    pub(super) fn workflow_id(&self) -> String {
        operation_dag_parent_workflow_id_v2(&self.0.plan.scope.run_id)
    }

    pub(super) fn step_count(&self) -> usize {
        self.0.plan.nodes.len()
    }
}

pub(super) struct TemporalConfig {
    url: Url,
    namespace: String,
}

impl TemporalConfig {
    pub(super) fn parse(temporal_url: &str, namespace: &str) -> Result<Self, PureApplicationError> {
        if namespace.is_empty() || namespace.len() > 128 || namespace.trim() != namespace {
            return Err(PureApplicationError::InvalidTemporalConfig(
                "invalid configured Temporal namespace",
            ));
        }
        let url = Url::parse(temporal_url).map_err(|_| {
            PureApplicationError::InvalidTemporalConfig("invalid configured Temporal URL")
        })?;
        if url.scheme() != "http"
            || url.host_str().is_none()
            || url.port().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.path() != "/"
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(PureApplicationError::InvalidTemporalConfig(
                "pure operation requires an installed HTTP Temporal server endpoint",
            ));
        }
        Ok(Self {
            url,
            namespace: namespace.to_owned(),
        })
    }

    pub(super) fn namespace(&self) -> &str {
        &self.namespace
    }

    pub(super) async fn connect(&self) -> Result<Client, PureApplicationError> {
        let connection = timeout(
            Duration::from_secs(15),
            Connection::connect(
                ConnectionOptions::new(self.url.clone())
                    .identity(format!("alegria-direct-pure-{}", std::process::id()))
                    .build(),
            ),
        )
        .await
        .context("Temporal connection timed out")
        .map_err(PureApplicationError::TemporalConnection)?
        .map_err(|error| PureApplicationError::TemporalConnection(error.into()))?;
        Client::new(connection, ClientOptions::new(&self.namespace).build())
            .map_err(|error| PureApplicationError::TemporalConnection(error.into()))
    }
}

#[derive(Debug, thiserror::Error)]
pub(super) enum PureApplicationError {
    #[error("local Temporal correlation id must be canonical UUIDv4 or UUIDv7")]
    InvalidRequestId,
    #[error("saved output unavailable or incompatible with the installed port")]
    InvalidSavedInput,
    #[error("invalid independently installed tenant")]
    InvalidTenant,
    #[error("installed owner catalog unavailable")]
    CatalogUnavailable(#[source] anyhow::Error),
    #[error("operation is not an installed zero-effect pure step")]
    SingleCompile(#[from] InlinePureStepV1Error),
    #[error("recipe contains an invalid or uninstalled pure operation")]
    RecipeCompile(#[from] InlinePureRecipeError),
    #[error("{0}")]
    InvalidTemporalConfig(&'static str),
    #[error("Temporal connection unavailable")]
    TemporalConnection(#[source] anyhow::Error),
    #[error("native parent History unavailable or inconsistent")]
    HistoryUnavailable(#[source] anyhow::Error),
    #[error("run is not cancellable in its observed state")]
    RunNotCancellable,
    #[error("Temporal cancellation outcome unknown; inspect original History")]
    CancelOutcomeUnknown(#[source] anyhow::Error),
    #[error("comparison requires two distinct request IDs")]
    InvalidRunComparison,
    #[error("comparison requires two completed observed parent receipts")]
    RunsNotBothCompleted,
    #[error("operation is absent from the installed catalog")]
    OperationNotInstalled,
    #[error("registered operation does not support native execution in this installation")]
    NativeAdmissionNotInstalled,
    #[error("installed effect policy unavailable")]
    PolicyUnavailable,
    #[error("installed effect policy denied this operation or request identity")]
    PolicyDenied,
    #[cfg_attr(not(feature = "native-policy"), allow(dead_code))]
    #[error("effect request already recorded; inspect original run before retry")]
    PolicyAlreadyRecorded,
    #[cfg_attr(not(feature = "native-policy"), allow(dead_code))]
    #[error("policy recording outcome unknown; inspect original run before retry")]
    PolicyOutcomeUnknown,
    #[error("Temporal Start outcome unknown; inspect the original History before retrying")]
    StartOutcomeUnknown(#[source] anyhow::Error),
    #[error("missing server-issued Run ID after Start; inspect the original History")]
    MissingServerRunId,
    #[error("pure operation result not yet observed; inspect Temporal History")]
    ResultNotObserved(#[source] anyhow::Error),
    #[error("Temporal result does not match the pure execution plan")]
    ReceiptMismatch(#[source] anyhow::Error),
}

/// Stable machine-readable diagnostics without raw provider data or credentials.
#[derive(Serialize)]
pub(super) struct PureDiagnostic {
    stage: &'static str,
    code: &'static str,
    next_action: &'static str,
}

impl PureApplicationError {
    pub(super) fn diagnostic(&self) -> PureDiagnostic {
        let (stage, code, next_action) = match self {
            Self::InvalidRequestId => ("input", "invalid_request_id", "supply_canonical_run_uuid"),
            Self::InvalidTenant => ("configuration", "invalid_tenant", "check_installed_tenant"),
            Self::CatalogUnavailable(_) => (
                "catalog",
                "catalog_unavailable",
                "inspect_installed_catalog",
            ),
            Self::SingleCompile(error) => match error {
                InlinePureStepV1Error::OperationNotEligible => (
                    "contract",
                    "operation_not_eligible",
                    "inspect_installed_catalog",
                ),
                InlinePureStepV1Error::InvalidInput => {
                    ("input", "invalid_inline_dto", "inspect_input_budget")
                }
                InlinePureStepV1Error::InvalidScope => {
                    ("input", "invalid_run_scope", "inspect_request_and_tenant")
                }
                InlinePureStepV1Error::ContractMismatch => {
                    ("compile", "contract_mismatch", "inspect_installed_contract")
                }
            },
            Self::InvalidSavedInput => (
                "input",
                "invalid_saved_input",
                "check_completed_run_step_port_and_schema",
            ),
            Self::RecipeCompile(error) => match error {
                InlinePureRecipeError::InvalidStepCount => {
                    ("input", "invalid_step_count", "inspect_recipe_node_budget")
                }
                InlinePureRecipeError::InvalidStepIdentity => {
                    ("input", "invalid_step_identity", "inspect_recipe_step_ids")
                }
                InlinePureRecipeError::InvalidScope => {
                    ("input", "invalid_run_scope", "inspect_request_and_tenant")
                }
                InlinePureRecipeError::OperationNotEligible => (
                    "contract",
                    "operation_not_eligible",
                    "inspect_installed_catalog",
                ),
                InlinePureRecipeError::InvalidBinding => (
                    "ports",
                    "invalid_binding",
                    "inspect_contract_and_input_ports",
                ),
                InlinePureRecipeError::InvalidLiteral => {
                    ("input", "invalid_inline_dto", "inspect_input_budget")
                }
                InlinePureRecipeError::ContractMismatch => {
                    ("compile", "contract_mismatch", "inspect_installed_contract")
                }
            },
            Self::InvalidTemporalConfig(_) => (
                "configuration",
                "invalid_temporal_config",
                "inspect_temporal_configuration",
            ),
            Self::TemporalConnection(_) => (
                "connection",
                "temporal_unavailable",
                "inspect_temporal_health",
            ),
            Self::HistoryUnavailable(_) => (
                "history",
                "history_unavailable",
                "inspect_original_run_history",
            ),
            Self::RunNotCancellable => (
                "cancel",
                "run_not_cancellable",
                "inspect_original_run_history",
            ),
            Self::CancelOutcomeUnknown(_) => (
                "cancel",
                "cancel_outcome_unknown",
                "inspect_original_run_history",
            ),
            Self::InvalidRunComparison => (
                "input",
                "invalid_run_comparison",
                "supply_two_distinct_request_ids",
            ),
            Self::RunsNotBothCompleted => (
                "compare",
                "runs_not_both_completed",
                "inspect_original_run_history",
            ),
            Self::OperationNotInstalled => (
                "catalog",
                "operation_not_installed",
                "inspect_installed_catalog",
            ),
            Self::NativeAdmissionNotInstalled => (
                "catalog",
                "native_admission_not_installed",
                "inspect_installed_operation",
            ),
            Self::PolicyUnavailable => (
                "policy",
                "effect_policy_not_installed",
                "inspect_installation_diagnostics",
            ),
            Self::PolicyDenied => ("policy", "effect_policy_denied", "inspect_installed_policy"),
            Self::PolicyAlreadyRecorded => (
                "policy",
                "request_already_recorded",
                "inspect_original_run_before_retry",
            ),
            Self::PolicyOutcomeUnknown => (
                "policy",
                "policy_recording_outcome_unknown",
                "inspect_original_run_before_retry",
            ),
            Self::StartOutcomeUnknown(_) | Self::MissingServerRunId => (
                "start",
                "start_outcome_unknown",
                "inspect_original_run_before_retry",
            ),
            Self::ResultNotObserved(_) => (
                "result",
                "result_not_observed",
                "inspect_original_run_history",
            ),
            Self::ReceiptMismatch(_) => (
                "receipt",
                "receipt_mismatch",
                "inspect_original_run_history",
            ),
        };
        PureDiagnostic {
            stage,
            code,
            next_action,
        }
    }
}

pub(super) enum PureExecution {
    Accepted {
        server_run_id: String,
    },
    Completed {
        server_run_id: String,
        receipt: OperationDagReceiptV1,
    },
}

/// Execute an already prepared plan on the same native Temporal DAG.
/// The transport emits the correlation ID before calling this function;
/// the actual Workflow ID is derived only from the prepared plan scope.
/// Both asynchronous Start and the blocking CLI use the same SDK call.
pub(super) async fn execute(
    client: &Client,
    prepared: &PreparedRun,
    await_result: bool,
    policy: Option<&NativePolicy>,
) -> std::result::Result<PureExecution, PureApplicationError> {
    authorize_prepared(prepared, policy).await?;
    start_prepared(client, prepared, OPERATION_DAG_PARENT_TYPE_V2, await_result).await
}

async fn authorize_prepared(
    prepared: &PreparedRun,
    policy: Option<&NativePolicy>,
) -> Result<(), PureApplicationError> {
    if !prepared.0.plan.allowed_effects.is_empty() {
        policy
            .ok_or(PureApplicationError::PolicyUnavailable)?
            .authorize(&prepared.0)
            .await?;
    }
    Ok(())
}

/// A Schedule firing uses the same policy admission, but the canonical
/// DAG is started as a durable Temporal child, not a blocking MCP call.
pub(super) async fn authorize_scheduled(
    prepared: PreparedRun,
    policy: &NativePolicy,
) -> Result<OperationDagRunV6, PureApplicationError> {
    authorize_prepared(&prepared, Some(policy)).await?;
    Ok(prepared.0)
}

pub(super) async fn start_owner_validation(
    client: &Client,
    prepared: &PreparedRun,
) -> std::result::Result<PureExecution, PureApplicationError> {
    if !prepared.0.plan.allowed_effects.is_empty() {
        return Err(PureApplicationError::PolicyDenied);
    }
    start_prepared(
        client,
        prepared,
        operation_protocol::OWNER_VALIDATION_PARENT_TYPE_V1,
        false,
    )
    .await
}

async fn start_prepared(
    client: &Client,
    prepared: &PreparedRun,
    workflow_type: &'static str,
    await_result: bool,
) -> std::result::Result<PureExecution, PureApplicationError> {
    let workflow_id = prepared.workflow_id();
    let run = &prepared.0;
    let handle = timeout(
        Duration::from_secs(20),
        client.start_workflow(
            UntypedWorkflow::new(workflow_type),
            RawValue::from_value(run, &PayloadConverter::serde_json()),
            WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2, workflow_id)
                .id_reuse_policy(WorkflowIdReusePolicy::RejectDuplicate)
                .id_conflict_policy(WorkflowIdConflictPolicy::Fail)
                .build(),
        ),
    )
    .await
    .map_err(|error| PureApplicationError::StartOutcomeUnknown(error.into()))?
    .map_err(|error| PureApplicationError::StartOutcomeUnknown(error.into()))?;
    let server_run_id = handle
        .info()
        .run_id
        .clone()
        .filter(|id| !id.is_empty())
        .ok_or(PureApplicationError::MissingServerRunId)?;
    if !await_result {
        return Ok(PureExecution::Accepted { server_run_id });
    }
    let completed = timeout(
        Duration::from_secs(90),
        handle.get_result(WorkflowGetResultOptions::default()),
    )
    .await
    .map_err(|error| PureApplicationError::ResultNotObserved(error.into()))?
    .map_err(|error| PureApplicationError::ResultNotObserved(error.into()))?;
    let receipt: OperationDagReceiptV1 = completed.to_value(&PayloadConverter::serde_json());
    let step_ids = run
        .plan
        .nodes
        .iter()
        .map(|step| step.instance.clone())
        .collect::<Vec<_>>();
    history::check_receipt_plan_identity(
        &run.plan.scope.run_id,
        &run.plan.scope.run_id,
        &run.plan.hash,
        &step_ids,
        &receipt,
    )
    .map_err(PureApplicationError::ReceiptMismatch)?;
    Ok(PureExecution::Completed {
        server_run_id,
        receipt,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temporal_config_rejects_non_native_endpoint_and_bad_namespace() {
        assert!(TemporalConfig::parse("http://temporal:7233", "pilot").is_ok());
        for url in [
            "https://temporal:7233",
            "http://temporal",
            "http://user:password@temporal:7233",
            "http://temporal:7233/other",
            "http://temporal:7233/?query=1",
            "http://temporal:7233/#fragment",
        ] {
            assert!(TemporalConfig::parse(url, "pilot").is_err());
        }
        for namespace in ["", " pilot", "pilot "] {
            assert!(TemporalConfig::parse("http://temporal:7233", namespace).is_err());
        }
    }

    #[test]
    fn request_and_tenant_configuration_reject_invalid_values() {
        let id = RequestId::new();
        assert_eq!(RequestId::parse(id.as_str()).unwrap().as_str(), id.as_str());
        let server_id = "019b76da-8000-7abc-9123-0123456789ab";
        assert_eq!(RequestId::parse(server_id).unwrap().as_str(), server_id);
        for value in [
            "",
            "00000000-0000-0000-0000-000000000000",
            "550E8400-E29B-41D4-A716-446655440000",
            "550e8400-e29b-11d4-a716-446655440000",
        ] {
            assert!(RequestId::parse(value).is_err());
        }
        assert_eq!(TenantId::parse("tenant-a").unwrap().as_str(), "tenant-a");
        for value in ["", " tenant", "tenant/a", "a\nother"] {
            assert!(TenantId::parse(value).is_err());
        }
    }

    #[tokio::test]
    async fn diagnostic_without_configuration_never_claims_runtime_readiness() {
        let report = diagnostics(None, None).await;
        assert!(matches!(report.catalog, DiagnosticCheck::Unavailable));
        assert!(matches!(
            report.temporal_configuration,
            DiagnosticCheck::Unavailable
        ));
        assert!(matches!(
            report.temporal_namespace_read,
            DiagnosticCheck::NotAssessed
        ));
        assert!(matches!(report.owner_runtime, DiagnosticCheck::NotAssessed));
        assert!(matches!(report.owner_history, DiagnosticCheck::NotAssessed));
        assert!(matches!(
            report.user_acceptance,
            DiagnosticCheck::NotAssessed
        ));
    }

    #[test]
    fn single_request_derives_all_ports_from_installed_contract() {
        use operation_protocol::{
            ArtifactSchema, OperationContract, PinnedOwnerRouteV1, OWNER_OPERATION_CHILD_TYPE_V1,
        };
        let operation = OperationRef {
            id: "fixture.multi_port".into(),
            revision: 1,
        };
        let schema = |id: &str| ArtifactSchema {
            id: id.into(),
            revision: 1,
        };
        let mut contract = OperationContract::pure_single_port(
            operation.clone(),
            "fixture_owner".into(),
            schema("fixture.input"),
            schema("fixture.output"),
        );
        contract
            .inputs
            .insert("context".into(), schema("fixture.context"));
        contract
            .outputs
            .insert("report".into(), schema("fixture.report"));
        let authoring = NativeSingleInput::from_contract(&contract);
        assert_eq!(authoring.shape, NativeSingleInputShape::PortObjects);
        assert_eq!(authoring.input_ports, contract.inputs);
        assert_eq!(authoring.output_ports, contract.outputs);
        assert_eq!(
            authoring.max_canonical_input_json_bytes,
            INLINE_RECIPE_MAX_LITERAL_BYTES
        );
        let mut single = contract.clone();
        single.inputs.remove(&PortId::from("context"));
        assert_eq!(
            NativeSingleInput::from_contract(&single).shape,
            NativeSingleInputShape::OwnerDto
        );
        let mut routes = TrustedRouteCatalog::default();
        routes
            .register(
                contract.clone(),
                PinnedOwnerRouteV1 {
                    operation: operation.clone(),
                    owner: contract.owner.clone(),
                    contract_hash: contract.fingerprint().unwrap(),
                    workflow_type: OWNER_OPERATION_CHILD_TYPE_V1.into(),
                    task_queue: "fixture-queue".into(),
                    build_id: "a".repeat(40),
                },
            )
            .unwrap();
        let id = RequestId::new();
        let fields = BTreeMap::from([
            ("input".into(), b"{}".to_vec()),
            ("context".into(), b"{}".to_vec()),
        ]);
        let request = |port_inputs| PureRequest::Single {
            operation: operation.clone(),
            input: br#"{"context":{},"input":{}}"#.to_vec(),
            port_inputs,
        };
        for pure_only in [true, false] {
            let run = compile_single_request(
                &routes,
                "tenant",
                id.as_str(),
                &request(Some(fields.clone())),
                pure_only,
            )
            .unwrap();
            assert_eq!(run.plan.nodes.len(), 1);
            let node = &run.plan.nodes[0];
            assert_eq!(node.inputs.len(), 2);
            assert_eq!(node.outputs.len(), 2);
            assert_eq!(run.admitted.len(), 2);
            assert_eq!(node.outputs.values().collect::<BTreeSet<_>>().len(), 2);
            assert!(run.plan.allowed_effects.is_empty());
            let preview = PureValidation::from_run(&run, routes.catalog()).unwrap();
            assert!(!preview.execution_started);
            assert_eq!(preview.owner_validation, "not_performed");
            assert_eq!(preview.planned_steps.len(), 1);
            let step = &preview.planned_steps[0];
            assert_eq!(step.owner.as_str(), "fixture_owner");
            assert_eq!(step.idempotency, contract.idempotency);
            assert_eq!(&step.node, node);
            assert_eq!(step.input_schemas, contract.inputs);
            assert_eq!(step.output_schemas, contract.outputs);
            assert_eq!(step.invalidates, contract.invalidates);
            for invalid in [
                None,
                Some(BTreeMap::from([("input".into(), b"{}".to_vec())])),
                Some(BTreeMap::from([
                    ("input".into(), b"{}".to_vec()),
                    ("context".into(), b"{}".to_vec()),
                    ("extra".into(), b"{}".to_vec()),
                ])),
            ] {
                assert!(compile_single_request(
                    &routes,
                    "tenant",
                    id.as_str(),
                    &request(invalid),
                    pure_only,
                )
                .is_err());
            }
        }
    }

    #[test]
    fn compiler_diagnostic_preserves_specific_binding_failure() {
        let diagnostic =
            PureApplicationError::RecipeCompile(InlinePureRecipeError::InvalidBinding).diagnostic();
        assert_eq!(diagnostic.stage, "ports");
        assert_eq!(diagnostic.code, "invalid_binding");
        assert_eq!(diagnostic.next_action, "inspect_contract_and_input_ports");
    }

    #[test]
    fn ambiguous_start_diagnostic_never_recommends_a_retry() {
        let diagnostic = PureApplicationError::MissingServerRunId.diagnostic();
        assert_eq!(diagnostic.stage, "start");
        assert_eq!(diagnostic.code, "start_outcome_unknown");
        assert_eq!(diagnostic.next_action, "inspect_original_run_before_retry");
    }
}
