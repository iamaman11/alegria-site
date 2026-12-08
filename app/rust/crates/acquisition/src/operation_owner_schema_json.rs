//! Acquisition-owned JSON wire codec and structural DTO attestations.
//!
//! This is the external JSON boundary for the pure acquisition operations.
//! The acquisition domain remains independent of the generic DAG runner and
//! never opens a provider, SQL connection, or Temporal connection. A separate
//! Temporal worker must still establish scope, source admission and History.

use std::collections::BTreeMap;

use operation_protocol::{
    ArtifactSchema, ArtifactTypeId, Operation, OperationRef, OwnerDtoDescriptorFormatV3,
    OwnerDtoDescriptorV3, OwnerOperationSchemaV3, OwnerSchemaErrorV3, PinnedOwnerOperationSchemaV3,
    PlanError, PortId, DAG_MAX_INPUT_BYTES, DAG_MAX_RESULT_BYTES,
    OWNER_SCHEMA_ATTESTATION_REVISION_V3,
};
use schemars::{generate::SchemaSettings, JsonSchema};
use serde::{de::DeserializeOwned, Serialize};

use crate::operations::{
    ClassifySourcePage, EvaluateDomBlocks, ParsePdf, PdfParseFailureV1, PdfSnapshotV1,
    PrepareEntitySpanInput, PrepareEntitySpanInputFailure, PrepareEntitySpanRequest,
    PureAcquisitionOperation, SectionHtml, SectionText,
};

use crate::source_version_comparison::{CompareSourceVersions, SourceVersionComparisonInputV1};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcquisitionPureWireError {
    UnknownOperation,
    InputTooLarge,
    InvalidInput,
    PreparationRejected(PrepareEntitySpanInputFailure),
    PdfRejected(PdfParseFailureV1),
    InvalidOutput,
    OutputTooLarge,
}

/// ValidateOnly decodes inputs and enforces the preparation gate without
/// interpreting the result as a remote-source observation.
pub fn validate_acquisition_pure_input(
    operation: &OperationRef,
    payload: &[u8],
) -> Result<(), AcquisitionPureWireError> {
    if payload.len() > DAG_MAX_INPUT_BYTES {
        return Err(AcquisitionPureWireError::InputTooLarge);
    }
    if operation == &ClassifySourcePage::contract().reference {
        return decode_input::<ClassifySourcePage>(payload);
    }
    if operation == &EvaluateDomBlocks::contract().reference {
        return decode_input::<EvaluateDomBlocks>(payload);
    }
    if operation == &SectionHtml::contract().reference {
        return decode_input::<SectionHtml>(payload);
    }
    if operation == &SectionText::contract().reference {
        return decode_input::<SectionText>(payload);
    }
    if operation == &ParsePdf::contract().reference {
        // Same strict parser as execution; ValidateOnly cannot approve a
        // malformed or over-budget document by checking only its envelope.
        return parse_pdf(payload).map(|_| ());
    }
    if operation == &PrepareEntitySpanInput::contract().reference {
        return prepare(payload).map(|_| ());
    }
    if operation == &CompareSourceVersions::contract().reference {
        return decode_comparison(payload).map(|_| ());
    }
    Err(AcquisitionPureWireError::UnknownOperation)
}

fn decode_comparison(
    payload: &[u8],
) -> Result<SourceVersionComparisonInputV1, AcquisitionPureWireError> {
    let unique = operation_protocol::decode_unique_schema_json(payload)
        .map_err(|_| AcquisitionPureWireError::InvalidInput)?;
    serde_json::from_value(unique).map_err(|_| AcquisitionPureWireError::InvalidInput)
}

fn decode_input<O>(payload: &[u8]) -> Result<(), AcquisitionPureWireError>
where
    O: PureAcquisitionOperation,
{
    serde_json::from_slice::<O::Input>(payload)
        .map(|_| ())
        .map_err(|_| AcquisitionPureWireError::InvalidInput)
}

