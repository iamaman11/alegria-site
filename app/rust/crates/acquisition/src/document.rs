//! Evidence remains readable independently of page quality or inferred topic.
mod changes;
pub use changes::FragmentChange;
mod table;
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
pub use table::TableCell;

/// Literal, untrusted DOM href. The parser does not resolve or fetch it.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DocumentLink {
    pub href: String,
    pub byte_start: usize,
    pub byte_end: usize,
}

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
    /// UTF-8 start of each section in concatenated extracted text.
    #[serde(default)]
    pub section_offsets: Vec<usize>,
    #[serde(default)]
    pub cells: Vec<TableCell>,
    #[serde(default)]
    pub links: Vec<DocumentLink>,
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
            section_offsets: vec![],
            cells: vec![],
            links: vec![],
            complete: !input.snapshot_ref.trim().is_empty(),
        };
        let mut push = |heading: &str, level: usize, text: &str, mut offset: usize| {
            for chunk in raw_section_chunks(text) {
                let i = result.document.sections.len();
                if i >= 1024 {
                    result.complete = false;
                    return;
                }
                result.section_offsets.push(offset);
                offset += chunk.len();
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
            Format::Text => push("", 0, &input.content, 0),
            Format::Html => {
                let doc = scraper::Html::parse_document(&input.content);
                let mut links_complete = true;
                let mut href_bytes = 0;
                let mut link = None;
                let mut grid = table::Grid::default();
                let mut offset = 0;
                let mut ignored_depth = 0usize;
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
                        if open && ignored_depth == 0 {
                            block.push_str(t);
                        }
                        continue;
                    }
                    let Some(e) = node.value().as_element() else {
                        continue;
                    };
                    if matches!(e.name(), "script" | "style" | "template" | "head") {
                        if open {
                            ignored_depth += 1;
                        } else {
                            ignored_depth -= 1;
                        }
                        continue;
                    }
                    if ignored_depth != 0 {
                        continue;
                    }
                    grid.observe(e, open, offset + block.len());
                    match e.name() {
                        "a" if open => {
                            if let Some(href) = e.attr("href") {
                                href_bytes += href.len();
                                if href_bytes <= 32768 && result.links.len() < 512 {
                                    link = Some((href.to_owned(), offset + block.len()));
                                } else {
                                    links_complete = false;
                                }
                            }
                        }
                        "a" => {
                            if let Some((href, byte_start)) = link.take() {
                                result.links.push(DocumentLink {
                                    href,
                                    byte_start,
                                    byte_end: offset + block.len(),
                                });
                            }
                        }
                        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" if !grid.in_table() => {
                            if open {
                                if !block.trim().is_empty() || block.contains('\t') {
                                    push(&heading, level, &block, offset);
                                    offset += block.len();
                                }
                                block.clear();
                            } else {
                                heading = block.trim().chars().take(256).collect();
                                level = e.name().as_bytes()[1] as usize - 48;
                                if !block.trim().is_empty() || block.contains('\t') {
                                    push(&heading, level, &block, offset);
                                    offset += block.len();
                                }
                                block.clear();
                            }
                        }
                        "p" if !grid.in_table() => {
                            if !open {
                                block.push('\n');
                            }
                            if !block.trim().is_empty() || block.contains('\t') {
                                push(&heading, level, &block, offset);
                                offset += block.len();
                            }
                            block.clear();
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
                if !block.trim().is_empty() || block.contains('\t') {
                    push(&heading, level, &block, offset);
                    offset += block.len();
                }
                result.complete &= !grid.partial;
                let emitted = result
                    .document
                    .sections
                    .last()
                    .zip(result.section_offsets.last())
                    .map_or(0, |(s, at)| at + s.content_md.len());
                result.cells = grid
                    .cells
                    .into_iter()
                    .filter(|c| c.byte_end <= emitted)
                    .collect();
                result
                    .links
                    .retain(|l| l.byte_start <= l.byte_end && l.byte_end <= emitted);
                result.complete &= emitted == offset && links_complete;
            }
        }
        result.complete &= result
            .document
            .sections
            .iter()
            .any(|s| !s.content_md.trim().is_empty());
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
    /// Positions address the previous/current snapshot references in comparison.
    /// None means that a reliable movement/deletion classification is unavailable.
    #[serde(default)]
    pub changes: Option<Vec<FragmentChange>>,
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
        let comparison = compare_sections(&input.versions, 1024);
        let changes = changes::classify(&input.versions, &comparison);
        let affected: Option<BTreeSet<usize>> = changes.as_ref().map(|all| {
            all.iter()
                .filter_map(|change| match change {
                    FragmentChange::Removed { previous } => Some(*previous),
                    FragmentChange::Changed { position } => Some(*position),
                    _ => None,
                })
                .collect()
        });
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
            if !valid
                || affected
                    .as_ref()
                    .is_none_or(|set| set.contains(&link.section_order))
            {
                revisit.insert(link.claim_key.clone());
            }
        }
        SourceChangeAssessment {
            comparison,
            changes,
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
    assert_eq!(
        parsed.page_failures,
        [PdfParseFailureV1::EmptyPage { page: 2 }]
    );
    let anchor = &parsed.anchors[0];
    assert_eq!(anchor.page, 1);
    assert_eq!(
        anchor.byte_end - anchor.byte_start,
        parsed.document.sections[0].content_md.len()
    );
}

