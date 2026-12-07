//! Extract editorial questions, pain points and audience profiles.
use primitives::lexical::LexicalText;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct EditorialExtractionInput {
    pub section_id: String,
    pub raw_text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct EditorialTopic {
    pub topic_type: String,
    pub topic_key_candidate: String,
    pub confidence: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct EditorialExtractionOutput {
    pub topics: Vec<EditorialTopic>,
}

fn to_key(s: &str) -> String {
    s.trim()
        .to_lowercase()
        .replace('ё', "е")
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
        .collect::<String>()
}

pub fn execute(input: &EditorialExtractionInput) -> EditorialExtractionOutput {
    let text = LexicalText::new(&input.raw_text);
    let mut topics = Vec::new();

    if text.has("как")
        || text.has("почему")
        || text.has("что делать")
        || text.has("how")
        || text.has("why")
    {
        topics.push(EditorialTopic {
            topic_type: "faq_topic".to_string(),
            topic_key_candidate: to_key("faq_user_question"),
            confidence: 0.82,
        });
    }
    if text.has_prefix("ошибк")
        || text.has_prefix("отказ")
        || text.has_prefix("проблем")
        || text.has("problem")
        || text.has("problems")
        || text.has("error")
        || text.has("errors")
    {
        topics.push(EditorialTopic {
            topic_type: "pain_point".to_string(),
            topic_key_candidate: to_key(
                if ["виза", "визе", "визу", "визы", "visa"]
                    .iter()
                    .any(|word| text.has(word))
                {
                    "visa_refusal_pain_point"
                } else {
                    "user_problem_pain_point"
                },
            ),
            confidence: 0.86,
        });
    }
    if text.has("ип") || text.has("self-employed") || text.has_prefix("самозанят") {
        topics.push(EditorialTopic {
            topic_type: "profile_topic".to_string(),
            topic_key_candidate: to_key("self_employed_guidance"),
            confidence: 0.84,
        });
    }

    EditorialExtractionOutput { topics }
}
