//! Extract schedule, closure and appointment signals from source sections.
use primitives::lexical::LexicalText;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct OperationalExtractionInput {
    pub section_id: String,
    pub raw_text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct OperationalEntity {
    pub entity_kind: String,
    pub value: String,
    pub confidence: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct OperationalExtractionOutput {
    pub entities: Vec<OperationalEntity>,
}

pub fn execute(input: &OperationalExtractionInput) -> OperationalExtractionOutput {
    let text = LexicalText::new(&input.raw_text);
    let mut entities = Vec::new();

    if text.has_prefix("график")
        || text.has("schedule")
        || text.has("service hours")
        || text.has("opening hours")
        || text.has("business hours")
        || text.has("время работы")
    {
        entities.push(OperationalEntity {
            entity_kind: "office_schedule".to_string(),
            value: "office_schedule_detected".to_string(),
            confidence: 0.88,
        });
    }
    if text.has_prefix("выходн")
        || text.has("holiday")
        || text.has("holidays")
        || text.has("closed")
    {
        entities.push(OperationalEntity {
            entity_kind: "closure_notice".to_string(),
            value: "closure_detected".to_string(),
            confidence: 0.86,
        });
    }
    if text.has("запись")
        || text.has("appointment")
        || text.has("appointments")
        || text.has("slot")
        || text.has("slots")
    {
        entities.push(OperationalEntity {
            entity_kind: "appointment_rule".to_string(),
            value: "appointment_detected".to_string(),
            confidence: 0.83,
        });
    }

    OperationalExtractionOutput { entities }
}
