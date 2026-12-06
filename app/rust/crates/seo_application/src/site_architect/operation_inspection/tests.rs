use std::collections::{BTreeMap, BTreeSet};

use operation_protocol::{
    ArtifactSchema, ArtifactTypeId, EffectId, IdempotencyPolicy, Operation, OperationContract,
    OperationId, OperationOwnerId, OperationRef, OwnerDtoDescriptorFormatV3, OwnerDtoDescriptorV3,
    OwnerOperationSchemaV3, PinnedOwnerOperationSchemaV3, PortId,
    OWNER_SCHEMA_ATTESTATION_REVISION_V3,
};
use seo_domain::extraction::operations::LayerRoute;
use serde_json::json;

use super::*;
use crate::operation_adapter::semantic_extraction_registry;
use crate::site_architect::{
    installed_semantic_operation_catalog, summarize_local_execution_readiness,
    OperationAuthoringStageV1, OperationExecutionReadinessStatusV1, OperationGateV1,
    OperationNextActionV1, OperationReadinessSummaryStatusV1, ParameterError,
};

#[test]
fn readiness_statuses_keep_the_existing_wire_values() {
    assert_eq!(
        serde_json::to_value(OperationExecutionReadinessStatusV1::CatalogPreviewOnly).unwrap(),
        "catalog_preview_only"
    );
    assert_eq!(
        serde_json::to_value(OperationReadinessSummaryStatusV1::InstalledCatalogOnly).unwrap(),
        "installed_catalog_only"
    );
}

fn registry() -> SiteArchitectCatalog {
    installed_semantic_operation_catalog(
        semantic_extraction_registry()
            .expect("semantic catalog must be installed")
            .catalog()
            .clone(),
    )
    .expect("trusted semantic parameters")
}

#[test]
fn all_uninstalled_matrix_actions_are_explicitly_not_ready_and_cannot_accept_parameters() {
    let catalog = registry();
    let actions =
        crate::site_architect::matrix::operation_matrix(&describe_tools(&catalog).unwrap())
            .unwrap()
            .actions;
    let action_count = actions.len();
    let mut planned = 0;
    let mut source_declared = 0;
    let mut installed = 0;
    for action in actions {
        let is_installed = action.status == ContractStatus::InstalledContract;
        let inspection = inspect_uninstalled_matrix_action(action);
        if is_installed {
            installed += 1;
            assert!(
                inspection.is_none(),
                "installed action keeps its existing inspection DTO"
            );
            continue;
        }
        let inspection = inspection.expect("uninstalled action must remain inspectable");
        assert_eq!(inspection.status, "not_ready");
        assert_eq!(inspection.parameter_schema, "not_installed");
        assert_eq!(inspection.parameter_validation, "not_performed");
        assert_eq!(inspection.owner_validate_only, "not_available");
        assert!(!inspection.user_start_verified);
        assert!(!inspection.group_execution_verified);
        assert_eq!(inspection.execution, "not_started");
        match inspection.contract_status {
            ContractStatus::Planned => {
                planned += 1;
                assert!(inspection.declaration.is_none());
                assert!(inspection.proposed_ports.is_some());
            }
            ContractStatus::SourceDeclared => {
                source_declared += 1;
                assert!(inspection.declaration.is_some());
                assert!(inspection.proposed_ports.is_none());
            }
            ContractStatus::InstalledContract => panic!("installed action leaked to fallback"),
        }
    }
    let manifest: serde_json::Value =
        serde_json::from_str(include_str!("../site_architect_action_matrix_v1.json")).unwrap();
    let declared = manifest["declared_rust_contracts"]
        .as_object()
        .unwrap()
        .len();
    let proposed = manifest["proposed_ports"].as_object().unwrap().len();
    assert_eq!(action_count, declared + proposed);
    assert_eq!(
        (planned, source_declared, installed),
        (proposed, declared - 5, 5)
    );
}

fn remote_operation() -> OperationRef {
    OperationRef {
        id: OperationId::from("future.search_demand"),
        revision: 1,
    }
}

fn register_remote_contract(catalog: &mut SiteArchitectCatalog) {
    catalog
        .register_contract(OperationContract {
            reference: remote_operation(),
            owner: OperationOwnerId::from("future_provider"),
            inputs: BTreeMap::from([(
                PortId::from("input"),
                ArtifactSchema {
                    id: ArtifactTypeId::from("research.query"),
                    revision: 1,
                },
            )]),
            outputs: BTreeMap::from([(
                PortId::from("output"),
                ArtifactSchema {
                    id: ArtifactTypeId::from("research.results"),
                    revision: 1,
                },
            )]),
            invalidates: BTreeSet::new(),
            effects: BTreeSet::from([EffectId::from("provider.read")]),
            idempotency: IdempotencyPolicy::AtMostOnce,
        })
        .expect("trusted independent remote contract");
}

