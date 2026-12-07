//! Mapping legacy procedural detections into typed Truth candidates.
//! No dependency on SEO step structs or on Temporal workflow payloads.

use crate::truth_candidates::TruthParamValue;

/// When manually grounded Truth was chosen, loose extraction proposals must
/// not compete as a second independent owner of factual candidates.
pub fn active_heuristic_truth_rules<T>(rules: &[T], manual_selected: bool) -> &[T] {
    if manual_selected {
        &[]
    } else {
        rules
    }
}

pub fn role_and_concept_for_rule(rule_key: &str) -> Result<(&'static str, String), &'static str> {
    Ok(match rule_key {
        "consular_fee" => ("FEE_ITEM", "consular_fee".to_string()),
        "processing_time" => ("TIMELINE_ITEM", "processing_time".to_string()),
        "passport_required" => ("DOCUMENT_REQUIRED", "passport".to_string()),
        "insurance_required" => ("DOCUMENT_REQUIRED", "medical_insurance".to_string()),
        _ => return Err("unsupported procedural rule"),
    })
}

fn scalar<'a>(tokens: &'a [String], units: &[&str]) -> Result<&'a str, &'static str> {
    let [token] = tokens else {
        return Err("exactly one numeric token required");
    };
    let mut parts = token.split_whitespace();
    let number = parts.next().ok_or("missing numeric value")?;
    let unit = parts.next().ok_or("missing numeric unit")?.to_lowercase();
    if parts.next().is_some() || !units.contains(&unit.as_str()) {
        return Err("unexpected numeric unit or extra token");
    }
    Ok(number)
}

/// Convert only the exact scalar and unit admitted by the procedural
/// extractor. An invalid, ambiguous or unknown value is never zero.
pub fn params_for_rule(
    rule_key: &str,
    numeric_tokens: &[String],
) -> Result<TruthParamValue, &'static str> {
    Ok(match rule_key {
        "consular_fee" => {
            let number = scalar(numeric_tokens, &["eur", "€", "евро"])?;
            let normalized = number.replace(',', ".");
            let mut pieces = normalized.split('.');
            let whole = pieces.next().unwrap_or_default();
            if whole.is_empty()
                || !whole.bytes().all(|b| b.is_ascii_digit())
                || pieces
                    .next()
                    .is_some_and(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()))
                || pieces.next().is_some()
            {
                return Err("invalid decimal amount");
            }
            let amount = normalized.parse::<f64>().map_err(|_| "invalid amount")?;
            if !amount.is_finite() {
                return Err("nonfinite amount");
            }
            TruthParamValue::object([
                ("amount", TruthParamValue::Decimal(amount)),
                ("currency", TruthParamValue::Text("EUR".to_string())),
            ])
        }
        "processing_time" => {
            let number = scalar(
                numeric_tokens,
                &["day", "days", "день", "дня", "дней", "дн"],
            )?;
            if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
                return Err("duration must be an integer");
            }
            let days = number.parse::<i64>().map_err(|_| "duration out of range")?;
            TruthParamValue::object([("days", TruthParamValue::Integer(days))])
        }
        "passport_required" | "insurance_required" if numeric_tokens.is_empty() => {
            TruthParamValue::object([
                (
                    "subtype",
                    TruthParamValue::Text(
                        if rule_key == "passport_required" {
                            "passport"
                        } else {
                            "medical_insurance"
                        }
                        .to_string(),
                    ),
                ),
                ("severity", TruthParamValue::Text("mandatory".to_string())),
            ])
        }
        _ => return Err("unsupported procedural rule or unexpected numeric tokens"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_truth_does_not_mix_with_loose_proposals() {
        let proposed = ["passport", "insurance", "fee"];
        assert!(active_heuristic_truth_rules(&proposed, true).is_empty());
        assert_eq!(
            active_heuristic_truth_rules(&proposed, false),
            proposed.as_slice()
        );
    }

    #[test]
    fn fee_mapping_preserves_decimal_comma_without_guessing() {
        let params = params_for_rule("consular_fee", &["35,50 EUR".to_string()]).unwrap();
        assert_eq!(
            params.as_object().unwrap().get("amount"),
            Some(&TruthParamValue::Decimal(35.5))
        );
        assert_eq!(
            role_and_concept_for_rule("consular_fee").unwrap(),
            ("FEE_ITEM", "consular_fee".to_string())
        );
    }

    #[test]
    fn invalid_scalars_are_not_silently_coerced() {
        for tokens in [
            vec![],
            vec!["80 EUR".into(), "90 EUR".into()],
            vec!["80 USD".into()],
            vec!["-80 EUR".into()],
            vec!["unknown EUR".into()],
            vec!["80x EUR".into()],
        ] {
            assert!(params_for_rule("consular_fee", &tokens).is_err());
        }
        assert!(params_for_rule("processing_time", &["1.5 days".into()]).is_err());
        assert!(params_for_rule("unknown", &[]).is_err());
        assert!(role_and_concept_for_rule("unknown").is_err());
        assert!(params_for_rule("consular_fee", &["0 EUR".into()]).is_ok());
    }

    #[test]
    fn processing_days_map_to_typed_integer() {
        let params = params_for_rule("processing_time", &["15 days".to_string()]).unwrap();
        assert_eq!(
            params.as_object().unwrap().get("days"),
            Some(&TruthParamValue::Integer(15))
        );
        assert_eq!(
            role_and_concept_for_rule("insurance_required").unwrap(),
            ("DOCUMENT_REQUIRED", "medical_insurance".to_string())
        );
    }
}
