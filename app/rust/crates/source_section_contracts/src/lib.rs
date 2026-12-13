//! Shared source-section artifact contract.
pub mod raw_source_registration;

/// Explicit caller-selected Office package type; not an authority or MIME claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OfficeFormatV1 {
    Docx,
    Xlsx,
}

impl OfficeFormatV1 {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Docx => "docx",
            Self::Xlsx => "xlsx",
        }
    }
}

use operation_protocol::ArtifactSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct EntitySpanInput {
    pub section_id: String,
    pub raw_text: String,
}

pub fn entity_span_input_schema() -> ArtifactSchema {
    ArtifactSchema {
        id: "semantic.entity_span_input".into(),
        revision: 1,
    }
}

/// The existing ACQ-04b input is a shared wire contract, not a parser
/// or a claim that the bytes were independently captured.
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HtmlSnapshotV1 {
    pub url: String,
    pub html: String,
}

/// Caller-supplied PDF bytes are not evidence of acquisition authority.
/// A separate owner must authenticate their provenance before any Truth write.
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PdfSnapshotV1 {
    pub pdf_bytes: Vec<u8>,
    pub content_hash: String,
}

pub fn pdf_snapshot_schema() -> ArtifactSchema {
    ArtifactSchema {
        id: "evidence.pdf_snapshot".into(),
        revision: 1,
    }
}

pub fn html_snapshot_schema() -> ArtifactSchema {
    ArtifactSchema {
        id: "evidence.html_snapshot".into(),
        revision: 1,
    }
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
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

/// Existing storage labels, shared by Acquisition and the PostgreSQL reader.
/// Unknown labels are not normalized into trusted evidence.
impl DocumentSectionTypeV1 {
    pub const fn storage_label(self) -> &'static str {
        match self {
            Self::Fees => "fees",
            Self::Documents => "documents",
            Self::Timelines => "timelines",
            Self::WhereToApply => "where_to_apply",
            Self::Appointment => "appointment",
            Self::Eligibility => "eligibility",
            Self::Steps => "steps",
            Self::Other => "other",
        }
    }

    pub fn from_storage_label(label: &str) -> Option<Self> {
        Some(match label {
            "fees" => Self::Fees,
            "documents" => Self::Documents,
            "timelines" => Self::Timelines,
            "where_to_apply" => Self::WhereToApply,
            "appointment" => Self::Appointment,
            "eligibility" => Self::Eligibility,
            "steps" => Self::Steps,
            "other" => Self::Other,
            _ => return None,
        })
    }
}

/// Frozen raw.sections storage segmentation, including exact whitespace.
/// Shared by the actual writer and the independent deterministic matcher.
/// It does not interpret HTML or confer authority on the supplied text.
pub const MAX_RAW_SECTION_BYTES: usize = 8 * 1024;

pub fn raw_section_chunks(text: &str) -> impl Iterator<Item = &str> {
    let mut start = 0;
    let mut empty_pending = text.is_empty();
    std::iter::from_fn(move || {
        if empty_pending {
            empty_pending = false;
            return Some(text);
        }
        if start == text.len() {
            return None;
        }
        let mut end = start.saturating_add(MAX_RAW_SECTION_BYTES).min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        if end < text.len() {
            if let Some((offset, separator)) = text[start..end]
                .char_indices()
                .rev()
                .find(|(offset, ch)| *offset >= MAX_RAW_SECTION_BYTES / 2 && ch.is_whitespace())
            {
                end = start + offset + separator.len_utf8();
            }
        }
        let chunk = &text[start..end];
        start = end;
        Some(chunk)
    })
}