fn remote_owner_schema(catalog: &SiteArchitectCatalog) -> PinnedOwnerOperationSchemaV3 {
    let operation = remote_operation();
    let contract = catalog.catalog().contract(&operation).unwrap();
    let dto = |id: &str, schema: &[u8]| OwnerDtoDescriptorV3 {
        schema_id: ArtifactTypeId::from(id),
        revision: 1,
        format: OwnerDtoDescriptorFormatV3::JsonSchema2020_12,
        descriptor_bytes: schema.to_vec(),
    };
    OwnerOperationSchemaV3 {
        schema_revision: OWNER_SCHEMA_ATTESTATION_REVISION_V3,
        operation,
        owner: contract.owner.clone(),
        v2_contract_fingerprint: contract.fingerprint().unwrap(),
        inputs: BTreeMap::from([(
            PortId::from("input"),
            dto(
                "research.query",
                br#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"topic":{"type":"string","description":"EXACT_SCHEMA_ONLY"}}}"#,
            ),
        )]),
        outputs: BTreeMap::from([(
            PortId::from("output"),
            dto(
                "research.results",
                br#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"array","items":{"type":"string"}}"#,
            ),
        )]),
        failure: dto("future.infallible", b"false"),
    }
    .seal(contract)
    .unwrap()
}

#[test]
fn owner_v3_catalog_is_compact_but_one_operation_returns_full_pinned_json_dtos() {
    let mut catalog = registry();
    register_remote_contract(&mut catalog);
    let operation = remote_operation();
    let schema = remote_owner_schema(&catalog);
    let build_id = "0123456789abcdef0123456789abcdef01234567";
    catalog
        .register_owner_schema(&operation, &schema, Some(build_id), true)
        .unwrap();
    let tool = describe_tools(&catalog)
        .unwrap()
        .into_iter()
        .find(|tool| tool.operation == operation)
        .unwrap();
    let summary = tool.owner_schema.as_ref().unwrap();
    assert_eq!(summary.schema_revision, 3);
    assert_eq!(summary.schema_hash, schema.fingerprint.as_str());
    assert_eq!(summary.build_id.as_deref(), Some(build_id));
    assert_eq!((summary.input_ports, summary.output_ports), (1, 1));
    assert!(summary.route_declared);
    assert_eq!(summary.verification, "structurally_valid_only");
    let tool_json = serde_json::to_string(&tool).unwrap();
    assert!(!tool_json.contains("EXACT_SCHEMA_ONLY"));
    assert!(!tool_json.contains("descriptor_bytes"));
    assert_eq!(tool.readiness, "missing_parameter_schema");
    assert!(!tool.execution_readiness.user_start_verified);

    let inspection = inspect_operation(&catalog, &operation, None).unwrap();
    let details = inspection.owner_schema_detail.as_ref().unwrap();
    assert_eq!(details.summary, *summary);
    assert_eq!(
        details.inputs[&PortId::from("input")].schema_id.as_str(),
        "research.query"
    );
    assert_eq!(details.inputs[&PortId::from("input")].revision, 1);
    assert_eq!(
        details.inputs[&PortId::from("input")].format,
        "json_schema_2020_12"
    );
    assert_eq!(
        details.inputs[&PortId::from("input")]
            .descriptor_blake3
            .len(),
        64
    );
    let input_json = details.inputs[&PortId::from("input")]
        .json_schema
        .as_ref()
        .unwrap();
    assert_eq!(
        input_json["properties"]["topic"]["description"],
        "EXACT_SCHEMA_ONLY"
    );
    assert_eq!(
        details.outputs[&PortId::from("output")]
            .json_schema
            .as_ref()
            .unwrap()["type"],
        "array"
    );
    assert_eq!(
        details.failure.json_schema,
        Some(json!(false)),
        "valid boolean-false Infallible schema must remain a JSON boolean"
    );
    assert_eq!(details.failure.format, "json_schema_2020_12");
    let inspection_json = serde_json::to_string(&inspection).unwrap();
    assert!(!inspection_json.contains("descriptor_bytes"));
    assert_eq!(inspection.executable_owner, "not_verified");
    assert_eq!(inspection.owner_validate_only, "required_not_run");
    assert!(!inspection.execution_readiness.user_start_verified);
    assert!(!inspection.execution_readiness.group_execution_verified);

    // Caller-mutable presentation objects cannot inject data into the
    // trusted registry or promote its readiness summary.
    let mut forged_tool = tool;
    forged_tool.owner_schema.as_mut().unwrap().route_declared = false;
    forged_tool.execution_readiness.user_start_verified = true;
    let fresh = inspect_operation(&catalog, &operation, None).unwrap();
    assert!(fresh.owner_schema_detail.unwrap().summary.route_declared);
    assert!(!fresh.execution_readiness.user_start_verified);

    // A user-supplied parameters object may contain names that resemble
    // trusted metadata, but it cannot replace the registered owner pin or
    // turn an authoring inspection into independently admitted execution.
    let contract_hash = catalog
        .catalog()
        .contract(&operation)
        .unwrap()
        .fingerprint()
        .unwrap();
    catalog
        .register_remote(&operation, &contract_hash, json!({ "type": "object" }))
        .unwrap();
    let injected = RecipeParameters::from(json!({
        "owner_schema": { "schema_hash": "FAKE", "route_declared": false },
        "execution_readiness": { "user_start_verified": true },
    }));
    let with_user_json = inspect_operation(&catalog, &operation, Some(&injected)).unwrap();
    assert_eq!(
        with_user_json
            .owner_schema_detail
            .unwrap()
            .summary
            .schema_hash,
        schema.fingerprint.as_str()
    );
    assert!(!with_user_json.execution_readiness.user_start_verified);
    assert_eq!(
        with_user_json.checked_parameters.unwrap().verification,
        "requires_owner_validate_only"
    );
}

