//! Individual operation inspection through exactly the same trusted catalog
//! used by multi-step siteArchitect recipes. This cannot start an Activity, grant
//! operator admission or prove that provider credentials are connected.

use operation_protocol::OperationRef;
use serde::Serialize;

use super::{
    describe_tools,
    matrix::{ContractStatus, MatrixNextActionV1, MatrixOperation, ProposedPorts},
    OperationAuthoringStageV1, OperationExecutionReadinessV1, OwnerSchemaDescriptionV1,
    RecipeParameters, SiteArchitectCatalog, SiteArchitectError, ToolDescription,
};

/// A known product action without an installed typed owner. This is derived
/// exclusively from the accepted, read-only action matrix and cannot validate
/// author parameters or elevate the action to a runnable catalog entry.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "mcp-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct UninstalledMatrixActionInspectionV1 {
    pub status: &'static str,
    pub operation: OperationRef,
    pub contract_status: ContractStatus,
    pub next_action_code: MatrixNextActionV1,
    pub next_action: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub declaration: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proposed_ports: Option<ProposedPorts>,
    pub parameter_schema: &'static str,
    pub parameter_validation: &'static str,
    pub owner_validate_only: &'static str,
    pub installed_runtime_owner_route: &'static str,
    pub user_start_verified: bool,
    pub group_execution_verified: bool,
    pub execution: &'static str,
}

/// Preserve the installed-operation inspection wire unchanged. A planned or
/// source-declared action remains inspectable, but no user-authored JSON can
/// be mistaken for a checked owner DTO, route, permission or executable.
pub fn inspect_uninstalled_matrix_action(
    action: MatrixOperation,
) -> Option<UninstalledMatrixActionInspectionV1> {
    if action.status == ContractStatus::InstalledContract {
        return None;
    }
    Some(UninstalledMatrixActionInspectionV1 {
        status: "not_ready",
        operation: action.operation,
        contract_status: action.status,
        next_action_code: action.next_action_code,
        next_action: action.next_action,
        declaration: action.declaration,
        proposed_ports: action.proposed_ports,
        parameter_schema: "not_installed",
        parameter_validation: "not_performed",
        owner_validate_only: "not_available",
        installed_runtime_owner_route: "not_verified",
        user_start_verified: false,
        group_execution_verified: false,
        execution: "not_started",
    })
}

/// A digest of the installed owner's typed parameter check, never a copy of
/// the author's provider settings or a claim that ValidateOnly has run.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "mcp-schema", derive(schemars::JsonSchema))]
pub struct CheckedOperationParameters {
    pub status: &'static str,
    pub parameter_hash: String,
    pub verification: &'static str,
}

/// One operation, separately inspectable before it is connected to a recipe.
/// Existing `ToolDescription` is the sole catalog metadata representation;
/// this report adds explicit current checks without inferring runtime access.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "mcp-schema", derive(schemars::JsonSchema))]
pub struct OperationInspection {
    pub status: &'static str,
    pub tool: ToolDescription,
    /// Full validated JSON owner DTO schemas are deliberately available
    /// only for an explicitly selected operation, never the entire catalog.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_schema_detail: Option<OwnerSchemaDescriptionV1>,
    pub authoring_stage: OperationAuthoringStageV1,
    /// Matches the catalog's trusted local launch gates exactly; supplying
    /// parameters can never elevate this to execution readiness.
    pub execution_readiness: OperationExecutionReadinessV1,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked_parameters: Option<CheckedOperationParameters>,
    pub input_bindings: &'static str,
    pub owner_validate_only: &'static str,
    pub operator_admission: &'static str,
    pub executable_owner: &'static str,
    pub provider_connectivity: &'static str,
    pub execution: &'static str,
    pub next_action: &'static str,
}

/// Discover a single installed operation and, optionally, validate its exact
/// configuration against the installed owner's local DTO or trusted schema.
/// Remote schemas only prove JSON-object shape: owner ValidateOnly must check
/// all advanced settings before any external effect can be authorized.
pub fn inspect_operation(
    catalog: &SiteArchitectCatalog,
    operation: &OperationRef,
    parameters: Option<&RecipeParameters>,
) -> Result<OperationInspection, SiteArchitectError> {
    let tool = describe_tools(catalog)?
        .into_iter()
        .find(|tool| &tool.operation == operation)
        .ok_or_else(|| SiteArchitectError::UnavailableOperation(operation.clone()))?;

    let checked_parameters = parameters
        .map(|parameters| {
            let checked = catalog.validate(operation, parameters)?;
            Ok::<CheckedOperationParameters, SiteArchitectError>(CheckedOperationParameters {
                status: if checked.verification == "typed_local" {
                    "typed_configuration_checked"
                } else {
                    "schema_shape_checked_only"
                },
                parameter_hash: checked.digest,
                verification: checked.verification,
            })
        })
        .transpose()?;

    let execution_readiness = tool.execution_readiness.clone();
    let owner_schema_detail = catalog.owner_schema_detail(operation)?;
    let authoring_stage = match checked_parameters.as_ref() {
        None => OperationAuthoringStageV1::DefinitionInstalled,
        Some(parameters) if parameters.verification == "typed_local" => {
            OperationAuthoringStageV1::LocalParametersChecked
        }
        Some(_) => OperationAuthoringStageV1::SchemaShapeCheckedOnly,
    };
    let next_action = execution_readiness.next_action;
    Ok(OperationInspection {
        status: "registered_operation_inspection_only",
        tool,
        owner_schema_detail,
        authoring_stage,
        execution_readiness,
        checked_parameters,
        input_bindings: "not_checked",
        // Even a pure local DTO check is not the native V2 ValidateOnly Child.
        // Every eventual V2 execution schedules that child independently.
        owner_validate_only: "required_not_run",
        operator_admission: "not_issued_by_inspection",
        executable_owner: "not_verified",
        provider_connectivity: "not_checked",
        execution: "not_started",
        next_action,
    })
}

#[cfg(test)]
mod tests;
