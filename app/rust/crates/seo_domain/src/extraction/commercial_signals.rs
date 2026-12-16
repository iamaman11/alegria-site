//! Pure commercial signal extraction, independent from SEO signal policy.
//!
//! Source loading, consent and section gates belong to a separate owner.
//! This deterministic algorithm reproduces the commercial half of EX-07.

use primitives::lexical::LexicalText;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CommercialSignalInput {
    pub section_id: String,
    pub raw_text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CommercialSignal {
    pub signal_type: String,
    pub value: String,
    pub confidence: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CommercialSignalOutput {
    pub signals: Vec<CommercialSignal>,
}

/// Lexical commercial detection only; no sale, pricing decision or effect.
pub fn execute(input: &CommercialSignalInput) -> CommercialSignalOutput {
    let text = LexicalText::new(&input.raw_text);
    let mut signals = Vec::new();
    if text.has_prefix("консультац")
        || text.has("под ключ")
        || text.has("заказать")
        || text.has("service")
        || text.has("services")
    {
        signals.push(CommercialSignal {
            signal_type: "service_offer".to_owned(),
            value: "service_offer_detected".to_owned(),
            confidence: 0.84,
        });
    }
    if text.has("стоимость услуги")
        || text.has("our fee")
        || text.has("price")
        || text.has("prices")
        || text.has("цена")
        || text.has("цены")
    {
        signals.push(CommercialSignal {
            signal_type: "commercial_price".to_owned(),
            value: "commercial_price_detected".to_owned(),
            confidence: 0.81,
        });
    }
    CommercialSignalOutput { signals }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offer_and_price_are_separate_signals() {
        let result = execute(&CommercialSignalInput {
            section_id: "s1".to_owned(),
            raw_text: "Услуги под ключ, стоимость услуги и консультация".to_owned(),
        });
        assert_eq!(result.signals.len(), 2);
        assert_eq!(result.signals[0].signal_type, "service_offer");
        assert_eq!(result.signals[0].confidence, 0.84);
        assert_eq!(result.signals[1].signal_type, "commercial_price");
        assert_eq!(result.signals[1].confidence, 0.81);
    }

    #[test]
    fn russian_price_label_is_distinct_from_a_consular_fee() {
        for (raw, expected) in [
            ("Цена 12 990,50 ₽", 1),
            ("Консульский сбор 80 EUR", 0),
            ("Оценка стола", 0),
        ] {
            let result = execute(&CommercialSignalInput {
                section_id: "alder".into(),
                raw_text: raw.into(),
            });
            assert_eq!(result.signals.len(), expected);
        }
    }

    #[test]
    fn no_commercial_signal_in_keyword_context() {
        let result = execute(&CommercialSignalInput {
            section_id: "s2".to_owned(),
            raw_text: "SEO ranking, SERP, keyword, priceless microservice".to_owned(),
        });
        assert!(result.signals.is_empty());
    }
}
