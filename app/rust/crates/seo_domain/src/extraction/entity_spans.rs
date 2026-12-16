//! Deterministic mention detection for acquired source sections.
use primitives::lexical::LexicalText;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use source_section_contracts::EntitySpanInput;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct EntityMention {
    pub raw_text: String,
    pub entity_type: String,
    pub has_numeric: bool,
    pub is_central: bool,
    pub confidence: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct EntitySpanOutput {
    pub mentions: Vec<EntityMention>,
}

fn normalized(s: &str) -> String {
    s.trim().to_lowercase().replace('ё', "е")
}

fn trim_token(token: &str) -> String {
    token
        .trim_matches(|ch: char| {
            matches!(
                ch,
                ',' | '.' | ';' | ':' | '!' | '?' | '(' | ')' | '[' | ']' | '"' | '\''
            )
        })
        .to_string()
}

fn token_pairs(text: &str) -> Vec<(String, String)> {
    text.split_whitespace()
        .filter_map(|raw| {
            let cleaned = trim_token(raw);
            if cleaned.is_empty() {
                None
            } else {
                Some((raw.to_string(), cleaned))
            }
        })
        .collect()
}

fn is_decimal_token(token: &str) -> bool {
    let mut seen_digit = false;
    let mut seen_separator = false;
    for ch in token.chars() {
        if ch.is_ascii_digit() {
            seen_digit = true;
            continue;
        }
        if (ch == '.' || ch == ',') && !seen_separator {
            seen_separator = true;
            continue;
        }
        return false;
    }
    seen_digit
}

fn is_currency_unit(token: &str) -> bool {
    matches!(
        normalized(token).as_str(),
        "eur"
            | "€"
            | "евро"
            | "usd"
            | "$"
            | "gbp"
            | "£"
            | "rub"
            | "₽"
            | "руб"
            | "byn"
            | "pln"
            | "zł"
            | "uah"
            | "₴"
            | "kzt"
            | "₸"
    )
}

// Return the number of tokens consumed, so a suffix cannot also be read
// as the prefix of the next quantity ("30 USD 5 days").
fn amount_len(tokens: &[(String, String)]) -> Option<usize> {
    let (raw, first) = tokens.first()?;
    let separated = |s: &str| s.ends_with(['.', ',', ';', '!', '?']);
    let prefix = is_currency_unit(first);
    if prefix || is_decimal_token(first) {
        if separated(raw) {
            return None;
        }
        let start = usize::from(prefix);
        let (number_raw, number) = tokens.get(start)?;
        if !is_decimal_token(number) {
            return None;
        }
        let mut end = start + 1;
        if !separated(number_raw) && number.len() <= 3 && number.bytes().all(|b| b.is_ascii_digit())
        {
            // Bound lookahead even on a document full of unlabelled numbers.
            for (raw, part) in tokens[end..].iter().take(4) {
                if part.len() != 3 || !part.bytes().all(|b| b.is_ascii_digit()) {
                    break;
                }
                end += 1;
                if separated(raw) {
                    break;
                }
            }
        }
        if prefix {
            return Some(end);
        }
        if separated(&tokens[end - 1].0) {
            return None;
        }
        return tokens
            .get(end)
            .filter(|(_, unit)| is_currency_unit(unit))
            .map(|_| end + 1);
    }
    // Split only at the two boundaries of a numeric span, never inside
    // an identifier. Keep symbols verbatim rather than guessing an ISO code.
    let digit = |ch: char| ch.is_ascii_digit();
    let start = first.find(digit)?;
    let end = first.rfind(digit)? + 1;
    let unit = match (start, end == first.len()) {
        (0, false) => &first[end..],
        (1.., true) => &first[..start],
        _ => return None,
    };
    (is_currency_unit(unit) && is_decimal_token(&first[start..end])).then_some(1)
}

// Only adjacent labels qualify an amount. A visa fee elsewhere on the page
// must not determine the meaning of a product price or an unlabeled figure.
fn amount_type(before: &[(String, String)]) -> &'static str {
    let mut context = before
        .iter()
        .rev()
        .take_while(|(raw, _)| !raw.ends_with(['.', '!', '?', ';', ',']))
        .map(|(_, token)| normalized(token));
    let mut label = context.next().unwrap_or_default();
    if matches!(label.as_str(), "is" | "of" | "составляет" | "—" | "-") {
        label = context.next().unwrap_or_default();
    }
    match label.as_str() {
        "price" | "cost" | "costs" | "цена" | "стоимость" | "стоит" => "price",
        "fee" | "сбор" => match context.next().as_deref() {
            Some("visa" | "consular" | "визовый" | "консульский") => {
                "consular_fee"
            }
            _ => "fee",
        },
        _ => "amount",
    }
}

fn is_day_unit(token: &str) -> bool {
    matches!(normalized(token).as_str(), "дн" | "дней" | "day" | "days")
}

fn is_date_token(token: &str) -> bool {
    let trimmed = trim_token(token);
    let parts = trimmed
        .split(['.', '/', '-'])
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>();
    if parts.len() != 3 {
        return false;
    }
    let valid_lengths = [1usize, 2usize, 4usize];
    parts.iter().all(|part| {
        part.chars().all(|ch| ch.is_ascii_digit()) && valid_lengths.contains(&part.len())
    })
}

