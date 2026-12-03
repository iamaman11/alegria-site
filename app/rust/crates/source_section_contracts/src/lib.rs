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
