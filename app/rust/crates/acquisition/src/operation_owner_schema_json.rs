//! Acquisition-owned JSON wire codec and structural DTO attestations.
//!
//! This is the external JSON boundary for the pure acquisition operations.
//! The acquisition domain remains independent of the generic DAG runner and
//! never opens a provider, SQL connection, or Temporal connection. A separate
//! Temporal worker must still establish scope, source admission and History.

use std::collections::BTreeMap;

use operation_protocol::{
    owner_schema_json::{descriptor, infallible_owner_schema, owner_schema, WireRole},
    ArtifactSchema, Operation, OperationContract, OperationRef, OwnerSchemaErrorV3,
    PinnedOwnerOperationSchemaV3, DAG_MAX_INPUT_BYTES, DAG_MAX_RESULT_BYTES,
};
use schemars::JsonSchema;
use serde::Serialize;

use crate::document::{CompareEvidence, ParseAnchored, SectionDocument};
use crate::operations::{
    ClassifySourcePage, EvaluateDomBlocks, ParsePdf, PdfParseFailureV1, PrepareEntitySpanInput,
    PrepareEntitySpanInputFailure, PureAcquisitionOperation, SectionHtml, SectionText,
};
use crate::source_version_comparison::CompareSourceVersions;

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

type WireResult<T> = Result<T, AcquisitionPureWireError>;

struct Registration {
    contract: fn() -> OperationContract,
    schema: fn() -> Result<PinnedOwnerOperationSchemaV3, OwnerSchemaErrorV3>,
    validate: fn(&[u8]) -> WireResult<()>,
    execute: fn(&[u8]) -> WireResult<Vec<u8>>,
}

// One list drives contract export, schema generation, preflight and execution.
// Fallible operations run the same domain check during preflight and execution.
const OPERATIONS: &[Registration] = &[
    pure::<ClassifySourcePage>(),
    pure::<EvaluateDomBlocks>(),
    Registration {
        contract: PrepareEntitySpanInput::contract,
        schema: || {
            fallible_schema::<PrepareEntitySpanInput>(
                "acquisition.prepare_entity_span_input_failure",
            )
        },
        validate: |bytes| prepare(bytes).map(drop),
        execute: |bytes| encode_output(&prepare(bytes)?),
    },
    pure::<SectionHtml>(),
    pure::<SectionDocument>(),
    pure::<CompareEvidence>(),
    Registration {
        contract: ParseAnchored::contract,
        schema: || fallible_schema::<ParseAnchored>("acquisition.pdf_parse_failure"),
        validate: |b| anchored(b).map(drop),
        execute: |b| encode_output(&anchored(b)?),
    },
    pure::<SectionText>(),
    Registration {
        contract: ParsePdf::contract,
        schema: || fallible_schema::<ParsePdf>("acquisition.pdf_parse_failure"),
        validate: |bytes| parse_pdf(bytes).map(drop),
        execute: |bytes| encode_output(&parse_pdf(bytes)?),
    },
    Registration {
        validate: |bytes| decode_comparison(bytes).map(drop),
        execute: |bytes| {
            encode_output(&CompareSourceVersions::evaluate(&decode_comparison(bytes)?))
        },
        ..pure::<CompareSourceVersions>()
    },
];

const fn pure<O: PureAcquisitionOperation>() -> Registration
where
    O::Input: JsonSchema,
    O::Output: JsonSchema,
{
    Registration {
        contract: O::contract,
        schema: || infallible_owner_schema::<O>("acquisition.infallible_failure", 1),
        validate: |bytes| decode::<O>(bytes).map(drop),
        execute: |bytes| encode_output(&O::evaluate(&decode::<O>(bytes)?)),
    }
}

fn fallible_schema<O: Operation>(
    id: &'static str,
) -> Result<PinnedOwnerOperationSchemaV3, OwnerSchemaErrorV3>
where
    O::Input: JsonSchema,
    O::Output: JsonSchema,
    O::Failure: JsonSchema,
{
    owner_schema::<O>(descriptor::<O::Failure>(
        &ArtifactSchema {
            id: id.into(),
            revision: 1,
        },
        WireRole::SerializeFailure,
    )?)
}

pub(crate) fn contracts() -> impl Iterator<Item = OperationContract> {
    OPERATIONS.iter().map(|entry| (entry.contract)())
}

fn registration(operation: &OperationRef, payload: &[u8]) -> WireResult<&'static Registration> {
    if payload.len() > DAG_MAX_INPUT_BYTES {
        return Err(AcquisitionPureWireError::InputTooLarge);
    }
    OPERATIONS
        .iter()
        .find(|entry| &(entry.contract)().reference == operation)
        .ok_or(AcquisitionPureWireError::UnknownOperation)
}