fn push_phrase_mentions(
    mentions: &mut Vec<EntityMention>,
    text: &LexicalText,
    phrases: &[(&str, &str, bool, bool, f32)],
) {
    for (needle, entity_type, has_numeric, is_central, confidence) in phrases {
        let matched = if matches!(
            *needle,
            "страхов"
                | "анкет"
                | "декларац"
                | "справк"
                | "посольств"
                | "консульств"
                | "студент"
                | "пенсионер"
        ) {
            text.has_prefix(needle)
        } else {
            text.has(needle)
        };
        if matched {
            mentions.push(EntityMention {
                raw_text: (*needle).to_string(),
                entity_type: (*entity_type).to_string(),
                has_numeric: *has_numeric,
                is_central: *is_central,
                confidence: *confidence,
            });
        }
    }
}

pub fn execute(input: &EntitySpanInput) -> EntitySpanOutput {
    let text = LexicalText::new(&input.raw_text);
    let tokens = token_pairs(&input.raw_text);
    let mut mentions: Vec<EntityMention> = Vec::new();

    let mut consumed = 0;
    for (i, (_, left)) in tokens.iter().enumerate() {
        if i < consumed {
            continue;
        }
        if let Some(len) = amount_len(&tokens[i..]) {
            consumed = i + len;
            mentions.push(EntityMention {
                raw_text: tokens[i..consumed]
                    .iter()
                    .map(|(_, text)| text.as_str())
                    .collect::<Vec<_>>()
                    .join(" "),
                entity_type: amount_type(&tokens[..i]).to_string(),
                has_numeric: true,
                is_central: true,
                confidence: 0.95,
            });
            continue;
        }
        let Some((_, right)) = tokens.get(i + 1) else {
            break;
        };
        if is_decimal_token(left) && is_day_unit(right) {
            mentions.push(EntityMention {
                raw_text: format!("{} {}", left, right),
                entity_type: "timeline".to_string(),
                has_numeric: true,
                is_central: true,
                confidence: 0.93,
            });
        }
    }

    for (_, cleaned) in &tokens {
        if is_date_token(cleaned) {
            mentions.push(EntityMention {
                raw_text: cleaned.clone(),
                entity_type: "date".to_string(),
                has_numeric: true,
                is_central: false,
                confidence: 0.90,
            });
        }
    }

    push_phrase_mentions(
        &mut mentions,
        &text,
        &[
            ("паспорт", "concept", false, true, 0.82),
            ("passport", "concept", false, true, 0.82),
            ("страхов", "concept", false, true, 0.82),
            ("insurance", "concept", false, true, 0.82),
            ("анкет", "concept", false, true, 0.82),
            ("декларац", "concept", false, true, 0.82),
            ("справк", "concept", false, true, 0.82),
            ("vfs", "organization", false, true, 0.80),
            ("посольств", "organization", false, true, 0.80),
            ("консульств", "organization", false, true, 0.80),
            ("визовый центр", "organization", false, true, 0.80),
            ("ип", "profile", false, false, 0.78),
            ("self-employed", "profile", false, false, 0.78),
            ("студент", "profile", false, false, 0.78),
            ("пенсионер", "profile", false, false, 0.78),
            ("дети", "profile", false, false, 0.78),
        ],
    );

    EntitySpanOutput { mentions }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_fee_timeline_date_and_concepts_without_regex() {
        let output = execute(&EntitySpanInput {
            section_id: "section-1".to_string(),
            raw_text:
                "Passport required. Fee 80 EUR. Processing time 15 days. Apply before 12/06/2026."
                    .to_string(),
        });
        let entity_types = output
            .mentions
            .iter()
            .map(|mention| mention.entity_type.as_str())
            .collect::<Vec<_>>();
        assert!(entity_types.contains(&"fee"));
        assert!(entity_types.contains(&"timeline"));
        assert!(entity_types.contains(&"date"));
        assert!(entity_types.contains(&"concept"));
    }

    #[test]
    fn catalog_prices_preserve_currency_and_never_borrow_a_nearby_fee_label() {
        let output = execute(&EntitySpanInput {
            section_id: "workshop".into(),
            raw_text: "Visa fee 80 EUR. Alder price: $249.99. Birch costs USD 310. Цена — 12 990 ₽. Стоимость 450 BYN. Price €25. 45GBP. 80 USD. A12USD. 4 chairs.".into(),
        });
        let amounts: Vec<_> = output
            .mentions
            .iter()
            .filter(|m| m.has_numeric)
            .map(|m| (m.raw_text.as_str(), m.entity_type.as_str()))
            .collect();
        assert_eq!(
            amounts,
            vec![
                ("80 EUR", "consular_fee"),
                ("$249.99", "price"),
                ("USD 310", "price"),
                ("12 990 ₽", "price"),
                ("450 BYN", "price"),
                ("€25", "price"),
                ("45GBP", "amount"),
                ("80 USD", "amount"),
            ]
        );
    }

    #[test]
    fn amount_does_not_consume_adjacent_counts_or_cross_sentence_boundaries() {
        let output = execute(&EntitySpanInput {
            section_id: "catalog".into(),
            raw_text: "30 USD 5 days. Price: 25. EUR. Price: 40€; 2 items. USD 10.00. USD 11.99."
                .into(),
        });
        let values: Vec<_> = output
            .mentions
            .iter()
            .map(|m| m.raw_text.as_str())
            .collect();
        assert_eq!(
            values,
            ["30 USD", "5 days", "40€", "USD 10.00", "USD 11.99"]
        );
    }

    #[test]
    fn irrelevant_footer_without_supported_tokens_does_not_emit_numeric_mentions() {
        let output = execute(&EntitySpanInput {
            section_id: "section-1".to_string(),
            raw_text: "Footer: contact us for updates and newsletter.".to_string(),
        });
        assert!(!output.mentions.iter().any(|mention| mention.has_numeric));
    }
}
