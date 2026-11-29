//! Pure acquisition decisions, registered by their own domain owner.
//!
//! These operations are *not* crawler transports, Temporal Activities, SQL
//! journals or permission to fetch remote pages. They expose exact typed
//! inputs and outputs for a future acquisition-owner one-step adapter.

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;

use operation_protocol::{
    ArtifactSchema, ContractCatalog, IdempotencyPolicy, Operation, OperationContract, OperationId,
    OperationOwnerId, OperationRef, PlanError, PortId,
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

fn artifact_v1(id: &str) -> ArtifactSchema {
    ArtifactSchema {
        id: id.into(),
        revision: 1,
    }
}

fn pure_contract(id: &str, input_type: &str, output: ArtifactSchema) -> OperationContract {
    OperationContract {
        reference: OperationRef {
            id: OperationId::from(id),
            revision: 1,
        },
        owner: OperationOwnerId::from("acquisition"),
        inputs: BTreeMap::from([(PortId::from("input"), artifact_v1(input_type))]),
        outputs: BTreeMap::from([(PortId::from("output"), output)]),
        invalidates: BTreeSet::new(),
        effects: BTreeSet::new(),
        idempotency: IdempotencyPolicy::Pure,
    }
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

/// A captured HTML document. Fetching and authenticating the source is a
/// separate owner responsibility.
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HtmlSnapshotV1 {
    pub url: String,
    pub html: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DocumentSectionV1 {
    pub heading_path: String,
    pub heading_level: usize,
    pub section_order: usize,
    pub section_type: DocumentSectionTypeV1,
    pub content_md: String,
    pub content_hash: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DocumentSectionTypeV1 {
    Fees,
    Documents,
    Timelines,
    WhereToApply,
    Appointment,
    Eligibility,
    Steps,
    Other,
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DocumentSectionsV1 {
    pub sections: Vec<DocumentSectionV1>,
}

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
            artifact_v1("evidence.html_snapshot"),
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
                section_type: match section.section_type.as_str() {
                    "fees" => DocumentSectionTypeV1::Fees,
                    "documents" => DocumentSectionTypeV1::Documents,
                    "timelines" => DocumentSectionTypeV1::Timelines,
                    "where_to_apply" => DocumentSectionTypeV1::WhereToApply,
                    "appointment" => DocumentSectionTypeV1::Appointment,
                    "eligibility" => DocumentSectionTypeV1::Eligibility,
                    "steps" => DocumentSectionTypeV1::Steps,
                    "other" => DocumentSectionTypeV1::Other,
                    _ => unreachable!("HTML extractor emitted an unknown section type"),
                },
                content_md: section.content_md,
                content_hash: section.content_hash,
            })
            .collect();
        DocumentSectionsV1 { sections }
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
    Ok(catalog)
}

// JSON encoding/decoding tests belong to a named wire-boundary module, not
// this pure owner implementation (enforced by check_json_boundary_policy).
#[cfg(test)]
#[path = "operations_json.rs"]
mod tests;
