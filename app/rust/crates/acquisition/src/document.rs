//! Evidence remains readable independently of page quality or inferred topic.
use crate::operations::PureAcquisitionOperation;
use crate::source_version_comparison::*;
use operation_protocol::{ArtifactSchema, Operation, OperationContract, OperationRef};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use source_pdf::{AnchoredPdfSections, PdfParseFailureV1};
use source_section_contracts::{
    raw_section_chunks, DocumentSectionTypeV1, DocumentSectionV1, DocumentSectionsV1, PdfSnapshotV1,
};
use std::collections::BTreeSet;
use std::convert::Infallible;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    Html,
    Text,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HtmlOrTextSnapshot {
    pub snapshot_ref: String,
    pub format: Format,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DocumentSections {
    pub snapshot_ref: String,
    pub content_hash: String,
    pub document: DocumentSectionsV1,
    pub complete: bool,
}
fn contract(reference: OperationRef, input: ArtifactSchema, output: &str) -> OperationContract {
    let revision = reference.revision;
    OperationContract::pure_single_port(
        reference,
        "acquisition".into(),
        input,
        ArtifactSchema {
            id: output.into(),
            revision,
        },
    )
}

pub struct SectionDocument;
impl Operation for SectionDocument {
    type Input = HtmlOrTextSnapshot;
    type Output = DocumentSections;
    type Failure = Infallible;
    fn contract() -> OperationContract {
        contract(
            OperationRef {
                id: "acquisition.document.section".into(),
                revision: 1,
            },
            ArtifactSchema {
                id: "acquisition.html_or_text".into(),
                revision: 1,
            },
            "acquisition.document_sections",
        )
    }
}
impl PureAcquisitionOperation for SectionDocument {
    fn evaluate(input: &Self::Input) -> Self::Output {
        let mut result = DocumentSections {
            snapshot_ref: input.snapshot_ref.clone(),
            content_hash: primitives::hash::blake3_hex(input.content.as_bytes()),
            document: DocumentSectionsV1 { sections: vec![] },
            complete: !input.snapshot_ref.trim().is_empty(),
        };
        let mut push = |heading: &str, level: usize, text: &str| {
            for chunk in raw_section_chunks(text) {
                let i = result.document.sections.len();
                if i >= 1024 {
                    result.complete = false;
                    return;
                }
                result.document.sections.push(DocumentSectionV1 {
                    heading_path: heading.into(),
                    heading_level: level,
                    section_order: i,
                    section_type: DocumentSectionTypeV1::Other,
                    content_md: chunk.into(),
                    content_hash: primitives::hash::content_hash_v1(chunk),
                });
            }
        };
        match input.format {
            Format::Text => push("", 0, &input.content),
            Format::Html => {
                let doc = scraper::Html::parse_document(&input.content);
                let mut heading = String::new();
                let mut level = 0;
                let mut block = String::new();
                // Visit text nodes once, including footers, table captions, headers, cells
                // and nested exceptions. No preclassification of what a visitor may need.
                for edge in doc.tree.root().traverse() {
                    use ego_tree::iter::Edge;
                    let (node, open) = match edge {
                        Edge::Open(n) => (n, true),
                        Edge::Close(n) => (n, false),
                    };
                    if let Some(t) = node.value().as_text() {
                        if open
                            && !node.ancestors().any(|a| {
                                a.value().as_element().is_some_and(|e| {
                                    matches!(e.name(), "script" | "style" | "template" | "head")
                                })
                            })
                        {
                            block.push_str(t)
                        }
                        continue;
                    }
                    let Some(e) = node.value().as_element() else {
                        continue;
                    };
                    match e.name() {
                        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                            if open {
                                if !block.trim().is_empty() {
                                    push(&heading, level, &block)
                                }
                                block.clear();
                            } else {
                                heading = block.trim().chars().take(256).collect();
                                level = e.name().as_bytes()[1] as usize - 48;
                                if !block.trim().is_empty() {
                                    push(&heading, level, &block)
                                }
                                block.clear();
                            }
                        }
                        "td" | "th" if !open => block.push('\t'),
                        "tr" | "caption" | "p" | "div" | "li" | "br" | "aside" | "footer"
                            if !open =>
                        {
                            block.push('\n')
                        }
                        _ => (),
                    }
                }
                if !block.trim().is_empty() {
                    push(&heading, level, &block)
                }
            }
        }
        result.complete &= !result.document.sections.is_empty();
        result
    }
}

