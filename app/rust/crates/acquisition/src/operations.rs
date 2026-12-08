//! Pure acquisition decisions, registered by their own domain owner.
//!
//! These operations are *not* crawler transports, Temporal Activities, SQL
//! journals or permission to fetch remote pages. They expose exact typed
//! inputs and outputs for a future acquisition-owner one-step adapter.

use std::collections::BTreeMap;
use std::convert::Infallible;

use operation_protocol::{
    ArtifactSchema, ContractCatalog, Operation, OperationContract, OperationId, OperationOwnerId,
    OperationRef, PlanError, PortId,
};
use serde::{Deserialize, Serialize};

use crate::source_relevance::{
    self, BlockRole, DomBlockInput, DomBlockRelevanceOutput, PageUtilityClassifierInput,
    PageUtilityClassifierOutput,
};

/// Versioned, strict external wire boundary. The existing V1/Temporal DTOs in
/// `source_relevance` intentionally remain permissive for historical replay.
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClassifySourcePageInput {
    pub url: String,
    pub title: String,
    pub raw_text: String,
}

impl From<&ClassifySourcePageInput> for PageUtilityClassifierInput {
    fn from(input: &ClassifySourcePageInput) -> Self {
        Self {
            url: input.url.clone(),
            title: input.title.clone(),
            raw_text: input.raw_text.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DomBlockRelevanceInput {
    pub blocks: Vec<StrictDomBlockInput>,
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StrictDomBlockInput {
    pub dom_block_id: String,
    pub block_role: BlockRole,
    pub text: String,
}

impl From<&StrictDomBlockInput> for DomBlockInput {
    fn from(input: &StrictDomBlockInput) -> Self {
        Self {
            dom_block_id: input.dom_block_id.clone(),
            block_role: input.block_role.clone(),
            text: input.text.clone(),
        }
    }
}

/// Existing pure decision functions stay in acquisition. An owner adapter can
/// register them without granting acquisition network or persistence access.
pub trait PureAcquisitionOperation: Operation<Failure = Infallible> {
    fn evaluate(input: &Self::Input) -> Self::Output;
}

pub(crate) fn artifact_v1(id: &str) -> ArtifactSchema {
    ArtifactSchema {
        id: id.into(),
        revision: 1,
    }
}

pub(crate) fn pure_contract(
    id: &str,
    input_type: &str,
    output: ArtifactSchema,
) -> OperationContract {
    OperationContract::pure_single_port(
        OperationRef {
            id: OperationId::from(id),
            revision: 1,
        },
        OperationOwnerId::from("acquisition"),
        artifact_v1(input_type),
        output,
    )
}

/// ACQ-01: one explicit page classification, independent of source download.
pub struct ClassifySourcePage;

impl Operation for ClassifySourcePage {
    type Input = ClassifySourcePageInput;
    type Output = PageUtilityClassifierOutput;
    type Failure = Infallible;

    fn contract() -> OperationContract {
        pure_contract(
            "acquisition.classify_source_page",
            "acquisition.page_utility_classifier_input",
            artifact_v1("acquisition.page_utility_classifier_output"),
        )
    }
}

impl PureAcquisitionOperation for ClassifySourcePage {
    fn evaluate(input: &Self::Input) -> Self::Output {
        source_relevance::classify_page(&input.into())
    }
}

/// ACQ-02: independent *raw* block relevance with the same scoring rule used
/// by the crawler. This is not an extraction authorization. The legacy
/// extraction_prelude applies the ACQ-01 page-level structural-extraction
/// gate *after* block scoring; a composed DAG must enforce the same gate
/// before consuming any positive block score for extraction.
pub struct EvaluateDomBlocks;

impl Operation for EvaluateDomBlocks {
    type Input = DomBlockRelevanceInput;
    type Output = DomBlockRelevanceOutput;
    type Failure = Infallible;

    fn contract() -> OperationContract {
        pure_contract(
            "acquisition.evaluate_dom_blocks",
            "acquisition.dom_block_relevance_input",
            artifact_v1("acquisition.dom_block_relevance_output"),
        )
    }
}

impl PureAcquisitionOperation for EvaluateDomBlocks {
    fn evaluate(input: &Self::Input) -> Self::Output {
        source_relevance::score_dom_blocks(
            &input
                .blocks
                .iter()
                .map(DomBlockInput::from)
                .collect::<Vec<_>>(),
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PrepareEntitySpanRequest {
    pub page: ClassifySourcePageInput,
    pub block: StrictDomBlockInput,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PrepareEntitySpanInputFailure {
    InvalidBlockId,
    BlankRawText,
    PageDisallowsExtraction,
    BlockDisallowsExtraction,
}

impl std::fmt::Display for PrepareEntitySpanInputFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", self)
    }
}
impl std::error::Error for PrepareEntitySpanInputFailure {}

pub struct PrepareEntitySpanInput;

impl Operation for PrepareEntitySpanInput {
    type Input = PrepareEntitySpanRequest;
    type Output = source_section_contracts::EntitySpanInput;
    type Failure = PrepareEntitySpanInputFailure;

    fn contract() -> OperationContract {
        pure_contract(
            "acquisition.prepare_entity_span_input",
            "acquisition.prepare_entity_span_input",
            source_section_contracts::entity_span_input_schema(),
        )
    }
}

impl PrepareEntitySpanInput {
    pub fn evaluate(
        input: &PrepareEntitySpanRequest,
    ) -> Result<source_section_contracts::EntitySpanInput, PrepareEntitySpanInputFailure> {
        let block = &input.block;
        if block.dom_block_id.trim().is_empty() || block.dom_block_id.trim() != block.dom_block_id {
            return Err(PrepareEntitySpanInputFailure::InvalidBlockId);
        }
        if block.text.trim().is_empty() {
            return Err(PrepareEntitySpanInputFailure::BlankRawText);
        }
        if !source_relevance::classify_page(&(&input.page).into()).allow_structural_extraction {
            return Err(PrepareEntitySpanInputFailure::PageDisallowsExtraction);
        }
        let relevance = source_relevance::score_dom_blocks(&[block.into()]);
        if !relevance
            .blocks
            .first()
            .is_some_and(|block| block.allow_extraction)
        {
            return Err(PrepareEntitySpanInputFailure::BlockDisallowsExtraction);
        }
        Ok(source_section_contracts::EntitySpanInput {
            section_id: block.dom_block_id.clone(),
            raw_text: block.text.clone(),
        })
    }
}

// Preserve the existing public name, wire schema and operation fingerprint.
pub use source_section_contracts::HtmlSnapshotV1;

pub use source_section_contracts::{DocumentSectionTypeV1, DocumentSectionV1, DocumentSectionsV1};

pub struct SectionHtml;

impl Operation for SectionHtml {
    type Input = HtmlSnapshotV1;
    type Output = DocumentSectionsV1;
    type Failure = Infallible;

    fn contract() -> OperationContract {
        let mut contract = pure_contract(
            "acquisition.html.section",
            "evidence.html_snapshot",
            artifact_v1("acquisition.document_sections"),
        );
        contract.inputs = BTreeMap::from([(
            PortId::from("source"),
            source_section_contracts::html_snapshot_schema(),
        )]);
        contract.outputs = BTreeMap::from([(
            PortId::from("sections"),
            artifact_v1("acquisition.document_sections"),
        )]);
        contract
    }
}

impl PureAcquisitionOperation for SectionHtml {
    fn evaluate(input: &Self::Input) -> Self::Output {
        let sections = crate::html_sections::extract_sections_typed(&input.html, &input.url)
            .into_iter()
            .map(|section| DocumentSectionV1 {
                heading_path: section.heading_path,
                heading_level: section.heading_level,
                section_order: section.section_order,
                section_type: DocumentSectionTypeV1::from_storage_label(&section.section_type)
                    .expect("HTML extractor emitted an unknown section type"),
                content_md: section.content_md,
                content_hash: section.content_hash,
            })
            .collect();
        DocumentSectionsV1 { sections }
    }
}

/// Supplied plain text, not an independently captured or trusted source.
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TextSnapshotV1 {
    pub text: String,
}

pub struct SectionText;

impl Operation for SectionText {
    type Input = TextSnapshotV1;
    type Output = DocumentSectionsV1;
    type Failure = Infallible;

    fn contract() -> OperationContract {
        let mut contract = pure_contract(
            "acquisition.text.section",
            "evidence.text_snapshot",
            artifact_v1("acquisition.document_sections"),
        );
        contract.inputs = BTreeMap::from([(
            PortId::from("source"),
            artifact_v1("evidence.text_snapshot"),
        )]);
        contract.outputs = BTreeMap::from([(
            PortId::from("sections"),
            artifact_v1("acquisition.document_sections"),
        )]);
        contract
    }
}

impl PureAcquisitionOperation for SectionText {
    fn evaluate(input: &Self::Input) -> Self::Output {
        let sections = source_section_contracts::raw_section_chunks(&input.text)
            .filter(|chunk| !chunk.is_empty())
            .enumerate()
            .map(|(section_order, chunk)| DocumentSectionV1 {
                heading_path: String::new(),
                heading_level: 0,
                section_order,
                section_type: DocumentSectionTypeV1::Other,
                content_md: chunk.to_owned(),
                content_hash: primitives::hash::content_hash_v1(chunk),
            })
            .collect();
        DocumentSectionsV1 { sections }
    }
}

#[cfg(test)]
mod text_section_tests {
    use super::*;

    #[test]
    fn text_sections_preserve_every_byte_and_utf8_boundary() {
        let text = format!("  Вопрос клиента\r\n{}\n\t", "ą🙂".repeat(3000));
        let result = SectionText::evaluate(&TextSnapshotV1 { text: text.clone() });
        assert!(result.sections.len() > 1);
        let mut reconstructed = String::new();
        for (index, section) in result.sections.iter().enumerate() {
            assert_eq!(section.section_order, index);
            assert_eq!(section.section_type, DocumentSectionTypeV1::Other);
            assert!(section.heading_path.is_empty());
            assert_eq!(section.heading_level, 0);
            assert!(section.content_md.len() <= source_section_contracts::MAX_RAW_SECTION_BYTES);
            assert_eq!(
                section.content_hash,
                primitives::hash::content_hash_v1(&section.content_md)
            );
            reconstructed.push_str(&section.content_md);
        }
        assert_eq!(reconstructed, text);
        assert!(SectionText::evaluate(&TextSnapshotV1 {
            text: String::new()
        })
        .sections
        .is_empty());
    }
}

pub use crate::pdf_parser::PdfParseFailureV1;
pub use source_section_contracts::PdfSnapshotV1;

pub struct ParsePdf;

impl Operation for ParsePdf {
    type Input = PdfSnapshotV1;
    type Output = DocumentSectionsV1;
    type Failure = PdfParseFailureV1;

    fn contract() -> OperationContract {
        let mut contract = pure_contract(
            "acquisition.pdf.parse",
            "evidence.pdf_snapshot",
            artifact_v1("acquisition.document_sections"),
        );
        contract.inputs = BTreeMap::from([(
            PortId::from("source"),
            source_section_contracts::pdf_snapshot_schema(),
        )]);
        contract.outputs = BTreeMap::from([(
            PortId::from("sections"),
            artifact_v1("acquisition.document_sections"),
        )]);
        contract
    }
}

impl ParsePdf {
    pub fn evaluate(input: &PdfSnapshotV1) -> Result<DocumentSectionsV1, PdfParseFailureV1> {
        crate::pdf_parser::parse_pdf_sections_v1(input)
    }
}

/// An owner-authored list of exact pure contracts, not a runtime admission
/// grant. The independent worker must still be installed and verified before
/// these can be offered as runnable siteArchitect operations.
pub fn acquisition_pure_contracts() -> Result<ContractCatalog, PlanError> {
    let mut catalog = ContractCatalog::default();
    catalog.register::<ClassifySourcePage>()?;
    catalog.register::<EvaluateDomBlocks>()?;
    catalog.register::<PrepareEntitySpanInput>()?;
    catalog.register::<SectionHtml>()?;
    catalog.register::<SectionText>()?;
    catalog.register::<ParsePdf>()?;
    catalog.register::<crate::source_version_comparison::CompareSourceVersions>()?;
    Ok(catalog)
}

// JSON encoding/decoding tests belong to a named wire-boundary module, not
// this pure owner implementation (enforced by check_json_boundary_policy).
#[cfg(test)]
#[path = "operations_json.rs"]
mod tests;