/// Exact, versioned leaf-owner dispatch. No request-supplied Rust type names,
/// arbitrary URLs, route maps or effect authorization are accepted. The
/// outer, independently authorized Temporal executor must check RunScope.
pub fn execute_acquisition_pure(
    operation: &OperationRef,
    payload: &[u8],
) -> Result<Vec<u8>, AcquisitionPureWireError> {
    if payload.len() > DAG_MAX_INPUT_BYTES {
        return Err(AcquisitionPureWireError::InputTooLarge);
    }
    if operation == &ClassifySourcePage::contract().reference {
        return evaluate::<ClassifySourcePage>(payload);
    }
    if operation == &EvaluateDomBlocks::contract().reference {
        return evaluate::<EvaluateDomBlocks>(payload);
    }
    if operation == &SectionHtml::contract().reference {
        return evaluate::<SectionHtml>(payload);
    }
    if operation == &SectionText::contract().reference {
        return evaluate::<SectionText>(payload);
    }
    if operation == &ParsePdf::contract().reference {
        return encode_output(&parse_pdf(payload)?);
    }
    if operation == &PrepareEntitySpanInput::contract().reference {
        return encode_output(&prepare(payload)?);
    }
    if operation == &CompareSourceVersions::contract().reference {
        return encode_output(&CompareSourceVersions::evaluate(&decode_comparison(
            payload,
        )?));
    }
    Err(AcquisitionPureWireError::UnknownOperation)
}

fn parse_pdf(
    payload: &[u8],
) -> Result<source_section_contracts::DocumentSectionsV1, AcquisitionPureWireError> {
    let input: PdfSnapshotV1 =
        serde_json::from_slice(payload).map_err(|_| AcquisitionPureWireError::InvalidInput)?;
    ParsePdf::evaluate(&input).map_err(AcquisitionPureWireError::PdfRejected)
}

fn prepare(
    payload: &[u8],
) -> Result<source_section_contracts::EntitySpanInput, AcquisitionPureWireError> {
    let input: PrepareEntitySpanRequest =
        serde_json::from_slice(payload).map_err(|_| AcquisitionPureWireError::InvalidInput)?;
    PrepareEntitySpanInput::evaluate(&input).map_err(AcquisitionPureWireError::PreparationRejected)
}

fn evaluate<O>(payload: &[u8]) -> Result<Vec<u8>, AcquisitionPureWireError>
where
    O: PureAcquisitionOperation,
    O::Input: DeserializeOwned,
    O::Output: Serialize,
{
    let input: O::Input =
        serde_json::from_slice(payload).map_err(|_| AcquisitionPureWireError::InvalidInput)?;
    encode_output(&O::evaluate(&input))
}

fn encode_output(output: &impl Serialize) -> Result<Vec<u8>, AcquisitionPureWireError> {
    let bytes = serde_json::to_vec(output).map_err(|_| AcquisitionPureWireError::InvalidOutput)?;
    if bytes.len() > DAG_MAX_RESULT_BYTES {
        return Err(AcquisitionPureWireError::OutputTooLarge);
    }
    Ok(bytes)
}

#[derive(Debug, Clone, Copy)]
enum WireRole {
    DeserializeInput,
    SerializeOutput,
}

fn dto_descriptor<T: JsonSchema>(
    artifact: &ArtifactSchema,
    role: WireRole,
) -> Result<OwnerDtoDescriptorV3, OwnerSchemaErrorV3> {
    let settings = SchemaSettings::draft2020_12();
    let generator = match role {
        WireRole::DeserializeInput => settings.for_deserialize(),
        WireRole::SerializeOutput => settings.for_serialize(),
    };
    let schema = generator.into_generator().into_root_schema_for::<T>();
    let descriptor_bytes = serde_json::to_vec(&schema).map_err(|error| {
        OwnerSchemaErrorV3::InvalidV2Contract(PlanError::Serialization(error.to_string()))
    })?;
    Ok(OwnerDtoDescriptorV3 {
        schema_id: artifact.id.clone(),
        revision: artifact.revision,
        format: OwnerDtoDescriptorFormatV3::JsonSchema2020_12,
        descriptor_bytes,
    })
}

