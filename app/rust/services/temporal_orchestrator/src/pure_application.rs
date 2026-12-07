//! Provider-free application operations shared by native transport adapters.
//! No stdin/stdout, environment reads, HTTP, or provider selection belongs here.

use std::{
    collections::BTreeMap,
    path::Path,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use futures_util::StreamExt;
use operation_protocol::{
    compile_inline_pure_recipe, compile_inline_pure_step_v1, operation_dag_parent_workflow_id_v2,
    ArtifactBinding, ArtifactTypeId, InlinePureRecipe, InlinePureRecipeError, InlinePureStepV1Error,
    OperationDagReceiptV1, OperationDagRunV6, OperationRef, OwnerDtoDescriptorFormatV3,
    OwnerDtoDescriptorV3, PinnedOwnerOperationSchemaV3, PlanHash, PortId,
    OPERATION_DAG_PARENT_QUEUE_V2, OPERATION_DAG_PARENT_TYPE_V2,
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

pub(super) mod history;

/// Validated caller correlation; the installed tenant is not request-controlled.
pub(super) struct RequestId(String);

impl RequestId {
    pub(super) fn parse(value: &str) -> Result<Self, PureApplicationError> {
        let id = Uuid::parse_str(value).map_err(|_| PureApplicationError::InvalidRequestId)?;
        if id.get_version() != Some(uuid::Version::Random) || id.to_string() != value {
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

    fn as_str(&self) -> &str {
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
    owner_schema: Option<AuthoringOwnerSchema>,
    readiness: &'static str,
}

/// Render the actual pinned descriptors for the caller, not the placeholder
/// parameter_schema used by the historical generic catalog adapter.
#[derive(Serialize)]
struct AuthoringOwnerSchema {
    schema_revision: u16,
    inputs: BTreeMap<PortId, AuthoringDto>,
    outputs: BTreeMap<PortId, AuthoringDto>,
    failure: AuthoringDto,
}

#[derive(Serialize)]
struct AuthoringDto {
    schema_id: ArtifactTypeId,
    revision: u32,
    #[serde(flatten)]
    descriptor: AuthoringDescriptor,
}

#[derive(Serialize)]
#[serde(tag = "format", rename_all = "snake_case")]
enum AuthoringDescriptor {
    JsonSchema2020_12 { json_schema: serde_json::Value },
    ProtobufFileDescriptorSet { descriptor_bytes: Vec<u8> },
}

impl TryFrom<&OwnerDtoDescriptorV3> for AuthoringDto {
    type Error = anyhow::Error;

    fn try_from(value: &OwnerDtoDescriptorV3) -> Result<Self> {
        let descriptor = match value.format {
            OwnerDtoDescriptorFormatV3::JsonSchema2020_12 => {
                AuthoringDescriptor::JsonSchema2020_12 {
                    json_schema: operation_protocol::decode_unique_schema_json(
                        &value.descriptor_bytes,
                    )?,
                }
            }
            OwnerDtoDescriptorFormatV3::ProtobufFileDescriptorSet => {
                AuthoringDescriptor::ProtobufFileDescriptorSet {
                    descriptor_bytes: value.descriptor_bytes.clone(),
                }
            }
        };
        Ok(Self {
            schema_id: value.schema_id.clone(),
            revision: value.revision,
            descriptor,
        })
    }
}

impl TryFrom<&PinnedOwnerOperationSchemaV3> for AuthoringOwnerSchema {
    type Error = anyhow::Error;

    fn try_from(pin: &PinnedOwnerOperationSchemaV3) -> Result<Self> {
        fn ports(
            source: &BTreeMap<PortId, OwnerDtoDescriptorV3>,
        ) -> Result<BTreeMap<PortId, AuthoringDto>> {
            source
                .iter()
                .map(|(port, dto)| Ok((port.clone(), AuthoringDto::try_from(dto)?)))
                .collect()
        }
        Ok(Self {
            schema_revision: pin.schema.schema_revision,
            inputs: ports(&pin.schema.inputs)?,
            outputs: ports(&pin.schema.outputs)?,
            failure: AuthoringDto::try_from(&pin.schema.failure)?,
        })
    }
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum PlanValidationState {
    StructureVerified,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum OwnerValidationState {
    NotPerformed,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum NotStarted {
    NotStarted,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum DomainOutcomeState {
    NotEvaluated,
}

#[derive(Serialize)]
pub(super) struct PureValidation {
    validation_level: &'static str,
    step_count: usize,
    plan_hash: PlanHash,
    owner_dto_validated: bool,
    execution_started: bool,
    plan_validation: PlanValidationState,
    owner_validation: OwnerValidationState,
    execution: NotStarted,
    domain_outcome: DomainOutcomeState,
    deferred_produced_input_ports: usize,
}

impl PureApplication {
    pub(super) fn load(tenant: TenantId, path: &Path) -> Result<Self, PureApplicationError> {
        let catalog =
            load_trusted_owner_bundle(path).map_err(PureApplicationError::CatalogUnavailable)?;
        Ok(Self { tenant, catalog })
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
        let owner_schema = self
            .catalog
            .owner_schema(operation)
            .map(AuthoringOwnerSchema::try_from)
            .transpose()
            .map_err(PureApplicationError::CatalogUnavailable)?;
        Ok(PureCatalogOperation {
            operation: declaration,
            operation_readiness: readiness,
            owner_schema,
            readiness: "declaration_only; runtime_not_attested",
        })
    }

    pub(super) fn prepare(
        &self,
        request_id: &RequestId,
        request: &PureRequest,
    ) -> Result<PreparedPureRun, PureApplicationError> {
        let (run, _) = match request {
            PureRequest::Single { operation, input } => compile_inline_pure_step_v1(
                &self.catalog.routes,
                self.tenant.as_str(),
                request_id.as_str(),
                operation,
                input,
            )?,
            PureRequest::Recipe(recipe) => compile_inline_pure_recipe(
                &self.catalog.routes,
                self.tenant.as_str(),
                request_id.as_str(),
                recipe,
            )?,
        };
        Ok(PreparedPureRun(run))
    }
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
) -> Result<history::PureRunObservation, PureApplicationError> {
    history::observe(client, config, request_id.as_str(), tenant.as_str())
        .await
        .map_err(PureApplicationError::HistoryUnavailable)
}

pub(super) async fn cancel(
    client: Client,
    config: &TemporalConfig,
    request_id: &RequestId,
    tenant: &TenantId,
) -> Result<history::PureCancelRequested, PureApplicationError> {
    let observation = observe(client.clone(), config, request_id, tenant).await?;
    history::cancel_observed(client, config, observation).await
}

pub(super) async fn compare(
    client: Client,
    config: &TemporalConfig,
    first: &RequestId,
    second: &RequestId,
    tenant: &TenantId,
) -> Result<history::PureRunComparison, PureApplicationError> {
    if first.as_str() == second.as_str() {
        return Err(PureApplicationError::InvalidRunComparison);
    }
    let (first, second) = tokio::try_join!(
        observe(client.clone(), config, first, tenant),
        observe(client, config, second, tenant),
    )?;
    history::compare_observed(first, second)
}

/// The application receives a typed command with bounded, opaque owner DTO bytes.
/// The owner remains responsible for concrete Input/Output/Failure semantics.
pub(super) enum PureRequest {
    Single {
        operation: OperationRef,
        input: Vec<u8>,
    },
    Recipe(InlinePureRecipe),
}

/// Only successful checked compilation can construct an executable pure plan.
pub(super) struct PreparedPureRun(OperationDagRunV6);

impl PreparedPureRun {
    pub(super) fn workflow_id(&self) -> String {
        operation_dag_parent_workflow_id_v2(&self.0.plan.scope.run_id)
    }

    pub(super) fn step_count(&self) -> usize {
        self.0.plan.nodes.len()
    }

    pub(super) fn validation(&self) -> PureValidation {
        PureValidation {
            validation_level: "installed_pure_contract_and_dag_structure_only",
            step_count: self.step_count(),
            plan_hash: self.0.plan.hash.clone(),
            owner_dto_validated: false,
            execution_started: false,
            plan_validation: PlanValidationState::StructureVerified,
            owner_validation: OwnerValidationState::NotPerformed,
            execution: NotStarted::NotStarted,
            domain_outcome: DomainOutcomeState::NotEvaluated,
            deferred_produced_input_ports: self
                .0
                .plan
                .nodes
                .iter()
                .flat_map(|node| node.inputs.values())
                .filter(|binding| matches!(binding, ArtifactBinding::Produced { .. }))
                .count(),
        }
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
    #[error("local Temporal correlation id must be canonical UUIDv4")]
    InvalidRequestId,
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
    pub(super) stage: &'static str,
    pub(super) code: &'static str,
    pub(super) next_action: &'static str,
}

impl PureApplicationError {
    pub(super) fn diagnostic(&self) -> PureDiagnostic {
        let (stage, code, next_action) = match self {
            Self::InvalidRequestId => ("input", "invalid_request_id", "supply_canonical_uuid_v4"),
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
    prepared: &PreparedPureRun,
    await_result: bool,
) -> std::result::Result<PureExecution, PureApplicationError> {
    let workflow_id = prepared.workflow_id();
    let run = &prepared.0;
    let handle = timeout(
        Duration::from_secs(20),
        client.start_workflow(
            UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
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
    fn compiler_diagnostic_preserves_specific_binding_failure() {
        let diagnostic =
            PureApplicationError::RecipeCompile(InlinePureRecipeError::InvalidBinding).diagnostic();
        assert_eq!(diagnostic.stage, "ports");
        assert_eq!(diagnostic.code, "invalid_binding");
        assert_eq!(diagnostic.next_action, "inspect_contract_and_input_ports");
    }

    #[test]
    fn authoring_projection_exposes_actual_json_schema_and_failure_boolean() {
        let descriptor = OwnerDtoDescriptorV3 {
            schema_id: "knowledge.schema".into(),
            revision: 1,
            format: OwnerDtoDescriptorFormatV3::JsonSchema2020_12,
            descriptor_bytes: br#"{"type":"object","required":["scope"]}"#.to_vec(),
        };
        let value = serde_json::to_value(AuthoringDto::try_from(&descriptor).unwrap()).unwrap();
        assert_eq!(value["format"], "json_schema2020_12");
        assert_eq!(value["json_schema"]["required"][0], "scope");
        let failure = OwnerDtoDescriptorV3 {
            descriptor_bytes: b"false".to_vec(),
            ..descriptor
        };
        let value = serde_json::to_value(AuthoringDto::try_from(&failure).unwrap()).unwrap();
        assert_eq!(value["json_schema"], false);
    }

    #[test]
    fn structural_validation_never_claims_owner_execution_or_domain_success() {
        let result = PureValidation {
            validation_level: "installed_pure_contract_and_dag_structure_only",
            step_count: 2,
            plan_hash: PlanHash("fixture".into()),
            owner_dto_validated: false,
            execution_started: false,
            plan_validation: PlanValidationState::StructureVerified,
            owner_validation: OwnerValidationState::NotPerformed,
            execution: NotStarted::NotStarted,
            domain_outcome: DomainOutcomeState::NotEvaluated,
            deferred_produced_input_ports: 1,
        };
        let value = serde_json::to_value(result).unwrap();
        assert_eq!(value["plan_validation"], "structure_verified");
        assert_eq!(value["owner_validation"], "not_performed");
        assert_eq!(value["execution"], "not_started");
        assert_eq!(value["domain_outcome"], "not_evaluated");
        assert_eq!(value["deferred_produced_input_ports"], 1);
    }

    #[test]
    fn ambiguous_start_diagnostic_never_recommends_a_retry() {
        let diagnostic = PureApplicationError::MissingServerRunId.diagnostic();
        assert_eq!(diagnostic.stage, "start");
        assert_eq!(diagnostic.code, "start_outcome_unknown");
        assert_eq!(diagnostic.next_action, "inspect_original_run_before_retry");
    }
}
