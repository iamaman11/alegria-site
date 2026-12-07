use std::collections::BTreeSet;
use std::sync::OnceLock;

use primitives::lexical::LexicalText;
use regex::Regex;
use runtime_models::RuleRoleType;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProceduralExtractionInput {
    pub section_id: String,
    pub raw_text: String,
    pub mentions: Vec<seo_domain::extraction::entity_spans::EntityMention>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProceduralRule {
    pub rule_key: String,
    pub role_type: RuleRoleType,
    pub numeric_tokens: Vec<String>,
    pub confidence: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProceduralExtractionOutput {
    pub rules: Vec<ProceduralRule>,
}

fn normalized(s: &str) -> String {
    s.to_lowercase()
        .replace('ё', "е")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// A deliberately narrow candidate extractor, not a proof of applicability.
/// V1 cannot represent conditions, alternatives or negated obligations.
fn ambiguous_section(raw: &str) -> bool {
    let text = LexicalText::new(raw);
    raw.chars()
        .any(|ch| matches!(ch, '?' | '"' | '«' | '»' | '“' | '”'))
        || [
            "not",
            "no",
            "never",
            "if",
            "unless",
            "except",
            "or",
            "optional",
            "may",
            "might",
            "не",
            "нет",
            "без",
            "если",
            "кроме",
            "либо",
            "или",
            "вместо",
            "необязательно",
            "можно",
            "только",
            "when",
            "only",
            "при условии",
        ]
        .iter()
        .any(|marker| text.has(marker))
        || clauses(raw)
            .iter()
            .any(|clause| clause.starts_with("for ") || clause.starts_with("для "))
}

fn clauses(raw: &str) -> Vec<String> {
    static SEPARATOR: OnceLock<Regex> = OnceLock::new();
    SEPARATOR
        .get_or_init(|| Regex::new(r"(?:[.!;]\s+|[.!;]$|\r?\n)").expect("static separator"))
        .split(raw)
        .map(normalized)
        .filter(|clause| !clause.is_empty())
        .collect()
}

fn numeric_candidate(
    input: &ProceduralExtractionInput,
    clauses: &[String],
    kind: &str,
    unit_pattern: &Regex,
    prefixes: &[&str],
) -> Vec<String> {
    let mut values = BTreeSet::new();
    for clause in clauses {
        if let Some(value) = prefixes
            .iter()
            .find_map(|prefix| clause.strip_prefix(*prefix))
        {
            if !unit_pattern.is_match(value) {
                return Vec::new();
            }
            let number = value.split_whitespace().next().unwrap_or_default();
            let valid_number = if kind == "fee" {
                number
                    .replace(',', ".")
                    .parse::<f64>()
                    .is_ok_and(f64::is_finite)
            } else {
                number.parse::<i64>().is_ok()
            };
            if !valid_number {
                return Vec::new();
            }
            values.insert(value);
        }
    }
    // Examine the source independently of the caller's mention list. A
    // missing second mention must not hide a second source amount.
    if values.len() != 1 {
        return Vec::new();
    }
    let value = *values.first().expect("one checked source value");
    input
        .mentions
        .iter()
        .find(|mention| {
            mention.entity_type == kind
                && mention.has_numeric
                && normalized(&mention.raw_text) == value
        })
        .map(|mention| vec![mention.raw_text.clone()])
        .unwrap_or_default()
}

pub fn execute(input: &ProceduralExtractionInput) -> ProceduralExtractionOutput {
    let mut rules = Vec::new();
    if ambiguous_section(&input.raw_text) {
        return ProceduralExtractionOutput { rules };
    }
    let clauses = clauses(&input.raw_text);
    static FEE: OnceLock<Regex> = OnceLock::new();
    static DAYS: OnceLock<Regex> = OnceLock::new();
    let fee_tokens = numeric_candidate(
        input,
        &clauses,
        "fee",
        FEE.get_or_init(|| {
            Regex::new(r"^[0-9]+(?:[.,][0-9]+)? (?:eur|€|евро)$").expect("static fee")
        }),
        &[
            "mandatory visa fee is ",
            "mandatory consular fee is ",
            "must pay consular fee of ",
            "обязательный консульский сбор ",
        ],
    );
    if !fee_tokens.is_empty() {
        rules.push(ProceduralRule {
            rule_key: "consular_fee".to_string(),
            role_type: RuleRoleType::MustPay,
            numeric_tokens: fee_tokens,
            confidence: 0.9,
        });
    }

    let day_tokens = numeric_candidate(
        input,
        &clauses,
        "timeline",
        DAYS.get_or_init(|| {
            Regex::new(r"^[0-9]+ (?:day|days|день|дня|дней|дн)$").expect("static days")
        }),
        &["processing time is ", "processing time ", "срок обработки "],
    );
    if !day_tokens.is_empty() {
        rules.push(ProceduralRule {
            rule_key: "processing_time".to_string(),
            role_type: RuleRoleType::Timeline,
            numeric_tokens: day_tokens,
            confidence: 0.86,
        });
    }

    let has_concept = |aliases: &[&str]| {
        input.mentions.iter().any(|mention| {
            mention.entity_type == "concept"
                && aliases.contains(&normalized(&mention.raw_text).as_str())
        })
    };
    let has_clause = |labels: &[&str]| {
        clauses
            .iter()
            .any(|clause| labels.contains(&clause.as_str()))
    };
    if has_concept(&["паспорт", "passport"])
        && has_clause(&[
            "passport required",
            "passport is required",
            "passport is required for the visa application",
            "must provide passport",
            "паспорт обязателен",
            "необходимо предоставить паспорт",
        ])
    {
        rules.push(ProceduralRule {
            rule_key: "passport_required".to_string(),
            role_type: RuleRoleType::MustProvide,
            numeric_tokens: Vec::new(),
            confidence: 0.84,
        });
    }
    if has_concept(&["страхов", "страховка", "insurance", "medical insurance"])
        && has_clause(&[
            "medical insurance required",
            "medical insurance is required",
            "must provide medical insurance",
            "медицинская страховка обязательна",
        ])
    {
        rules.push(ProceduralRule {
            rule_key: "insurance_required".to_string(),
            role_type: RuleRoleType::MustProvide,
            numeric_tokens: Vec::new(),
            confidence: 0.82,
        });
    }

    ProceduralExtractionOutput { rules }
}

#[cfg(test)]
mod tests {
    use super::*;
    use seo_domain::extraction::entity_spans::EntityMention;

    #[test]
    fn builds_fee_timeline_and_document_rules_from_mentions() {
        let output = execute(&ProceduralExtractionInput {
            section_id: "section-1".to_string(),
            raw_text:
                "Mandatory visa fee is 80 EUR. Processing time is 15 days. Паспорт обязателен."
                    .to_string(),
            mentions: vec![
                EntityMention {
                    raw_text: "80 EUR".to_string(),
                    entity_type: "fee".to_string(),
                    has_numeric: true,
                    is_central: true,
                    confidence: 0.95,
                },
                EntityMention {
                    raw_text: "15 days".to_string(),
                    entity_type: "timeline".to_string(),
                    has_numeric: true,
                    is_central: true,
                    confidence: 0.93,
                },
                EntityMention {
                    raw_text: "паспорт".to_string(),
                    entity_type: "concept".to_string(),
                    has_numeric: false,
                    is_central: true,
                    confidence: 0.82,
                },
            ],
        });
        let keys = output
            .rules
            .iter()
            .map(|rule| rule.rule_key.as_str())
            .collect::<Vec<_>>();
        assert!(keys.contains(&"consular_fee"));
        assert!(keys.contains(&"processing_time"));
        assert!(keys.contains(&"passport_required"));
    }

    #[test]
    fn explicit_fixture_requirements_survive_real_mention_detection() {
        let raw_text = "Passport is required for the visa application. Mandatory consular fee is 80 EUR. Processing time is 15 days.";
        let mentions = seo_domain::extraction::entity_spans::execute(
            &seo_domain::extraction::entity_spans::EntitySpanInput {
                section_id: "section".into(),
                raw_text: raw_text.into(),
            },
        )
        .mentions;
        let output = execute(&ProceduralExtractionInput {
            section_id: "section".into(),
            raw_text: raw_text.into(),
            mentions,
        });
        assert_eq!(output.rules.len(), 3);
    }

    #[test]
    fn mere_mentions_negation_and_scope_do_not_create_requirements() {
        for raw_text in [
            "unverified context",
            "Passport is not required.",
            "Passport required?",
            "Passport required if applying from abroad.",
            "Passport required or identity card.",
            "Паспорт не обязателен.",
            "Паспорт обязателен, кроме детей.",
            "Kitchen repair fee is 80 EUR.",
            "Mandatory visa fee is 180 EUR.",
            "Processing time is 15.5 days.",
            "Passport required. No passport required.",
            "Passport required. For adults only.",
            "Passport required. For children another document.",
        ] {
            let input = ProceduralExtractionInput {
                section_id: "section".into(),
                raw_text: raw_text.into(),
                mentions: vec![
                    mention("passport", "concept", false),
                    mention("80 EUR", "fee", true),
                    mention("15 days", "timeline", true),
                ],
            };
            assert!(execute(&input).rules.is_empty(), "{raw_text}");
        }
    }

    fn mention(raw: &str, kind: &str, numeric: bool) -> EntityMention {
        EntityMention {
            raw_text: raw.into(),
            entity_type: kind.into(),
            has_numeric: numeric,
            is_central: true,
            confidence: 0.99,
        }
    }

    #[test]
    fn conflicting_scalar_amounts_are_not_collapsed_to_first_value() {
        let mut input = ProceduralExtractionInput {
            section_id: "section".into(),
            raw_text: "Mandatory visa fee is 80 EUR. Mandatory visa fee is 120 EUR.".into(),
            mentions: vec![
                mention("80 EUR", "fee", true),
                mention("120 EUR", "fee", true),
            ],
        };
        assert!(execute(&input).rules.is_empty());
        let _ = input.mentions.pop();
        assert!(execute(&input).rules.is_empty());
    }

    #[test]
    fn raw_text_alone_does_not_create_rules_without_mentions() {
        let output = execute(&ProceduralExtractionInput {
            section_id: "section-1".to_string(),
            raw_text: "Passport required. Fee 80 EUR. 15 days.".to_string(),
            mentions: Vec::new(),
        });
        assert!(output.rules.is_empty());
    }
}