#[test]
fn owner_v3_registration_refuses_foreign_pins_tampering_and_duplicate_builds() {
    let mut catalog = registry();
    register_remote_contract(&mut catalog);
    let operation = remote_operation();
    let schema = remote_owner_schema(&catalog);
    let foreign_operation = LayerRoute::contract().reference;
    assert!(matches!(
        catalog.register_owner_schema(&foreign_operation, &schema, None, false),
        Err(ParameterError::InvalidOwnerSchema(_))
    ));
    assert!(catalog.owner_schema_summary(&foreign_operation).is_none());
    assert!(matches!(
        catalog.register_owner_schema(&operation, &schema, Some("not-a-source-sha"), false),
        Err(ParameterError::InvalidOwnerBuildId)
    ));
    assert!(catalog.owner_schema_summary(&operation).is_none());
    let mut tampered = schema.clone();
    tampered.schema.failure.descriptor_bytes = b"true".to_vec();
    assert!(matches!(
        catalog.register_owner_schema(&operation, &tampered, None, false),
        Err(ParameterError::InvalidOwnerSchema(_))
    ));
    catalog
        .register_owner_schema(&operation, &schema, None, false)
        .unwrap();
    assert!(matches!(
        catalog.register_owner_schema(&operation, &schema, None, true),
        Err(ParameterError::DuplicateOwnerSchema)
    ));
    let summary = catalog.owner_schema_summary(&operation).unwrap();
    assert!(summary.build_id.is_none());
    assert!(!summary.route_declared);
}

#[test]
fn protobuf_descriptor_bytes_are_never_returned_by_owner_inspection() {
    let mut catalog = registry();
    register_remote_contract(&mut catalog);
    let operation = remote_operation();
    let mut schema = remote_owner_schema(&catalog).schema;
    schema.failure.format = OwnerDtoDescriptorFormatV3::ProtobufFileDescriptorSet;
    schema.failure.descriptor_bytes = b"opaque-protobuf-only-descriptor-MUST-NOT-LEAK".to_vec();
    let pin = schema
        .seal(catalog.catalog().contract(&operation).unwrap())
        .unwrap();
    catalog
        .register_owner_schema(&operation, &pin, None, false)
        .unwrap();
    let detail = inspect_operation(&catalog, &operation, None).unwrap();
    let failure = &detail.owner_schema_detail.as_ref().unwrap().failure;
    assert_eq!(failure.format, "protobuf_file_descriptor_set");
    assert_eq!(failure.descriptor_blake3.len(), 64);
    assert!(failure.json_schema.is_none());
    let report =
        serde_json::to_string(&inspect_operation(&catalog, &operation, None).unwrap()).unwrap();
    assert!(!report.contains("MUST-NOT-LEAK"));
    assert!(!report.contains("descriptor_bytes"));
}