pub struct ParseAnchored;
impl Operation for ParseAnchored {
    type Input = PdfSnapshotV1;
    type Output = AnchoredPdfSections;
    type Failure = PdfParseFailureV1;
    fn contract() -> OperationContract {
        contract(
            OperationRef {
                id: "acquisition.pdf.parse".into(),
                revision: 2,
            },
            source_section_contracts::pdf_snapshot_schema(),
            "acquisition.anchored_pdf",
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EvidenceLink {
    pub claim_key: String,
    pub snapshot_ref: String,
    pub section_order: usize,
    pub content_hash: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VersionedSourcePair {
    pub versions: SourceVersionComparisonInputV1,
    pub dependencies: Vec<EvidenceLink>,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceChangeAssessment {
    pub comparison: SourceVersionComparisonResultV1,
    pub revisit: BTreeSet<String>,
    pub dependencies_valid: bool,
}
pub struct CompareEvidence;
impl Operation for CompareEvidence {
    type Input = VersionedSourcePair;
    type Output = SourceChangeAssessment;
    type Failure = Infallible;
    fn contract() -> OperationContract {
        contract(
            OperationRef {
                id: "evidence.source_versions.compare".into(),
                revision: 2,
            },
            ArtifactSchema {
                id: "evidence.versioned_source_pair".into(),
                revision: 2,
            },
            "evidence.change_assessment",
        )
    }
}
impl PureAcquisitionOperation for CompareEvidence {
    fn evaluate(input: &Self::Input) -> Self::Output {
        let comparison = CompareSourceVersions::evaluate(&input.versions);
        let old = &input.versions.previous;
        let mut revisit = BTreeSet::new();
        let mut dependencies_valid = true;
        for link in &input.dependencies {
            let valid = !link.claim_key.trim().is_empty()
                && link.snapshot_ref == old.snapshot_ref
                && old.document.sections.iter().any(|s| {
                    s.section_order == link.section_order && s.content_hash == link.content_hash
                });
            dependencies_valid &= valid;
            let affected = match &comparison {
                SourceVersionComparisonResultV1::Compared {
                    section_comparison_complete: true,
                    differences,
                    observation_freshness: SuppliedObservationFreshnessV1::Fresh,
                    ..
                } => differences
                    .iter()
                    .any(|d| d.section_order == link.section_order),
                _ => true,
            };
            if affected || !valid {
                revisit.insert(link.claim_key.clone());
            }
        }
        SourceChangeAssessment {
            comparison,
            revisit,
            dependencies_valid,
        }
    }
}
#[test]
fn footer_qualifiers_and_table_headers_survive() {
    let result=SectionDocument::evaluate(&HtmlOrTextSnapshot{snapshot_ref:"rev".into(),format:Format::Html,content:"<h2>Parts</h2><table><tr><th>Mass (kg)</th></tr><tr><td>12</td></tr></table><footer>Except model E</footer><script>noise</script>".into()});
    let text = &result.document.sections[1].content_md;
    assert!(
        result.complete
            && text.contains("Mass (kg)")
            && text.contains("12")
            && text.contains("Except model E")
            && !text.contains("noise")
    );
}
#[test]
fn blank_page_is_not_deleted_or_filled() {
    let src = source_pdf::pdf_snapshot_v1(
        include_bytes!("../tests/fixtures/blank_second_page.pdf").to_vec(),
    );
    let parsed = source_pdf::parse_anchored(&src).unwrap();
    assert!(!parsed.complete);
    assert_eq!(parsed.unavailable_pages, [2]);
    let anchor = &parsed.anchors[0];
    assert_eq!(anchor.page, 1);
    assert_eq!(
        anchor.byte_end - anchor.byte_start,
        parsed.document.sections[0].content_md.len()
    );
}