#[test]
fn explicit_headers_spans_multibyte_units_and_caveats_are_addressable() {
    let parse = |s: &str| {
        SectionDocument::evaluate(&HtmlOrTextSnapshot {
            snapshot_ref: "rev".into(),
            format: Format::Html,
            content: s.into(),
        })
    };
    let r=parse("<h2>Серия Д</h2><p>До <a href='/dates'>2029</a></p><table><tr><th rowspan='2'>Тип</th><th colspan='2'>Масса</th></tr><tr><th scope='col' id='a'>Нетто (кг)</th><th>Брутто (г)</th></tr><tr><td>A</td><td headers='a'>12</td><td>13200</td></tr></table><aside>Кроме Д2</aside>");
    assert!(r.complete);
    let text: String = r
        .document
        .sections
        .iter()
        .map(|s| s.content_md.as_str())
        .collect();
    let slice = |n: usize| &text[r.cells[n].byte_start..r.cells[n].byte_end];
    let link = &r.links[0];
    assert_eq!(link.href, "/dates");
    assert_eq!(&text[link.byte_start..link.byte_end], "2029");
    assert_eq!(slice(2), "Нетто (кг)");
    assert_eq!(slice(5), "12");
    assert_eq!(r.cells[2].column, 1);
    assert_eq!(r.cells[5].column, 1);
    assert_eq!(r.cells[5].headers, r.cells[2].id);
    assert!(text.contains("Кроме Д2"));
    for (i, s) in r.document.sections.iter().enumerate() {
        assert!(text[r.section_offsets[i]..].starts_with(&s.content_md));
    }
    let partial = parse("<table><td rowspan='0'>Важное исключение</td></table>");
    assert!(
        !partial.complete
            && partial.document.sections[0]
                .content_md
                .contains("исключение")
    );
}

#[test]
fn explicit_pdf_header_and_origin_are_tied_to_exact_extracted_bytes() {
    let mut doc =
        lopdf::Document::load_mem(include_bytes!("../tests/fixtures/two_text_pages.pdf")).unwrap();
    let page = doc.get_pages()[&1];
    doc.change_page_content(
        page,
        b"/TH BMC BT /F1 12 Tf 72 720 Td (Mass kg) Tj ET EMC BT /F1 12 Tf 72 700 Td (12) Tj ET"
            .to_vec(),
    )
    .unwrap();
    let mut bytes = vec![];
    doc.save_to(&mut bytes).unwrap();
    let result = source_pdf::parse_anchored(&source_pdf::pdf_snapshot_v1(bytes)).unwrap();
    let header = &result.regions[0];
    assert!(header.marked_table_header);
    assert_eq!(
        (header.page, header.origin_x, header.origin_y),
        (1, 72., 720.)
    );
    assert_eq!(
        &result.document.sections[0].content_md[header.byte_start..header.byte_end],
        "Mass kg"
    );
    assert!(!result.regions[1].marked_table_header);
    assert_eq!(result.regions[1].origin_y, 700.);
}