fn generated_owner_schema<O>(
    failure: OwnerDtoDescriptorV3,
) -> Result<PinnedOwnerOperationSchemaV3, OwnerSchemaErrorV3>
where
    O: Operation,
    O::Input: JsonSchema,
    O::Output: JsonSchema,
{
    let contract = O::contract();
    if contract.inputs.len() != 1 || contract.outputs.len() != 1 {
        return Err(OwnerSchemaErrorV3::PortDescriptorMismatch);
    }
    let (input_port, input_schema) = contract
        .inputs
        .iter()
        .next()
        .ok_or(OwnerSchemaErrorV3::PortDescriptorMismatch)?;
    let (output_port, output_schema) = contract
        .outputs
        .iter()
        .next()
        .ok_or(OwnerSchemaErrorV3::PortDescriptorMismatch)?;
    OwnerOperationSchemaV3 {
        schema_revision: OWNER_SCHEMA_ATTESTATION_REVISION_V3,
        operation: contract.reference.clone(),
        owner: contract.owner.clone(),
        v2_contract_fingerprint: contract.fingerprint()?,
        inputs: BTreeMap::<PortId, OwnerDtoDescriptorV3>::from([(
            input_port.clone(),
            dto_descriptor::<O::Input>(input_schema, WireRole::DeserializeInput)?,
        )]),
        outputs: BTreeMap::<PortId, OwnerDtoDescriptorV3>::from([(
            output_port.clone(),
            dto_descriptor::<O::Output>(output_schema, WireRole::SerializeOutput)?,
        )]),
        failure,
    }
    .seal(&contract)
}

