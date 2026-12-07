use std::collections::{BTreeMap, BTreeSet};

use contracts::generated::alegria::temporal::v1::{
    ContentGapState, GraphPlanningContextState, GraphPlanningTopicSignalState, KeywordClusterState,
    OpportunityBuildInputPayload, OpportunityBuildOutputPayload, SerpPatternState,
};
use primitives::errors::DomainError;

use crate::seo_step_support::{artifact_key, scope_signature};
use seo_domain::artifact_identity::ContentGapDetector;

fn topic_tokens(value: &str) -> BTreeSet<String> {
    value
        .split(|c: char| !c.is_alphanumeric())
        .filter(|part| !part.trim().is_empty())
        .map(|part| part.to_lowercase().replace('ё', "е"))
        .collect()
}

fn topic_overlap(query: &str, signal: &GraphPlanningTopicSignalState) -> usize {
    let query_tokens = topic_tokens(query);
    let topic_tokens = topic_tokens(&signal.topic_key);
    query_tokens.intersection(&topic_tokens).count()
}

fn best_topic_family<'a>(
    query: &str,
    graph_context: Option<&'a GraphPlanningContextState>,
) -> Option<&'a GraphPlanningTopicSignalState> {
    graph_context.and_then(|context| {
        context
            .topic_signals
            .iter()
            .filter_map(|signal| {
                let overlap = topic_overlap(query, signal);
                (overlap > 0).then_some((overlap, signal))
            })
            .max_by(|(lhs_overlap, lhs_signal), (rhs_overlap, rhs_signal)| {
                lhs_overlap
                    .cmp(rhs_overlap)
                    .then_with(|| {
                        lhs_signal
                            .graph_confidence
                            .total_cmp(&rhs_signal.graph_confidence)
                    })
                    .then_with(|| rhs_signal.topic_key.cmp(&lhs_signal.topic_key))
            })
            .map(|(_, signal)| signal)
    })
}

fn seed_or_topic_key(
    seed_keyword: &str,
    topic_signal: Option<&GraphPlanningTopicSignalState>,
) -> String {
    topic_signal
        .map(|signal| signal.topic_key.clone())
        .unwrap_or_else(|| seed_keyword.to_string())
}

fn cluster_ref_from_evidence(evidence_ref: &str) -> Option<String> {
    evidence_ref
        .split('|')
        .map(str::trim)
        .find_map(|part| part.strip_prefix("cluster_ref:"))
        .map(ToOwned::to_owned)
        .filter(|value| !value.trim().is_empty())
}

pub fn execute(
    input: &OpportunityBuildInputPayload,
) -> Result<OpportunityBuildOutputPayload, DomainError> {
    let fallback_scope = scope_signature(input.scope.as_ref())?;
    Ok(execute_scoped(input, fallback_scope))
}

