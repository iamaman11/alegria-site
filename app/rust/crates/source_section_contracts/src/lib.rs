//! Shared source-section artifact contract.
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