#[test]
fn individual_operation_inspection_returns_exact_installed_metadata_without_executing() {
    let catalog = registry();
    let operation = LayerRoute::contract().reference;
    let parameters = RecipeParameters::from(json!({}));
    let report = inspect_operation(&catalog, &operation, Some(&parameters)).unwrap();
    assert_eq!(report.tool.operation, operation);
    assert_eq!(report.tool.owner, "semantic_extraction");
    assert!(report.tool.contract_hash.len() > 16);
    assert_eq!(report.status, "registered_operation_inspection_only");
    assert_eq!(
        report.authoring_stage,
        OperationAuthoringStageV1::LocalParametersChecked
    );
    assert_eq!(report.input_bindings, "not_checked");
    assert_eq!(report.owner_validate_only, "required_not_run");
    assert_eq!(report.operator_admission, "not_issued_by_inspection");
    assert_eq!(report.executable_owner, "not_verified");
    assert_eq!(report.provider_connectivity, "not_checked");
    assert_eq!(report.execution, "not_started");
    assert_eq!(report.execution_readiness, report.tool.execution_readiness);
    assert_eq!(report.execution_readiness.schema_revision, 1);
    assert_eq!(
        report.execution_readiness.status,
        OperationExecutionReadinessStatusV1::CatalogPreviewOnly
    );
    assert_eq!(
        report.execution_readiness.next_action_code,
        OperationNextActionV1::BindTypedSource
    );
    assert_eq!(report.next_action, report.execution_readiness.next_action);
    assert_eq!(
        report.execution_readiness.parameter_contract,
        OperationGateV1::DefinitionInstalled
    );
    assert_eq!(
        report.execution_readiness.typed_output_contract,
        OperationGateV1::DefinitionInstalled
    );
    assert_eq!(
        report.execution_readiness.owner_validate_only_history,
        OperationGateV1::NotVerified
    );
    assert_eq!(
        report
            .execution_readiness
            .authenticated_principal_tenant_acl,
        OperationGateV1::NotVerified
    );
    assert_eq!(
        report.execution_readiness.bounded_one_use_request_grant,
        OperationGateV1::NotVerified
    );
    assert_eq!(
        report.execution_readiness.temporal_start_and_server_history,
        OperationGateV1::NotVerified
    );
    assert_eq!(
        report.execution_readiness.provider_usage_and_budget_receipt,
        OperationGateV1::NotApplicable
    );
    assert!(!report.execution_readiness.user_start_verified);
    assert!(!report.execution_readiness.group_execution_verified);
    let checked = report.checked_parameters.unwrap();
    assert_eq!(checked.status, "typed_configuration_checked");
    assert_eq!(checked.verification, "typed_local");
    assert_eq!(checked.parameter_hash.len(), 64);
}

#[test]
fn local_dto_rejects_unrecognized_configuration_and_does_not_echo_values() {
    let catalog = registry();
    let operation = LayerRoute::contract().reference;
    let secret = "test-only-secret-must-not-be-echoed";
    let parameters = RecipeParameters::from(json!({"api_key": secret}));
    let error = inspect_operation(&catalog, &operation, Some(&parameters))
        .err()
        .expect("unrecognized DTO values must be rejected");
    let problem = error.problem();
    assert_eq!(problem.code, "operation_parameters_invalid");
    assert!(!problem.message.contains(secret));
    assert!(!problem.next_action.contains(secret));
}

#[test]
fn unknown_operations_and_missing_owner_schema_fail_closed() {
    let mut catalog = registry();
    let unknown = remote_operation();
    assert_eq!(
        inspect_operation(&catalog, &unknown, None)
            .err()
            .expect("unregistered operation must be rejected")
            .problem()
            .code,
        "operation_unavailable"
    );
    register_remote_contract(&mut catalog);
    let report = inspect_operation(&catalog, &unknown, None).unwrap();
    assert!(report.tool.parameters.is_none());
    assert_eq!(
        report.authoring_stage,
        OperationAuthoringStageV1::DefinitionInstalled
    );
    assert_eq!(report.tool.readiness, "missing_parameter_schema");
    assert_eq!(report.executable_owner, "not_verified");
    assert_eq!(
        report.execution_readiness.parameter_contract,
        OperationGateV1::DefinitionMissing
    );
    assert_eq!(
        report.execution_readiness.next_action_code,
        OperationNextActionV1::InstallParameterSchema
    );
    assert_eq!(
        report.execution_readiness.provider_usage_and_budget_receipt,
        OperationGateV1::NotVerified
    );
    assert!(!report.execution_readiness.user_start_verified);
    assert_eq!(
        inspect_operation(&catalog, &unknown, Some(&RecipeParameters::default()))
            .err()
            .expect("parameter schema required")
            .problem()
            .code,
        "operation_parameter_schema_missing"
    );
}