/// Structural schemas are generated only from this owner's compiled DTOs.
/// They may be installed in a root-owned trusted catalog but never self-issued
/// as an admission credential by an untrusted caller.
pub fn acquisition_owner_schemas(
) -> Result<BTreeMap<OperationRef, PinnedOwnerOperationSchemaV3>, OwnerSchemaErrorV3> {
    let infallible = || OwnerDtoDescriptorV3 {
        schema_id: ArtifactTypeId::from("acquisition.infallible_failure"),
        revision: 1,
        format: OwnerDtoDescriptorFormatV3::JsonSchema2020_12,
        descriptor_bytes: b"false".to_vec(),
    };
    let failure = dto_descriptor::<<PrepareEntitySpanInput as Operation>::Failure>(
        &ArtifactSchema {
            id: "acquisition.prepare_entity_span_input_failure".into(),
            revision: 1,
        },
        WireRole::SerializeOutput,
    )?;
    let pdf_failure = dto_descriptor::<<ParsePdf as Operation>::Failure>(
        &ArtifactSchema {
            id: "acquisition.pdf_parse_failure".into(),
            revision: 1,
        },
        WireRole::SerializeOutput,
    )?;
    let entries = [
        generated_owner_schema::<ClassifySourcePage>(infallible())?,
        generated_owner_schema::<EvaluateDomBlocks>(infallible())?,
        generated_owner_schema::<PrepareEntitySpanInput>(failure)?,
        generated_owner_schema::<SectionHtml>(infallible())?,
        generated_owner_schema::<SectionText>(infallible())?,
        generated_owner_schema::<ParsePdf>(pdf_failure)?,
        generated_owner_schema::<CompareSourceVersions>(infallible())?,
    ];
    Ok(entries
        .into_iter()
        .map(|entry| (entry.schema.operation.clone(), entry))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn owner_schemas_are_generated_from_real_input_and_output_dtos() {
        let schemas = acquisition_owner_schemas().unwrap();
        assert_eq!(schemas.len(), 7);
        for (operation, pinned) in schemas {
            let contract = if operation == ClassifySourcePage::contract().reference {
                ClassifySourcePage::contract()
            } else if operation == EvaluateDomBlocks::contract().reference {
                EvaluateDomBlocks::contract()
            } else if operation == PrepareEntitySpanInput::contract().reference {
                PrepareEntitySpanInput::contract()
            } else if operation == SectionText::contract().reference {
                SectionText::contract()
            } else if operation == ParsePdf::contract().reference {
                ParsePdf::contract()
            } else if operation == CompareSourceVersions::contract().reference {
                CompareSourceVersions::contract()
            } else {
                SectionHtml::contract()
            };
            pinned.validate(&contract).unwrap();
            for descriptor in pinned
                .schema
                .inputs
                .values()
                .chain(pinned.schema.outputs.values())
            {
                let schema: Value = serde_json::from_slice(&descriptor.descriptor_bytes).unwrap();
                assert_eq!(
                    schema["$schema"],
                    "https://json-schema.org/draft/2020-12/schema"
                );
                if operation == CompareSourceVersions::contract().reference
                    && descriptor.schema_id.as_str() == "evidence.source_versions.comparison_result"
                {
                    assert_eq!(schema["oneOf"].as_array().unwrap().len(), 3);
                } else {
                    assert_eq!(schema["type"], "object");
                    assert!(schema["properties"].is_object());
                }
            }
            if operation != PrepareEntitySpanInput::contract().reference
                && operation != ParsePdf::contract().reference
            {
                assert_eq!(pinned.schema.failure.descriptor_bytes, b"false");
            }
        }
    }

    #[test]
    fn source_dto_schema_reflects_nested_blocks_and_serde_enum_variants() {
        let schemas = acquisition_owner_schemas().unwrap();
        let blocks = &schemas[&EvaluateDomBlocks::contract().reference];
        let schema: Value =
            serde_json::from_slice(&blocks.schema.inputs[&PortId::from("input")].descriptor_bytes)
                .unwrap();
        assert_eq!(schema["properties"]["blocks"]["type"], "array");
        assert_eq!(schema["$defs"]["StrictDomBlockInput"]["type"], "object");
        let enum_variants = &schema["$defs"]["BlockRole"]["enum"];
        assert!(enum_variants
            .as_array()
            .unwrap()
            .contains(&Value::String("content_main".to_owned())));
        assert!(enum_variants
            .as_array()
            .unwrap()
            .contains(&Value::String("navigation".to_owned())));
    }

    #[test]
    fn existing_leaf_operations_execute_and_fail_closed() {
        let page = execute_acquisition_pure(
            &ClassifySourcePage::contract().reference,
            br#"{"url":"https://example.org/menu","title":"Menu","raw_text":"Visa fee EUR 25"}"#,
        )
        .unwrap();
        let page: Value = serde_json::from_slice(&page).unwrap();
        assert_eq!(page["page_mode"], "menu_page");
        let blocks = execute_acquisition_pure(
            &EvaluateDomBlocks::contract().reference,
            br#"{"blocks":[{"dom_block_id":"body","block_role":"content_main","text":"Visa fee EUR 25"}]}"#,
        )
        .unwrap();
        let blocks: Value = serde_json::from_slice(&blocks).unwrap();
        assert_eq!(blocks["blocks"][0]["allow_extraction"], true);

        let bad = br#"{"blocks":[{"dom_block_id":"body","block_role":"content_main","text":"x","extra":true}]}"#;
        assert_eq!(
            execute_acquisition_pure(&EvaluateDomBlocks::contract().reference, bad),
            Err(AcquisitionPureWireError::InvalidInput)
        );
        assert_eq!(
            validate_acquisition_pure_input(&EvaluateDomBlocks::contract().reference, bad),
            Err(AcquisitionPureWireError::InvalidInput)
        );
        assert_eq!(
            execute_acquisition_pure(
                &ClassifySourcePage::contract().reference,
                br#"{"url":"a","url":"b","title":"x","raw_text":"x"}"#
            ),
            Err(AcquisitionPureWireError::InvalidInput)
        );
        assert_eq!(
            execute_acquisition_pure(
                &OperationRef {
                    id: "acquisition.unknown".into(),
                    revision: 1,
                },
                b"{}"
            ),
            Err(AcquisitionPureWireError::UnknownOperation)
        );
        assert_eq!(
            execute_acquisition_pure(
                &ClassifySourcePage::contract().reference,
                &vec![b'x'; DAG_MAX_INPUT_BYTES + 1]
            ),
            Err(AcquisitionPureWireError::InputTooLarge)
        );
    }

    #[test]
    fn html_section_is_typed_and_uses_existing_extractor() {
        let operation = SectionHtml::contract().reference;
        let input = br#"{"url":"https://example.org/visa","html":"<h1>Fees</h1><p>EUR 25</p>"}"#;
        validate_acquisition_pure_input(&operation, input).unwrap();
        let result = execute_acquisition_pure(&operation, input).unwrap();
        let decoded: crate::operations::DocumentSectionsV1 =
            serde_json::from_slice(&result).unwrap();
        assert_eq!(decoded.sections.len(), 1);
        assert!(decoded.sections[0].content_md.contains("EUR 25"));
        assert_eq!(
            validate_acquisition_pure_input(&operation, br#"{"url":"x","html":"y","extra":true}"#),
            Err(AcquisitionPureWireError::InvalidInput)
        );
    }

    #[test]
    fn pdf_wire_exact_bytes_and_failure_are_independent() {
        let op = ParsePdf::contract().reference;
        let mut input = crate::pdf_parser::pdf_snapshot_v1(
            include_bytes!("../tests/fixtures/two_text_pages.pdf").to_vec(),
        );
        let bytes = serde_json::to_vec(&input).unwrap();
        validate_acquisition_pure_input(&op, &bytes).unwrap();
        let result: crate::operations::DocumentSectionsV1 =
            serde_json::from_slice(&execute_acquisition_pure(&op, &bytes).unwrap()).unwrap();
        assert_eq!(result.sections.len(), 2);
        input.pdf_bytes.push(b' ');
        let changed = serde_json::to_vec(&input).unwrap();
        assert_eq!(
            validate_acquisition_pure_input(&op, &changed),
            Err(AcquisitionPureWireError::PdfRejected(
                PdfParseFailureV1::InvalidDigest
            ))
        );
        assert_eq!(
            execute_acquisition_pure(&op, &changed),
            Err(AcquisitionPureWireError::PdfRejected(
                PdfParseFailureV1::InvalidDigest
            ))
        );
    }

    #[test]
    fn prepare_enforces_gate_in_validation_and_execution() {
        use PrepareEntitySpanInputFailure::*;

        let reference = PrepareEntitySpanInput::contract().reference;
        let good = br#"{"page":{"url":"https://example.org/visa","title":"Visa","raw_text":"Visa fee EUR 25"},"block":{"dom_block_id":"body","block_role":"content_main","text":"Visa fee EUR 25"}}"#;
        validate_acquisition_pure_input(&reference, good).unwrap();
        let output: Value =
            serde_json::from_slice(&execute_acquisition_pure(&reference, good).unwrap()).unwrap();
        assert_eq!(output["section_id"], "body");
        assert_eq!(output["raw_text"], "Visa fee EUR 25");
        let good: Value = serde_json::from_slice(good).unwrap();
        for (pointer, value, reason) in [
            ("/block/dom_block_id", " body", InvalidBlockId),
            ("/block/text", "   ", BlankRawText),
            ("/block/block_role", "navigation", BlockDisallowsExtraction),
            ("/page/title", "Login", PageDisallowsExtraction),
        ] {
            let mut bad = good.clone();
            *bad.pointer_mut(pointer).unwrap() = Value::String(value.to_owned());
            let bytes = serde_json::to_vec(&bad).unwrap();
            assert_eq!(
                validate_acquisition_pure_input(&reference, &bytes),
                Err(AcquisitionPureWireError::PreparationRejected(reason))
            );
            assert_eq!(
                execute_acquisition_pure(&reference, &bytes),
                Err(AcquisitionPureWireError::PreparationRejected(reason))
            );
        }
        let schemas = acquisition_owner_schemas().unwrap();
        let schema = &schemas[&reference].schema;
        assert_eq!(
            schema.outputs[&PortId::from("output")].schema_id,
            source_section_contracts::entity_span_input_schema().id
        );
        assert_ne!(schema.failure.descriptor_bytes, b"false");
    }

    #[test]
    fn changed_owner_dto_changes_structural_descriptor() {
        #[derive(JsonSchema)]
        struct Original {
            keyword: String,
        }
        #[derive(JsonSchema)]
        struct Changed {
            keyword: Vec<String>,
        }
        let schema = ArtifactSchema {
            id: ArtifactTypeId::from("test.acquisition"),
            revision: 1,
        };
        assert_ne!(
            dto_descriptor::<Original>(&schema, WireRole::DeserializeInput)
                .unwrap()
                .descriptor_bytes,
            dto_descriptor::<Changed>(&schema, WireRole::DeserializeInput)
                .unwrap()
                .descriptor_bytes
        );
    }
}