pub fn validate_acquisition_pure_input(operation: &OperationRef, payload: &[u8]) -> WireResult<()> {
    (registration(operation, payload)?.validate)(payload)
}

pub fn execute_acquisition_pure(operation: &OperationRef, payload: &[u8]) -> WireResult<Vec<u8>> {
    (registration(operation, payload)?.execute)(payload)
}

fn decode<O: Operation>(payload: &[u8]) -> WireResult<O::Input> {
    serde_json::from_slice(payload).map_err(|_| AcquisitionPureWireError::InvalidInput)
}

fn decode_comparison(payload: &[u8]) -> WireResult<<CompareSourceVersions as Operation>::Input> {
    // This DTO carries nested maps. Reject duplicate keys before decoding them.
    let unique = operation_protocol::decode_unique_schema_json(payload)
        .map_err(|_| AcquisitionPureWireError::InvalidInput)?;
    serde_json::from_value(unique).map_err(|_| AcquisitionPureWireError::InvalidInput)
}

fn anchored(payload: &[u8]) -> WireResult<<ParseAnchored as Operation>::Output> {
    source_pdf::parse_anchored(&decode::<ParseAnchored>(payload)?)
        .map_err(AcquisitionPureWireError::PdfRejected)
}
fn parse_pdf(payload: &[u8]) -> WireResult<<ParsePdf as Operation>::Output> {
    ParsePdf::evaluate(&decode::<ParsePdf>(payload)?).map_err(AcquisitionPureWireError::PdfRejected)
}

fn prepare(payload: &[u8]) -> WireResult<<PrepareEntitySpanInput as Operation>::Output> {
    PrepareEntitySpanInput::evaluate(&decode::<PrepareEntitySpanInput>(payload)?)
        .map_err(AcquisitionPureWireError::PreparationRejected)
}

fn encode_output(output: &impl Serialize) -> Result<Vec<u8>, AcquisitionPureWireError> {
    let bytes = serde_json::to_vec(output).map_err(|_| AcquisitionPureWireError::InvalidOutput)?;
    if bytes.len() > DAG_MAX_RESULT_BYTES {
        return Err(AcquisitionPureWireError::OutputTooLarge);
    }
    Ok(bytes)
}

/// Structural schemas are generated only from this owner's compiled DTOs.
/// They may be installed in a root-owned trusted catalog but never self-issued
/// as an admission credential by an untrusted caller.
pub fn acquisition_owner_schemas(
) -> Result<BTreeMap<OperationRef, PinnedOwnerOperationSchemaV3>, OwnerSchemaErrorV3> {
    OPERATIONS
        .iter()
        .map(|entry| {
            let pinned = (entry.schema)()?;
            Ok((pinned.schema.operation.clone(), pinned))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use operation_protocol::PortId;
    use serde_json::Value;

    #[test]
    fn preflight_and_execution_reject_unknown_revisions_and_oversized_inputs() {
        let oversized = vec![b' '; DAG_MAX_INPUT_BYTES + 1];
        for contract in contracts() {
            let mut reference = contract.reference;
            assert_eq!(
                validate_acquisition_pure_input(&reference, &oversized),
                Err(AcquisitionPureWireError::InputTooLarge)
            );
            assert_eq!(
                execute_acquisition_pure(&reference, &oversized),
                Err(AcquisitionPureWireError::InputTooLarge)
            );
            reference.revision = 0;
            assert_eq!(
                validate_acquisition_pure_input(&reference, b"{}"),
                Err(AcquisitionPureWireError::UnknownOperation)
            );
            assert_eq!(
                execute_acquisition_pure(&reference, b"{}"),
                Err(AcquisitionPureWireError::UnknownOperation)
            );
        }
    }

    #[test]
    fn owner_schemas_are_generated_from_real_input_and_output_dtos() {
        let schemas = acquisition_owner_schemas().unwrap();
        let catalog = crate::operations::acquisition_pure_contracts().unwrap();
        assert_eq!(schemas.len(), OPERATIONS.len());
        for (operation, pinned) in schemas {
            let contract = catalog.contract(&operation).unwrap();
            pinned.validate(contract).unwrap();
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
                && operation != ParseAnchored::contract().reference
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
            id: "test.acquisition".into(),
            revision: 1,
        };
        assert_ne!(
            descriptor::<Original>(&schema, WireRole::DeserializeInput)
                .unwrap()
                .descriptor_bytes,
            descriptor::<Changed>(&schema, WireRole::DeserializeInput)
                .unwrap()
                .descriptor_bytes
        );
    }
}
