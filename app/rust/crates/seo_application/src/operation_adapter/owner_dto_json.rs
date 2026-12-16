//! Test-only JSON inspection of generated owner schema descriptors.
//! No dynamic JSON is admitted to the production owner-schema factory.

use super::*;
use operation_protocol::{
    owner_schema_json::{descriptor, WireRole},
    ArtifactSchema, ArtifactTypeId, Operation, OwnerDtoDescriptorV3, PortId,
};
use serde_json::Value;

fn descriptor_json(descriptor: &OwnerDtoDescriptorV3) -> Value {
    serde_json::from_slice(&descriptor.descriptor_bytes).expect("derived JSON Schema is valid JSON")
}

fn verify_one_owner_schema<O: Operation>(
    schemas: BTreeMap<OperationRef, PinnedOwnerOperationSchemaV3>,
) {
    let contract = O::contract();
    let pin = schemas
        .get(&contract.reference)
        .expect("exact owner schema");
    pin.validate(&contract).unwrap();
    for descriptor in pin
        .schema
        .inputs
        .values()
        .chain(pin.schema.outputs.values())
    {
        assert_eq!(descriptor_json(descriptor)["type"], "object");
    }
    assert_eq!(descriptor_json(&pin.schema.failure), Value::Bool(false));
}

macro_rules! individual_owner_schema_test {
    ($name:ident, $operation:ty, $export:ident) => {
        #[test]
        fn $name() {
            verify_one_owner_schema::<$operation>($export().unwrap());
        }
    };
}

individual_owner_schema_test!(
    v3_layer_route,
    LayerRoute,
    semantic_extraction_owner_schemas
);
individual_owner_schema_test!(
    v3_entity_spans,
    EntitySpans,
    semantic_extraction_owner_schemas
);
individual_owner_schema_test!(
    v3_canonicalize_mentions,
    CanonicalizeMentions,
    semantic_extraction_owner_schemas
);
individual_owner_schema_test!(
    v3_editorial_topics,
    EditorialTopics,
    semantic_extraction_owner_schemas
);
individual_owner_schema_test!(
    v3_operational_entities,
    OperationalEntities,
    semantic_extraction_owner_schemas
);
individual_owner_schema_test!(
    v3_seo_signals,
    ExtractSeoSignals,
    signal_extraction_owner_schemas
);
individual_owner_schema_test!(
    v3_commercial_signals,
    ExtractCommercialSignals,
    signal_extraction_owner_schemas
);

#[test]
fn signal_owner_schemas_bind_actual_dtos_and_separate_owners() {
    let schemas = signal_extraction_owner_schemas().unwrap();
    let contracts = [
        ExtractSeoSignals::contract(),
        ExtractCommercialSignals::contract(),
    ];
    assert_eq!(schemas.len(), contracts.len());
    assert_ne!(contracts[0].owner, contracts[1].owner);
    for contract in contracts {
        let schema = &schemas[&contract.reference];
        schema.validate(&contract).unwrap();
        let input = descriptor_json(&schema.schema.inputs[&PortId::from("input")]);
        assert!(input["properties"]["section_id"].is_object());
        assert!(input["properties"]["raw_text"].is_object());
        assert_eq!(input["additionalProperties"], false);
        let output = descriptor_json(&schema.schema.outputs[&PortId::from("output")]);
        assert!(output["properties"]["signals"].is_object());
        assert_eq!(descriptor_json(&schema.schema.failure), Value::Bool(false));
    }
}

#[test]
fn schema_is_derived_for_each_real_installed_semantic_contract() {
    let schemas = semantic_extraction_owner_schemas().unwrap();
    let expected = [
        LayerRoute::contract().reference,
        EntitySpans::contract().reference,
        LocateSpans::contract().reference,
        MatchMentions::contract().reference,
        CanonicalizeMentions::contract().reference,
        EditorialTopics::contract().reference,
        OperationalEntities::contract().reference,
    ];
    assert_eq!(schemas.len(), expected.len());
    for operation in expected {
        assert!(
            schemas.contains_key(&operation),
            "missing semantic schema: {operation:?}"
        );
    }
    for schema in schemas.values() {
        let installed = super::super::semantic_extraction_registry()
            .unwrap()
            .catalog()
            .contract(&schema.schema.operation)
            .cloned()
            .expect("every derived schema belongs to installed operation");
        schema.validate(&installed).unwrap();
        for desc in schema
            .schema
            .inputs
            .values()
            .chain(schema.schema.outputs.values())
        {
            let json = descriptor_json(desc);
            assert_eq!(
                json["$schema"],
                "https://json-schema.org/draft/2020-12/schema"
            );
            assert_eq!(json["type"], "object");
            assert!(json["properties"].is_object());
        }
        assert_eq!(descriptor_json(&schema.schema.failure), Value::Bool(false));
    }
}

