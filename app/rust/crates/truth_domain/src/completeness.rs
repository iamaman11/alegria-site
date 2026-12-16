//! Deterministic completeness assessment for extracted Truth facts.
//! The caller owns source retrieval, human-review scheduling and persistence.

use std::collections::BTreeSet;
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompletenessJudgeInput {
    pub section_id: String,
    pub raw_text: String,
    pub source_numeric_tokens: Vec<String>,
    pub extracted_numeric_tokens: Vec<String>,
    pub extracted_rule_keys: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MissingElement {
    pub loss_type: String,
    pub raw_fragment: String,
    pub reason: String,
    pub action: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompletenessJudgeOutput {
    pub completeness_score: f32,
    pub missing_elements: Vec<MissingElement>,
    pub needs_hitl: bool,
    pub hitl_reason: Option<String>,
}

fn normalize_numeric_tokens(tokens: &[String]) -> BTreeSet<String> {
    tokens
        .iter()
        .map(|s| canonical_number(s.trim()))
        .filter(|s| !s.is_empty())
        .collect()
}

// Without a locale, "1,249" could be a decimal. Collapse groups only
// with a distinct decimal mark or at least two identical thousands marks.
// Do not merge unrelated counts, dates or numbers across lines.
fn number_pattern() -> &'static Regex {
    static NUMBERS: OnceLock<Regex> = OnceLock::new();
    NUMBERS.get_or_init(|| {
        Regex::new(concat!(
            r"[0-9]{1,3}(?:,[0-9]{3})+\.[0-9]+|",
            r"[0-9]{1,3}(?:\.[0-9]{3})+,[0-9]+|",
            r"[0-9]{1,3}(?:[ \u00a0\u202f][0-9]{3})+[.,][0-9]+|",
            r"[0-9]{1,3}(?:,[0-9]{3}){2,}|",
            r"[0-9]{1,3}(?:\.[0-9]{3}){2,}|",
            r"[0-9]+(?:[.,][0-9]+)?"
        ))
        .expect("static numeric pattern")
    })
}

fn canonical_number(value: &str) -> String {
    for separator in [',', '.'] {
        let mut groups = value.split(separator);
        let first = groups.next().unwrap_or_default();
        let rest = groups.collect::<Vec<_>>();
        let digits = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
        if (1..=3).contains(&first.len())
            && digits(first)
            && rest.len() >= 2
            && rest.iter().all(|part| part.len() == 3 && digits(part))
        {
            return value.replace(separator, "");
        }
    }
    if let Some((whole, fraction)) = value.rsplit_once(['.', ',']) {
        if number_pattern()
            .find(value)
            .is_some_and(|m| m.as_str() == value)
        {
            let digits = whole.replace([',', '.', ' ', '\u{a0}', '\u{202f}'], "");
            return format!("{digits}.{fraction}");
        }
    }
    value.replace(',', ".")
}

/// This is a conservative ASCII numeric inventory, not semantic quantity
/// parsing. Dates, identifiers and unsupported units may require review.
fn numeric_fragments(text: &str) -> BTreeSet<String> {
    number_pattern()
        .find_iter(text)
        .map(|item| canonical_number(item.as_str()))
        .collect()
}

// The fixed marker vocabulary is compiled once, not once per section.
type Qualification = (&'static str, Regex, &'static str, &'static str);

fn qualifications() -> &'static [Qualification] {
    static MARKERS: OnceLock<Vec<Qualification>> = OnceLock::new();
    MARKERS.get_or_init(|| {
        [
            (
                "exception",
                r"\b(?:кроме|за исключением|except|unless|excluding)\b",
                "exception clause requires explicit applicability review",
                "add_exception_rule",
            ),
            (
                "alternative",
                r"\b(?:либо|или предоставить|вместо|or|instead of|alternatively)\b",
                "alternative path requires explicit modeling",
                "add_alternative_rule",
            ),
            (
                "condition",
                r"\b(?:если|при условии|if|provided that|only when)\b",
                "conditional statement requires applicability review",
                "review_condition",
            ),
            (
                "negation",
                r"\b(?:не|нет|not|never|no longer|without)\b",
                "negative statement requires polarity review",
                "review_negation",
            ),
        ]
        .into_iter()
        .map(|(kind, pattern, reason, action)| {
            (
                kind,
                Regex::new(pattern).expect("static clause marker"),
                reason,
                action,
            )
        })
        .collect()
    })
}

pub fn execute(input: &CompletenessJudgeInput) -> CompletenessJudgeOutput {
    execute_with_review_gaps(input, Vec::new())
}

/// Include source-bound review findings from the caller's extraction owner.
/// They can only make the existing completeness assessment more conservative.
pub fn execute_with_review_gaps(
    input: &CompletenessJudgeInput,
    mut missing: Vec<MissingElement>,
) -> CompletenessJudgeOutput {
    let text = input.raw_text.to_lowercase();

    let source_numbers = normalize_numeric_tokens(&input.source_numeric_tokens);
    let extracted = normalize_numeric_tokens(&input.extracted_numeric_tokens);
    let raw_numbers = numeric_fragments(&input.raw_text);
    let listed_numbers = input
        .source_numeric_tokens
        .iter()
        .flat_map(|token| numeric_fragments(token))
        .collect::<BTreeSet<_>>();
    let extracted_fragments = input
        .extracted_numeric_tokens
        .iter()
        .flat_map(|token| numeric_fragments(token))
        .collect::<BTreeSet<_>>();
    let mut uncovered = source_numbers
        .difference(&extracted)
        .cloned()
        .collect::<BTreeSet<_>>();
    uncovered.extend(raw_numbers.difference(&extracted_fragments).cloned());
    for n in uncovered {
        missing.push(MissingElement {
            loss_type: "number".to_string(),
            raw_fragment: n,
            reason: "numeric token not reflected in extracted output".to_string(),
            action: "add_numeric_fact".to_string(),
        });
    }
    for n in raw_numbers.difference(&listed_numbers) {
        missing.push(MissingElement {
            loss_type: "source_inventory_gap".to_string(),
            raw_fragment: n.clone(),
            reason: "numeric fragment in source omitted from supplied inventory".to_string(),
            action: "review_source_numeric_inventory".to_string(),
        });
    }
    for n in listed_numbers
        .union(&extracted_fragments)
        .filter(|n| !raw_numbers.contains(*n))
    {
        missing.push(MissingElement {
            loss_type: "source_inventory_mismatch".to_string(),
            raw_fragment: n.clone(),
            reason: "supplied numeric fragment absent from source text".to_string(),
            action: "review_source_numeric_inventory".to_string(),
        });
    }

    // A caller-supplied rule key cannot prove that a qualification was
    // modeled correctly. V1 has no applicability or entailment evidence.
    for (kind, pattern, reason, action) in qualifications() {
        if let Some(fragment) = pattern.find(&text) {
            missing.push(MissingElement {
                loss_type: kind.to_string(),
                raw_fragment: fragment.as_str().to_string(),
                reason: reason.to_string(),
                action: action.to_string(),
            });
        }
    }

    let no_assessment_basis = input.raw_text.trim().is_empty()
        || (source_numbers.is_empty()
            && raw_numbers.is_empty()
            && !input
                .extracted_rule_keys
                .iter()
                .any(|key| !key.trim().is_empty()));
    if no_assessment_basis {
        missing.push(MissingElement {
            loss_type: "insufficient_evidence".to_string(),
            raw_fragment: String::new(),
            reason: "no source or extracted rule inventory for a bounded assessment".to_string(),
            action: "supply_extraction_evidence".to_string(),
        });
    }

    let penalties = (missing.len() as f32) * 0.12;
    let score = if no_assessment_basis {
        0.0
    } else {
        (1.0 - penalties).clamp(0.0, 1.0)
    };
    let needs_hitl = !missing.is_empty();
    let hitl_reason = if needs_hitl {
        Some("completeness_gaps_detected".to_string())
    } else {
        None
    };

    CompletenessJudgeOutput {
        completeness_score: score,
        missing_elements: missing,
        needs_hitl,
        hitl_reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grouped_prices_are_one_quantity_even_after_normalization() {
        let mut input = CompletenessJudgeInput {
            section_id: "catalog".into(),
            raw_text: "Alder $1,249.99. Birch 12\u{202f}990,50 ₽. Oak 1.450,10 EUR.".into(),
            source_numeric_tokens: vec!["1,249.99".into(), "12 990,50".into(), "1.450,10".into()],
            extracted_numeric_tokens: vec!["1249.99".into(), "12990.50".into(), "1450.10".into()],
            extracted_rule_keys: vec![],
        };
        assert!(!execute(&input).needs_hitl);
        input.extracted_numeric_tokens[1] = "990.50".into();
        let gaps = execute(&input).missing_elements;
        assert!(gaps
            .iter()
            .any(|m| m.loss_type == "number" && m.raw_fragment == "12990.50"));
        assert!(gaps
            .iter()
            .any(|m| m.loss_type == "source_inventory_mismatch" && m.raw_fragment == "990.50"));
        assert_eq!(
            numeric_fragments("1,249 12\n990,50 12.02.2026"),
            BTreeSet::from([
                "1.249".into(),
                "12".into(),
                "990.50".into(),
                "12.02".into(),
                "2026".into()
            ])
        );
    }

    #[test]
    fn grouped_integer_prices_match_without_losing_millions() {
        let mut input = CompletenessJudgeInput {
            section_id: "catalog".into(),
            raw_text: "Alder USD 1,234,567. Birch 2.345.678 EUR.".into(),
            source_numeric_tokens: vec!["1,234,567".into(), "2.345.678".into()],
            extracted_numeric_tokens: vec!["1234567".into(), "2345678".into()],
            extracted_rule_keys: vec![],
        };
        assert!(!execute(&input).needs_hitl);
        input.extracted_numeric_tokens[0] = "234567".into();
        let gaps = execute(&input).missing_elements;
        assert!(gaps
            .iter()
            .any(|m| m.loss_type == "number" && m.raw_fragment == "1234567"));
        assert!(gaps
            .iter()
            .any(|m| m.loss_type == "source_inventory_mismatch" && m.raw_fragment == "234567"));
        assert_eq!(canonical_number("1,249"), "1.249");
        assert_eq!(
            numeric_fragments("1,234,567.89 2.345.678,90 12.02.2026"),
            BTreeSet::from([
                "1234567.89".into(),
                "2345678.90".into(),
                "12.02".into(),
                "2026".into()
            ])
        );
    }

    #[test]
    fn extraction_review_cannot_disappear_in_a_complete_numeric_inventory() {
        let input = CompletenessJudgeInput {
            section_id: "section".into(),
            raw_text: "Passport required.".into(),
            source_numeric_tokens: vec![],
            extracted_numeric_tokens: vec![],
            extracted_rule_keys: vec!["passport_required".into()],
        };
        assert!(!execute(&input).needs_hitl);
        let output = execute_with_review_gaps(
            &input,
            vec![MissingElement {
                loss_type: "procedural_extraction_review".into(),
                raw_fragment: input.raw_text.clone(),
                reason: "unmodeled_document_mention".into(),
                action: "review_document_mention".into(),
            }],
        );
        assert!(output.needs_hitl);
        assert!(output.completeness_score < 1.0);
        assert_eq!(output.missing_elements.len(), 1);
    }

    #[test]
    fn detects_missing_numbers_without_panicking() {
        let output = execute(&CompletenessJudgeInput {
            section_id: "section-1".to_string(),
            raw_text: "Fee is 80 EUR and processing time is 15 days.".to_string(),
            source_numeric_tokens: vec!["80".to_string(), "15".to_string()],
            extracted_numeric_tokens: vec!["80".to_string()],
            extracted_rule_keys: vec!["consular_fee".to_string()],
        });

        assert!(output.needs_hitl);
        assert!(output
            .missing_elements
            .iter()
            .any(|missing| missing.raw_fragment == "15"));
    }

    #[test]
    fn completeness_is_monotonic_when_more_numeric_tokens_are_extracted() {
        let raw_text = "Fee is 80 EUR and processing time is 15 days.";
        let sparse = execute(&CompletenessJudgeInput {
            section_id: "section-1".to_string(),
            raw_text: raw_text.to_string(),
            source_numeric_tokens: vec!["80".to_string(), "15".to_string()],
            extracted_numeric_tokens: vec!["80".to_string()],
            extracted_rule_keys: vec!["consular_fee".to_string()],
        });
        let complete = execute(&CompletenessJudgeInput {
            section_id: "section-1".to_string(),
            raw_text: raw_text.to_string(),
            source_numeric_tokens: vec!["80".to_string(), "15".to_string()],
            extracted_numeric_tokens: vec!["80".to_string(), "15".to_string()],
            extracted_rule_keys: vec!["consular_fee".to_string(), "processing_time".to_string()],
        });
        assert!(complete.completeness_score >= sparse.completeness_score);
        assert!(complete.missing_elements.len() <= sparse.missing_elements.len());
    }

    #[test]
    fn irrelevant_footer_text_without_numeric_loss_does_not_force_hitl() {
        let output = execute(&CompletenessJudgeInput {
            section_id: "section-1".to_string(),
            raw_text: "Passport required. Footer: contact us for updates.".to_string(),
            source_numeric_tokens: Vec::new(),
            extracted_numeric_tokens: Vec::new(),
            extracted_rule_keys: vec!["passport_required".to_string()],
        });
        assert!(!output.needs_hitl);
    }

    #[test]
    fn omitted_numeric_inventory_and_empty_assessment_cannot_pass() {
        let mut input = CompletenessJudgeInput {
            section_id: "section".into(),
            raw_text: "Furniture warranty is 5 years.".into(),
            source_numeric_tokens: Vec::new(),
            extracted_numeric_tokens: Vec::new(),
            extracted_rule_keys: Vec::new(),
        };
        let result = execute(&input);
        assert!(result.needs_hitl);
        assert!(result.completeness_score < 1.0);
        assert!(result
            .missing_elements
            .iter()
            .any(|item| { item.loss_type == "source_inventory_gap" && item.raw_fragment == "5" }));
        input.raw_text = "Unassessed source statement.".into();
        let result = execute(&input);
        assert!(result.needs_hitl);
        assert_eq!(result.completeness_score, 0.0);
        assert_eq!(
            result.missing_elements[0].loss_type,
            "insufficient_evidence"
        );
    }

    #[test]
    fn matching_numbers_and_rule_names_do_not_certify_scope() {
        let input = CompletenessJudgeInput {
            section_id: "section".into(),
            raw_text: "Fee is 80 EUR if required, except children; passport is not required."
                .into(),
            source_numeric_tokens: vec!["80".into()],
            extracted_numeric_tokens: vec!["80".into()],
            extracted_rule_keys: vec!["exception".into(), "passport_required".into()],
        };
        let result = execute(&input);
        assert!(result.needs_hitl);
        for kind in ["exception", "condition", "negation"] {
            assert!(result
                .missing_elements
                .iter()
                .any(|item| item.loss_type == kind));
        }
    }

    #[test]
    fn exception_and_alternative_are_reviewed_without_losing_numeric_evidence() {
        let input = CompletenessJudgeInput {
            section_id: "visa-1".to_string(),
            raw_text: "Срок 15 дней, кроме студентов; вместо справки можно предоставить письмо."
                .to_string(),
            source_numeric_tokens: vec!["15".to_string()],
            extracted_numeric_tokens: vec!["15".to_string()],
            extracted_rule_keys: vec!["deadline".to_string()],
        };
        let output = execute(&input);
        let loss_types: Vec<_> = output
            .missing_elements
            .iter()
            .map(|element| element.loss_type.as_str())
            .collect();

        assert_eq!(loss_types.as_slice(), &["exception", "alternative"]);
        assert!((output.completeness_score - 0.76).abs() < f32::EPSILON);
        assert_eq!(
            output.hitl_reason.as_deref(),
            Some("completeness_gaps_detected")
        );
    }
}