pub(crate) fn execute_scoped(
    input: &OpportunityBuildInputPayload,
    fallback_scope: String,
) -> OpportunityBuildOutputPayload {
    let graph_context = input.graph_context.as_ref();
    let mut keyword_clusters = Vec::new();
    let mut content_gaps = Vec::new();

    // Select a complete representative rather than combining its query with
    // the intent and confidence of whichever input arrived first.
    let mut families = BTreeMap::<(String, String), (String, &SerpPatternState)>::new();
    for pattern in &input.serp_patterns {
        let scope = if pattern.scope_signature.is_empty() {
            fallback_scope.clone()
        } else {
            pattern.scope_signature.clone()
        };
        let query = pattern.query.trim().to_lowercase();
        if query.is_empty() {
            continue;
        }
        let topic = best_topic_family(&query, graph_context);
        let family = cluster_ref_from_evidence(&pattern.evidence_ref)
            .unwrap_or_else(|| seed_or_topic_key(&query, topic));
        let key = (scope, family);
        let replace = families.get(&key).is_none_or(|(previous_query, previous)| {
            pattern
                .reliability_score
                .total_cmp(&previous.reliability_score)
                .then_with(|| previous_query.cmp(&query))
                .then_with(|| previous.dominant_intent.cmp(&pattern.dominant_intent))
                .then_with(|| previous.evidence_ref.cmp(&pattern.evidence_ref))
                .then_with(|| previous.serp_pattern_key.cmp(&pattern.serp_pattern_key))
                .is_gt()
        });
        if replace {
            families.insert(key, (query, pattern));
        }
    }

    for ((scope, family_key), (seed_keyword, pattern)) in families {
        let topic_signal = best_topic_family(&seed_keyword, graph_context);
        let topic_keys = topic_signal
            .into_iter()
            .map(|signal| signal.topic_key.clone())
            .collect::<Vec<_>>();
        let cluster_key = artifact_key(
            "keyword_cluster",
            &[
                &scope,
                &family_key,
                &pattern.dominant_intent,
                "seo_cluster@1",
            ],
        );
        let triple_refs = graph_context
            .into_iter()
            .flat_map(|context| context.triple_signals.iter())
            .filter(|triple| {
                topic_keys
                    .iter()
                    .any(|topic_key| triple.object_key == format!("topic:{topic_key}"))
            })
            .map(|triple| triple.triple_id.clone())
            .collect::<Vec<_>>();
        let support_refs = topic_signal
            .map(|signal| signal.support_refs.clone())
            .unwrap_or_default();
        let graph_confidence = topic_signal
            .map(|signal| signal.graph_confidence.max(pattern.reliability_score))
            .unwrap_or(pattern.reliability_score);
        keyword_clusters.push(KeywordClusterState {
            cluster_key: cluster_key.clone(),
            scope_signature: scope.clone(),
            seed_keyword: seed_keyword.clone(),
            dominant_intent: if pattern.dominant_intent.is_empty() {
                "informational".to_string()
            } else {
                pattern.dominant_intent.clone()
            },
            status: "candidate".to_string(),
            cluster_version: 1,
            reason_code: if topic_signal.is_some() {
                "graph_topic_family_merge".to_string()
            } else if cluster_ref_from_evidence(&pattern.evidence_ref).is_some() {
                "voyage_step0_cluster_merge".to_string()
            } else {
                "serp_seed_cluster".to_string()
            },
            topic_keys,
            triple_refs,
            graph_confidence,
            support_refs,
        });
        if pattern.reliability_score < 0.5 {
            let detector = ContentGapDetector::SerpReliability;
            let missing_topic = seed_keyword.clone();
            content_gaps.push(ContentGapState {
                content_gap_key: detector.key(&scope, "", &missing_topic),
                scope_signature: scope.clone(),
                page_node_key: String::new(),
                missing_topic,
                severity: "medium".to_string(),
                status: "open".to_string(),
                reason_code: detector.reason().to_string(),
                topic_keys: Vec::new(),
                triple_refs: Vec::new(),
                graph_confidence: pattern.reliability_score,
                support_refs: Vec::new(),
            });
        }
    }

    let mut seen_gap_keys = content_gaps
        .iter()
        .map(|gap| gap.content_gap_key.clone())
        .collect::<BTreeSet<_>>();
    if let Some(graph_context) = graph_context {
        for signal in &graph_context.coverage_signals {
            for missing_topic in &signal.missing_topic_keys {
                let detector = ContentGapDetector::GraphCoverage;
                if !detector.valid_owner(&signal.page_node_key) || missing_topic.trim().is_empty() {
                    continue;
                }
                let scope = graph_context
                    .page_nodes
                    .iter()
                    .find(|page| page.page_node_key == signal.page_node_key)
                    .map(|page| page.scope_signature.as_str())
                    .filter(|value| !value.is_empty())
                    .or_else(|| {
                        (!graph_context.scope_signature.is_empty())
                            .then_some(graph_context.scope_signature.as_str())
                    })
                    .unwrap_or(&fallback_scope);
                let gap_key = detector.key(scope, &signal.page_node_key, missing_topic);
                if !seen_gap_keys.insert(gap_key.clone()) {
                    continue;
                }
                content_gaps.push(ContentGapState {
                    content_gap_key: gap_key,
                    scope_signature: scope.to_string(),
                    page_node_key: signal.page_node_key.clone(),
                    missing_topic: missing_topic.clone(),
                    severity: "high".to_string(),
                    status: "open".to_string(),
                    reason_code: detector.reason().to_string(),
                    topic_keys: vec![missing_topic.clone()],
                    triple_refs: graph_context
                        .triple_signals
                        .iter()
                        .filter(|triple| triple.object_key == format!("topic:{missing_topic}"))
                        .map(|triple| triple.triple_id.clone())
                        .collect(),
                    graph_confidence: signal.graph_confidence,
                    support_refs: vec![format!("coverage://{}", signal.page_node_key)],
                });
            }
        }
    }

    // The same real query can appear under more than one internal SERP/Voyage
    // family. The database owns one natural keyword identity per scope/query,
    // regardless of how many technical cluster_ref values suggested it.
    // Merge their evidence before persistence; keep the winner deterministic
    // even when provider rows arrive in a different order.
    // Scope is part of the natural identity. Identical keywords in two
    // independent sites must never merge their evidence or select one owner.
    let mut by_keyword = BTreeMap::<(String, String, u32), KeywordClusterState>::new();
    for candidate in keyword_clusters {
        let natural = (
            candidate.scope_signature.clone(),
            candidate.seed_keyword.clone(),
            candidate.cluster_version,
        );
        match by_keyword.entry(natural) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(candidate);
            }
            std::collections::btree_map::Entry::Occupied(mut entry) => {
                let previous = entry.get();
                let higher_confidence = candidate
                    .graph_confidence
                    .total_cmp(&previous.graph_confidence)
                    .is_gt();
                let same_confidence = candidate
                    .graph_confidence
                    .total_cmp(&previous.graph_confidence)
                    .is_eq();
                let mut merged = if higher_confidence
                    || (same_confidence && candidate.cluster_key < previous.cluster_key)
                {
                    candidate.clone()
                } else {
                    previous.clone()
                };
                merged
                    .topic_keys
                    .extend(previous.topic_keys.iter().cloned());
                merged
                    .topic_keys
                    .extend(candidate.topic_keys.iter().cloned());
                merged.topic_keys.sort();
                merged.topic_keys.dedup();
                merged
                    .triple_refs
                    .extend(previous.triple_refs.iter().cloned());
                merged
                    .triple_refs
                    .extend(candidate.triple_refs.iter().cloned());
                merged.triple_refs.sort();
                merged.triple_refs.dedup();
                merged
                    .support_refs
                    .extend(previous.support_refs.iter().cloned());
                merged
                    .support_refs
                    .extend(candidate.support_refs.iter().cloned());
                merged.support_refs.sort();
                merged.support_refs.dedup();
                entry.insert(merged);
            }
        }
    }

    OpportunityBuildOutputPayload {
        keyword_clusters: by_keyword.into_values().collect(),
        content_gaps,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use contracts::generated::alegria::temporal::v1::{
        GraphPlanningCoverageSignalState, GraphPlanningTopicSignalState,
        GraphPlanningTripleSignalState,
    };

    #[test]
    fn identical_keywords_in_different_scopes_are_never_merged() {
        let output = execute(&OpportunityBuildInputPayload {
            serp_patterns: ["site-a", "site-b"]
                .into_iter()
                .map(|scope| SerpPatternState {
                    scope_signature: scope.into(),
                    query: "furniture warranty".into(),
                    dominant_intent: "informational".into(),
                    reliability_score: 0.8,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(output.keyword_clusters.len(), 2);
        assert_eq!(output.keyword_clusters[0].scope_signature, "site-a");
        assert_eq!(output.keyword_clusters[1].scope_signature, "site-b");
        assert_ne!(
            output.keyword_clusters[0].cluster_key,
            output.keyword_clusters[1].cluster_key
        );
    }

    #[test]
    fn semantically_aligned_patterns_collapse_into_one_cluster() {
        let output = execute(&OpportunityBuildInputPayload {
            serp_patterns: vec![
                contracts::generated::alegria::temporal::v1::SerpPatternState {
                    scope_signature: "scope".to_string(),
                    query: "spain visa refusal guide".to_string(),
                    dominant_intent: "informational".to_string(),
                    reliability_score: 0.7,
                    ..Default::default()
                },
                contracts::generated::alegria::temporal::v1::SerpPatternState {
                    scope_signature: "scope".to_string(),
                    query: "spain visa refusal appeal".to_string(),
                    dominant_intent: "informational".to_string(),
                    reliability_score: 0.74,
                    ..Default::default()
                },
            ],
            graph_context: Some(GraphPlanningContextState {
                topic_signals: vec![GraphPlanningTopicSignalState {
                    topic_key: "visa_refusal_pain_point".to_string(),
                    topic_type: "pain_point".to_string(),
                    support_refs: vec!["section://1".to_string()],
                    graph_confidence: 0.86,
                }],
                ..Default::default()
            }),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(output.keyword_clusters.len(), 1);
        assert_eq!(
            output.keyword_clusters[0].reason_code,
            "graph_topic_family_merge"
        );
    }

    #[test]
    fn distinct_serp_families_cannot_duplicate_one_real_keyword() {
        use contracts::generated::alegria::temporal::v1::SerpPatternState;

        let patterns = vec![
            SerpPatternState {
                scope_signature: "same-scope".into(),
                query: "Виза в Испанию для белорусов".into(),
                dominant_intent: "informational".into(),
                evidence_ref: "cluster_ref:family-one".into(),
                reliability_score: 0.6,
                ..Default::default()
            },
            SerpPatternState {
                scope_signature: "same-scope".into(),
                query: "виза в испанию для белорусов".into(),
                dominant_intent: "commercial".into(),
                evidence_ref: "cluster_ref:family-two".into(),
                reliability_score: 0.9,
                ..Default::default()
            },
        ];
        let result = execute(&OpportunityBuildInputPayload {
            serp_patterns: patterns.clone(),
            ..Default::default()
        })
        .unwrap();
        let reversed = execute(&OpportunityBuildInputPayload {
            serp_patterns: patterns.into_iter().rev().collect(),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(result.keyword_clusters.len(), 1);
        assert_eq!(result.keyword_clusters, reversed.keyword_clusters);
        assert_eq!(result.keyword_clusters[0].dominant_intent, "commercial");
        assert_eq!(
            result.keyword_clusters[0].seed_keyword,
            "виза в испанию для белорусов"
        );
    }

    #[test]
    fn cluster_reference_is_not_exposed_as_keyword_and_ranking_is_stable() {
        fn build(patterns: Vec<(&str, f64)>) -> OpportunityBuildOutputPayload {
            execute(&OpportunityBuildInputPayload {
                serp_patterns: patterns.into_iter().map(|(query, score)| {
                    contracts::generated::alegria::temporal::v1::SerpPatternState {
                        scope_signature: "scope".to_string(),
                        query: query.to_string(),
                        dominant_intent: "informational".to_string(),
                        reliability_score: score,
                        evidence_ref: "cluster_ref:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".into(),
                        ..Default::default()
                    }
                }).collect(),
                ..Default::default()
            })
            .unwrap()
        }
        let queries = vec![
            ("туристическая виза в Испанию", 0.78),
            ("виза в Испанию для белорусов документы", 0.92),
        ];
        let result = build(queries.clone());
        let reversed = build(queries.into_iter().rev().collect());
        assert_eq!(result.keyword_clusters.len(), 1);
        assert_eq!(
            result.keyword_clusters[0].cluster_key,
            reversed.keyword_clusters[0].cluster_key
        );
        assert_eq!(
            result.keyword_clusters[0].seed_keyword,
            reversed.keyword_clusters[0].seed_keyword
        );
        assert_eq!(
            result.keyword_clusters[0].seed_keyword,
            "виза в испанию для белорусов документы"
        );
        assert_ne!(
            result.keyword_clusters[0].seed_keyword,
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
        );
    }

    #[test]
    fn representative_keeps_its_own_intent_and_confidence() {
        let mut input = OpportunityBuildInputPayload {
            serp_patterns: vec![
                SerpPatternState {
                    query: "furniture guide".into(),
                    dominant_intent: "informational".into(),
                    evidence_ref: "cluster_ref:woodwork".into(),
                    reliability_score: 0.4,
                    ..Default::default()
                },
                SerpPatternState {
                    query: "compare furniture prices".into(),
                    dominant_intent: "comparison".into(),
                    evidence_ref: "cluster_ref:woodwork".into(),
                    reliability_score: 0.9,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let forward = execute(&input).unwrap();
        input.serp_patterns.reverse();
        assert_eq!(forward, execute(&input).unwrap());
        let cluster = &forward.keyword_clusters[0];
        assert_eq!(cluster.seed_keyword, "compare furniture prices");
        assert_eq!(cluster.dominant_intent, "comparison");
        assert_eq!(cluster.graph_confidence, 0.9);
        assert!(forward.content_gaps.is_empty());
    }

    #[test]
    fn missing_topic_coverage_emits_graph_reasoned_gap() {
        let output = execute(&OpportunityBuildInputPayload {
            graph_context: Some(GraphPlanningContextState {
                coverage_signals: vec![GraphPlanningCoverageSignalState {
                    page_node_key: "page-a".to_string(),
                    keyword_cluster_key: "cluster-a".to_string(),
                    covered_topic_keys: vec!["topic_a".to_string()],
                    missing_topic_keys: vec!["topic_b".to_string()],
                    graph_confidence: 0.77,
                }],
                triple_signals: vec![GraphPlanningTripleSignalState {
                    triple_id: "triple-1".to_string(),
                    subject_key: "section:1".to_string(),
                    relation_type: "MENTIONS_TOPIC".to_string(),
                    object_key: "topic:topic_b".to_string(),
                    support_refs: vec!["section://1".to_string()],
                    graph_confidence: 0.81,
                }],
                ..Default::default()
            }),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(output.content_gaps.len(), 1);
        assert_eq!(
            output.content_gaps[0].reason_code,
            "graph_missing_topic_coverage"
        );
        assert_eq!(
            output.content_gaps[0].triple_refs,
            vec!["triple-1".to_string()]
        );
    }
}
