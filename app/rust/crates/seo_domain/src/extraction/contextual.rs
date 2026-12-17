//! Literal ranges in the original UTF-8 section. Only the author assigns roles.
use super::operations::PureExtractionOperation;
use operation_protocol::{ArtifactSchema, Operation, OperationContract, OperationRef};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;

/// A literal prefix and suffix around a contiguous run of decimal digits.
/// These are authored search patterns, never an assertion of units or roles.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NumberPattern {
    pub prefix: String,
    pub suffix: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SectionWithOffsets {
    pub snapshot_ref: String,
    pub section_id: String,
    pub text: String,
    /// Exact authored phrases, including exceptions, domain vocabulary and names.
    pub phrases: Vec<String>,
    /// Exact case-sensitive terms separated by non-word characters.
    #[serde(default)]
    pub words: BTreeSet<String>,
    #[serde(default)]
    pub number_patterns: Vec<NumberPattern>,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Span {
    pub byte_start: usize,
    pub byte_end: usize,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContextualSpans {
    pub snapshot_ref: String,
    pub section_id: String,
    pub text: String,
    pub spans: Vec<Span>,
    pub complete: bool,
}
pub struct LocateSpans;
impl Operation for LocateSpans {
    type Input = SectionWithOffsets;
    type Output = ContextualSpans;
    type Failure = Infallible;
    fn contract() -> OperationContract {
        OperationContract::pure_single_port(
            OperationRef {
                id: "semantic.entity_spans".into(),
                revision: 2,
            },
            "semantic_extraction".into(),
            ArtifactSchema {
                id: "semantic.section_with_offsets".into(),
                revision: 2,
            },
            ArtifactSchema {
                id: "semantic.contextual_spans".into(),
                revision: 2,
            },
        )
    }
}
impl PureExtractionOperation for LocateSpans {
    fn evaluate(input: &Self::Input) -> Self::Output {
        let mut ranges = BTreeSet::new();
        let mut complete = !input.snapshot_ref.trim().is_empty()
            && !input.section_id.trim().is_empty()
            && !input.text.trim().is_empty()
            && input.text.len() <= 262144
            && input.phrases.len() + input.words.len() <= 128
            && input.number_patterns.len() <= 32;
        if complete {
            let word_char = |c: char| c.is_alphanumeric() || c == '_';
            if input
                .words
                .iter()
                .any(|w| w.is_empty() || w.len() > 512 || !w.chars().all(word_char))
            {
                complete = false;
            }
            if !input.words.is_empty() {
                let mut start = 0;
                for (i, c) in input
                    .text
                    .char_indices()
                    .chain(std::iter::once((input.text.len(), ' ')))
                {
                    if word_char(c) {
                        continue;
                    }
                    if start < i && input.words.contains(&input.text[start..i]) {
                        ranges.insert((start, i));
                        if ranges.len() > 2048 {
                            complete = false;
                            break;
                        }
                    }
                    start = i + c.len_utf8();
                }
            }
            let mut start = 0;
            for token in input.text.split_whitespace() {
                let offset = start + input.text[start..].find(token).unwrap();
                start = offset + token.len();
                if token.chars().any(char::is_numeric) {
                    ranges.insert((offset, start));
                }
                if ranges.len() > 2048 {
                    complete = false;
                    break;
                }
            }
            'phrases: for phrase in &input.phrases {
                if phrase.trim().is_empty() || phrase.len() > 512 {
                    complete = false;
                    continue;
                }
                let mut start = 0;
                // match_indices skips overlapping phrases, e.g. АА in ААА.
                while let Some(found) = input.text[start..].find(phrase) {
                    let offset = start + found;
                    ranges.insert((offset, offset + phrase.len()));
                    start = offset + phrase.chars().next().unwrap().len_utf8();
                    if ranges.len() > 2048 {
                        complete = false;
                        break 'phrases;
                    }
                }
            }
            let patterns: Vec<_> = input
                .number_patterns
                .iter()
                .filter(|p| {
                    let len = p.prefix.len() + p.suffix.len();
                    (1..=512).contains(&len)
                })
                .collect();
            complete &= patterns.len() == input.number_patterns.len();
            let mut digits = None;
            'numbers: for (i, c) in input
                .text
                .char_indices()
                .chain(std::iter::once((input.text.len(), ' ')))
            {
                if c.is_ascii_digit() {
                    digits.get_or_insert(i);
                    continue;
                }
                let Some(start) = digits.take() else { continue };
                for pattern in &patterns {
                    if input.text[..start].ends_with(&pattern.prefix)
                        && input.text[i..].starts_with(&pattern.suffix)
                    {
                        ranges.insert((start - pattern.prefix.len(), i + pattern.suffix.len()));
                        if ranges.len() > 2048 {
                            complete = false;
                            break 'numbers;
                        }
                    }
                }
            }
        }
        ContextualSpans {
            snapshot_ref: input.snapshot_ref.clone(),
            section_id: input.section_id.clone(),
            text: input.text.clone(),
            complete,
            spans: ranges
                .into_iter()
                .take(2048)
                .map(|(byte_start, byte_end)| Span {
                    byte_start,
                    byte_end,
                })
                .collect(),
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MentionAndCandidates {
    pub source: ContextualSpans,
    pub dictionary_revision: u64,
    /// A name may refer to many different entities.
    pub aliases: BTreeMap<String, Vec<String>>,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EntityAlternatives {
    pub snapshot_ref: String,
    pub section_id: String,
    pub dictionary_revision: u64,
    pub alternatives: Vec<Vec<String>>,
    pub complete: bool,
}
pub struct MatchMentions;
impl Operation for MatchMentions {
    type Input = MentionAndCandidates;
    type Output = EntityAlternatives;
    type Failure = Infallible;
    fn contract() -> OperationContract {
        OperationContract::pure_single_port(
            OperationRef {
                id: "semantic.canonicalize_mentions".into(),
                revision: 2,
            },
            "semantic_extraction".into(),
            ArtifactSchema {
                id: "semantic.mention_and_candidates".into(),
                revision: 2,
            },
            ArtifactSchema {
                id: "semantic.entity_alternatives".into(),
                revision: 2,
            },
        )
    }
}
impl PureExtractionOperation for MatchMentions {
    fn evaluate(input: &Self::Input) -> Self::Output {
        let s = &input.source;
        let mut out = EntityAlternatives {
            snapshot_ref: s.snapshot_ref.clone(),
            section_id: s.section_id.clone(),
            dictionary_revision: input.dictionary_revision,
            alternatives: vec![],
            complete: s.complete
                && !s.section_id.trim().is_empty()
                && !s.snapshot_ref.trim().is_empty()
                && input.dictionary_revision > 0
                && s.spans.len() <= 2048,
        };
        let mut remaining = 8192usize;
        for span in s.spans.iter().take(2048) {
            let Some(name) = s
                .text
                .get(span.byte_start..span.byte_end)
                .filter(|n| !n.trim().is_empty())
            else {
                out.complete = false;
                break;
            };
            let ids = input
                .aliases
                .get(name)
                .map(Vec::as_slice)
                .unwrap_or_default();
            if ids.len() > remaining
                || ids.iter().any(|id| {
                    id.trim().is_empty() || id.len() > 64 || id.chars().any(char::is_control)
                })
            {
                out.complete = false;
                break;
            }
            remaining -= ids.len();
            out.alternatives.push(
                ids.iter()
                    .cloned()
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect(),
            );
        }
        out
    }
}
#[test]
fn no_automatic_meaning_even_when_a_duration_matches() {
    let text="Бесплатная примерка 14 дней. Деньги за возврат поступят через 10 дней. Доставка недоступна 3 дня, кроме Арго.";
    let source = LocateSpans::evaluate(&SectionWithOffsets {
        snapshot_ref: "rev".into(),
        section_id: "terms".into(),
        text: text.into(),
        words: BTreeSet::new(),
        number_patterns: vec![],
        phrases: vec!["Арго".into(), "недоступна".into(), "кроме".into()],
    });
    assert_eq!(
        source
            .spans
            .iter()
            .map(|s| &text[s.byte_start..s.byte_end])
            .collect::<Vec<_>>(),
        ["14", "10", "недоступна", "3", "кроме", "Арго"]
    );
    let result = MatchMentions::evaluate(&MentionAndCandidates {
        source,
        dictionary_revision: 2,
        aliases: BTreeMap::from([("Арго".into(), vec!["city".into(), "company".into()])]),
    });
    assert!(result.complete);
    assert_eq!(result.alternatives[5], ["city", "company"]);
    assert!(result.alternatives[0].is_empty());
}

#[test]
fn literal_patterns_retain_overlaps_and_never_promote_candidates() {
    let mut input = SectionWithOffsets {
        snapshot_ref: "manual/v2".into(),
        section_id: "rule".into(),
        text: "ААА не более 10 циклов, кроме серии до 20 циклов. До 12 дней.".into(),
        phrases: vec!["АА".into()],
        words: BTreeSet::from(["кроме".into(), "не".into()]),
        number_patterns: vec![NumberPattern {
            prefix: "".into(),
            suffix: " циклов".into(),
        }],
    };
    let output = LocateSpans::evaluate(&input);
    let slices: Vec<_> = output
        .spans
        .iter()
        .map(|s| &output.text[s.byte_start..s.byte_end])
        .collect();
    assert!(output.complete);
    assert_eq!(
        slices,
        [
            "АА",
            "АА",
            "не",
            "10",
            "10 циклов",
            "кроме",
            "20",
            "20 циклов",
            "12"
        ]
    );
    input.number_patterns[0].suffix.clear();
    assert!(!LocateSpans::evaluate(&input).complete);
}