#[test]
fn remote_owner_settings_need_validate_only_and_new_settings_change_digest() {
    let mut catalog = registry();
    register_remote_contract(&mut catalog);
    let operation = remote_operation();
    let fingerprint = catalog
        .catalog()
        .contract(&operation)
        .unwrap()
        .fingerprint()
        .unwrap();
    catalog
        .register_remote(
            &operation,
            &fingerprint,
            json!({"type":"object","properties":{"region":{"type":"string"}}}),
        )
        .unwrap();
    let east = RecipeParameters::from(json!({"region": "east"}));
    let west = RecipeParameters::from(json!({"region": "west"}));
    let first = inspect_operation(&catalog, &operation, Some(&east)).unwrap();
    let second = inspect_operation(&catalog, &operation, Some(&west)).unwrap();
    assert_eq!(first.tool.readiness, "requires_owner_admission");
    assert_eq!(
        first.authoring_stage,
        OperationAuthoringStageV1::SchemaShapeCheckedOnly
    );
    assert_eq!(first.owner_validate_only, "required_not_run");
    assert_eq!(first.operator_admission, "not_issued_by_inspection");
    assert_eq!(first.executable_owner, "not_verified");
    assert_eq!(
        first.execution_readiness.parameter_contract,
        OperationGateV1::IndependentOwnerValidationRequired
    );
    assert_eq!(
        first.execution_readiness.next_action_code,
        OperationNextActionV1::ObtainIndependentOwnerValidation
    );
    assert_eq!(
        first.execution_readiness.provider_usage_and_budget_receipt,
        OperationGateV1::NotVerified
    );
    assert_eq!(
        first.execution_readiness.typed_failure_wire,
        OperationGateV1::NotVerified
    );
    assert!(!first.execution_readiness.user_start_verified);
    let visible = serde_json::to_string(&first).unwrap();
    assert!(!visible.contains("east"));
    assert!(!visible.contains("west"));
    let structured = serde_json::to_value(&first).unwrap();
    assert_eq!(structured["authoring_stage"], "schema_shape_checked_only");
    assert_eq!(
        structured["execution_readiness"]["next_action_code"],
        "obtain_independent_owner_validation"
    );
    assert_eq!(structured["execution"], "not_started");
    assert_eq!(
        first.checked_parameters.as_ref().unwrap().status,
        "schema_shape_checked_only"
    );
    assert_eq!(
        first.checked_parameters.as_ref().unwrap().verification,
        "requires_owner_validate_only"
    );
    assert_ne!(
        first.checked_parameters.unwrap().parameter_hash,
        second.checked_parameters.unwrap().parameter_hash
    );
    let invalid = RecipeParameters::from(json!(["array"]));
    assert_eq!(
        inspect_operation(&catalog, &operation, Some(&invalid))
            .err()
            .expect("non-object parameters must be rejected")
            .problem()
            .code,
        "operation_parameters_invalid"
    );
}

#[test]
fn every_installed_catalog_operation_stays_nonexecuting_without_independent_evidence() {
    let catalog = registry();
    let tools = describe_tools(&catalog).unwrap();
    assert!(!tools.is_empty());
    for tool in tools {
        let readiness = &tool.execution_readiness;
        assert_eq!(
            readiness.status,
            OperationExecutionReadinessStatusV1::CatalogPreviewOnly
        );
        assert_eq!(
            readiness.installed_runtime_owner_route,
            OperationGateV1::NotVerified
        );
        assert_eq!(
            readiness.bounded_one_use_request_grant,
            OperationGateV1::NotVerified
        );
        assert!(!readiness.user_start_verified);
        assert!(!readiness.group_execution_verified);
    }
}

#[test]
fn catalog_only_summary_refuses_unattested_execution_counts() {
    let catalog = registry();
    let mut tools = describe_tools(&catalog).unwrap();
    assert!(!tools.is_empty());
    // Tool descriptions are public presentation objects. Their mutable flags
    // are not an authenticated owner, grant or Temporal receipt attestation.
    tools[0].execution_readiness.user_start_verified = true;
    tools[0].execution_readiness.group_execution_verified = true;
    let summary = summarize_local_execution_readiness(&tools);
    assert_eq!(
        summary.status,
        OperationReadinessSummaryStatusV1::InstalledCatalogOnly
    );
    assert_eq!(summary.installed_versioned_operations, tools.len());
    assert_eq!(summary.user_start_verified, 0);
    assert_eq!(summary.group_execution_verified, 0);
}
