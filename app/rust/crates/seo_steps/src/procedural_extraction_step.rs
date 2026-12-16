use std::collections::BTreeSet;
use std::sync::OnceLock;

use primitives::lexical::LexicalText;
use regex::Regex;
use runtime_models::RuleRoleType;
use schemars::JsonSchema;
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

/// A bounded reason for abstention, never a factual rule or an authority decision.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ProceduralReviewReasonV1 {
    AmbiguousApplicability,
    UnsupportedScalarStatement,
    CompetingScalarValues,
    MissingOrMismatchedMention,
    UnmodeledDocumentMention,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProceduralReviewV1 {
    pub reason: ProceduralReviewReasonV1,
    /// UTF-8 byte range of the assessed section, not an asserted claim span.
    pub source_byte_start: usize,
    pub source_byte_end: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProceduralExtractionOutput {
    pub rules: Vec<ProceduralRule>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub review_required: Vec<ProceduralReviewV1>,
}

fn finish(
    input: &ProceduralExtractionInput,
    rules: Vec<ProceduralRule>,
    reasons: BTreeSet<ProceduralReviewReasonV1>,
) -> ProceduralExtractionOutput {
    ProceduralExtractionOutput {
        rules,
        review_required: reasons
            .into_iter()
            .map(|reason| ProceduralReviewV1 {
                reason,
                source_byte_start: 0,
                source_byte_end: input.raw_text.len(),
            })
            .collect(),
    }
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
) -> Result<Option<String>, ProceduralReviewReasonV1> {
    use ProceduralReviewReasonV1 as Review;
    let matches_kind =
        |entity_type: &str| entity_type == kind || (kind == "fee" && entity_type == "consular_fee");
    let mut values = BTreeSet::new();
    for clause in clauses {
        if let Some(value) = prefixes
            .iter()
            .find_map(|prefix| clause.strip_prefix(*prefix))
        {
            if !unit_pattern.is_match(value) {
                return Err(Review::UnsupportedScalarStatement);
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
                return Err(Review::UnsupportedScalarStatement);
            }
            values.insert(value);
        }
    }
    // Examine the source independently of the caller's mention list. A
    // missing second mention must not hide a second source amount.
    if values.len() > 1 {
        return Err(Review::CompetingScalarValues);
    }
    let Some(value) = values.first() else {
        return if input
            .mentions
            .iter()
            .any(|mention| matches_kind(&mention.entity_type) && mention.has_numeric)
        {
            Err(Review::UnsupportedScalarStatement)
        } else {
            Ok(None)
        };
    };
    input
        .mentions
        .iter()
        .find(|mention| {
            matches_kind(&mention.entity_type)
                && mention.has_numeric
                && mention.confidence > 0.0
                && mention.confidence <= 1.0
                && normalized(&mention.raw_text) == *value
        })
        .map(|mention| Some(mention.raw_text.clone()))
        .ok_or(Review::MissingOrMismatchedMention)
}

pub fn execute(input: &ProceduralExtractionInput) -> ProceduralExtractionOutput {
    use ProceduralReviewReasonV1 as Review;
    let mut rules = Vec::new();
    let mut reasons = BTreeSet::new();
    if ambiguous_section(&input.raw_text) {
        reasons.insert(Review::AmbiguousApplicability);
        return finish(input, rules, reasons);
    }
    let clauses = clauses(&input.raw_text);
    // Generic monetary amounts and commercial prices are not procedural fees.
    // Preserve the review obligation without inventing a consular rule.
    if input.mentions.iter().any(|mention| {
        mention.has_numeric && matches!(mention.entity_type.as_str(), "price" | "amount")
    }) {
        reasons.insert(Review::UnsupportedScalarStatement);
    }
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
    match fee_tokens {
        Ok(Some(token)) => rules.push(ProceduralRule {
            rule_key: "consular_fee".to_string(),
            role_type: RuleRoleType::MustPay,
            numeric_tokens: vec![token],
            confidence: 0.9,
        }),
        Ok(None) => {}
        Err(reason) => {
            reasons.insert(reason);
        }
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
    match day_tokens {
        Ok(Some(token)) => rules.push(ProceduralRule {
            rule_key: "processing_time".to_string(),
            role_type: RuleRoleType::Timeline,
            numeric_tokens: vec![token],
            confidence: 0.86,
        }),
        Ok(None) => {}
        Err(reason) => {
            reasons.insert(reason);
        }
    }

    let has_concept = |aliases: &[&str]| {
        input.mentions.iter().any(|mention| {
            mention.entity_type == "concept"
                && mention.confidence > 0.0
                && mention.confidence <= 1.0
                && aliases.contains(&normalized(&mention.raw_text).as_str())
        })
    };
    let has_clause = |labels: &[&str]| {
        clauses
            .iter()
            .any(|clause| labels.contains(&clause.as_str()))
    };
    let passport_mentioned = has_concept(&["паспорт", "passport"]);
    let passport_required = has_clause(&[
        "passport required",
        "passport is required",
        "passport is required for the visa application",
        "must provide passport",
        "паспорт обязателен",
        "необходимо предоставить паспорт",
    ]);
    if passport_mentioned && passport_required {
        rules.push(ProceduralRule {
            rule_key: "passport_required".to_string(),
            role_type: RuleRoleType::MustProvide,
            numeric_tokens: Vec::new(),
            confidence: 0.84,
        });
    } else if passport_required {
        reasons.insert(Review::MissingOrMismatchedMention);
    } else if passport_mentioned {
        reasons.insert(Review::UnmodeledDocumentMention);
    }
    let insurance_mentioned =
        has_concept(&["страхов", "страховка", "insurance", "medical insurance"]);
    let insurance_required = has_clause(&[
        "medical insurance required",
        "medical insurance is required",
        "must provide medical insurance",
        "медицинская страховка обязательна",
    ]);
    if insurance_mentioned && insurance_required {
        rules.push(ProceduralRule {
            rule_key: "insurance_required".to_string(),
            role_type: RuleRoleType::MustProvide,
            numeric_tokens: Vec::new(),
            confidence: 0.82,
        });
    } else if insurance_required {
        reasons.insert(Review::MissingOrMismatchedMention);
    } else if insurance_mentioned {
        reasons.insert(Review::UnmodeledDocumentMention);
    }

    finish(input, rules, reasons)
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
        assert!(output.review_required.is_empty());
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
            let output = execute(&input);
            assert!(output.rules.is_empty(), "{raw_text}");
            assert!(!output.review_required.is_empty(), "{raw_text}");
            assert!(output.review_required.iter().all(|review| {
                review.source_byte_start == 0 && review.source_byte_end == raw_text.len()
            }));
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
    fn reported_or_qualified_fee_claims_require_review_instead_of_inventing_obligations() {
        for raw_text in [
            "The agency states that the consular fee is 80 EUR.\nThis is a commercial summary and not an authoritative instruction.",
            "Consular fee is 80 EUR according to our experience.",
            "The archived notice lists the fee as 80 EUR.\nThis page is retained for record-keeping only and may be outdated.",
            "Agency summary says the consular fee is 80 EUR.\nThis page is an agency summary and not a primary authority notice.",
            "Second agency summary says the consular fee is 80 EUR.\nThis page is also an agency summary rather than an official source.",
        ] {
            let output = execute(&ProceduralExtractionInput {
                section_id: "section".into(),
                raw_text: raw_text.into(),
                mentions: vec![mention("80 EUR", "fee", true)],
            });
            assert!(output.rules.is_empty(), "{raw_text}");
            assert!(!output.review_required.is_empty(), "{raw_text}");
        }
    }

    #[test]
    fn commercial_prices_and_unclassified_amounts_require_review_without_fee_promotion() {
        for raw_text in [
            "Our agency service costs 250 EUR.",
            "The amount is 250 EUR.",
            "Стоимость услуги 250 евро.",
        ] {
            let mentions = seo_domain::extraction::entity_spans::execute(
                &seo_domain::extraction::entity_spans::EntitySpanInput {
                    section_id: "section".into(),
                    raw_text: raw_text.into(),
                },
            )
            .mentions;
            assert!(mentions.iter().any(|mention| {
                mention.has_numeric && matches!(mention.entity_type.as_str(), "price" | "amount")
            }));
            let output = execute(&ProceduralExtractionInput {
                section_id: "section".into(),
                raw_text: raw_text.into(),
                mentions,
            });
            assert!(output.rules.is_empty(), "{raw_text}");
            assert_eq!(output.review_required.len(), 1);
            assert_eq!(
                output.review_required[0].reason,
                ProceduralReviewReasonV1::UnsupportedScalarStatement
            );
            assert_eq!(output.review_required[0].source_byte_end, raw_text.len());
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
        let first = execute(&input);
        assert!(first.rules.is_empty());
        assert_eq!(
            first.review_required[0].reason,
            ProceduralReviewReasonV1::CompetingScalarValues
        );
        let _ = input.mentions.pop();
        let second = execute(&input);
        assert!(second.rules.is_empty());
        assert_eq!(first.review_required, second.review_required);
    }

    #[test]
    fn a_valid_duration_does_not_hide_an_unmodeled_fee() {
        let input = ProceduralExtractionInput {
            section_id: "section".into(),
            raw_text: "Consular fee is 80 EUR. Processing time is 15 days.".into(),
            mentions: vec![
                mention("80 EUR", "fee", true),
                mention("15 days", "timeline", true),
            ],
        };
        let output = execute(&input);
        assert_eq!(output.rules.len(), 1);
        assert_eq!(output.rules[0].rule_key, "processing_time");
        assert_eq!(
            output.review_required[0].reason,
            ProceduralReviewReasonV1::UnsupportedScalarStatement
        );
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