#[test]
fn generated_schema_includes_optional_fields_nested_structs_and_serde_enum_variants() {
    let schemas = semantic_extraction_owner_schemas().unwrap();
    let layer = &schemas[&LayerRoute::contract().reference];
    let output = descriptor_json(&layer.schema.outputs[&PortId::from("output")]);
    assert!(output["properties"]["hitl_reason"].is_object());
    assert!(output["properties"]["layer_scores"].is_object());
    assert!(output["$defs"]["LayerScores"]["properties"]["procedural"].is_object());
    // A serialized Option<T> without skip_serializing_if is always emitted:
    // Some(value) or null. It is nullable, but required on the Output wire.
    assert!(output["required"]
        .as_array()
        .unwrap()
        .contains(&Value::String("hitl_reason".into())));
    assert!(output["properties"]["hitl_reason"]
        .to_string()
        .contains("\"null\""));

    let mapping = &schemas[&CanonicalizeMentions::contract().reference];
    let mapping_output = descriptor_json(&mapping.schema.outputs[&PortId::from("output")]);
    let enum_values = &mapping_output["$defs"]["MatchingStage"]["enum"];
    assert!(enum_values
        .as_array()
        .unwrap()
        .contains(&Value::String("vector_qdrant".into())));
}

#[test]
fn dto_field_type_and_variant_changes_produce_different_structural_descriptors() {
    #[derive(JsonSchema)]
    #[allow(dead_code)]
    struct OldDto {
        item: String,
        optional: Option<u32>,
    }
    #[derive(JsonSchema)]
    #[allow(dead_code)]
    struct NewDto {
        item: u32,
        optional: Option<u32>,
    }
    #[derive(JsonSchema)]
    #[allow(dead_code)]
    enum OldEnum {
        First,
        Second,
    }
    #[derive(JsonSchema)]
    #[allow(dead_code)]
    enum NewEnum {
        First,
        Third,
    }
    let artifact = ArtifactSchema {
        id: ArtifactTypeId::from("test.field"),
        revision: 1,
    };
    assert_ne!(
        descriptor::<OldDto>(&artifact, WireRole::DeserializeInput)
            .unwrap()
            .descriptor_bytes,
        descriptor::<NewDto>(&artifact, WireRole::DeserializeInput)
            .unwrap()
            .descriptor_bytes
    );
    assert_ne!(
        descriptor::<OldEnum>(&artifact, WireRole::DeserializeInput)
            .unwrap()
            .descriptor_bytes,
        descriptor::<NewEnum>(&artifact, WireRole::DeserializeInput)
            .unwrap()
            .descriptor_bytes
    );
    let descriptor =
        descriptor_json(&descriptor::<OldDto>(&artifact, WireRole::DeserializeInput).unwrap());
    assert!(descriptor["required"]
        .as_array()
        .unwrap()
        .contains(&Value::String("item".into())));
    assert!(!descriptor["required"]
        .as_array()
        .unwrap()
        .contains(&Value::String("optional".into())));
}

#[test]
fn direction_sensitive_serde_wire_is_reflected_in_generated_input_and_output() {
    #[derive(JsonSchema, serde::Serialize, serde::Deserialize)]
    #[allow(dead_code)]
    struct DirectionalDto {
        #[serde(rename(serialize = "sent", deserialize = "received"))]
        name: String,
        #[serde(skip_serializing)]
        private_input: String,
    }
    let artifact = ArtifactSchema {
        id: ArtifactTypeId::from("test.directional"),
        revision: 1,
    };
    let decoded = descriptor::<DirectionalDto>(&artifact, WireRole::DeserializeInput).unwrap();
    let encoded = descriptor::<DirectionalDto>(&artifact, WireRole::SerializeOutput).unwrap();
    assert_ne!(decoded.descriptor_bytes, encoded.descriptor_bytes);
    let decode_json = descriptor_json(&decoded);
    let encode_json = descriptor_json(&encoded);
    assert!(decode_json["properties"]["received"].is_object());
    assert!(decode_json["properties"]["private_input"].is_object());
    assert!(encode_json["properties"]["sent"].is_object());
    assert!(encode_json["properties"].get("private_input").is_none());
}
