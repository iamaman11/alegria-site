use std::collections::{BTreeMap, BTreeSet};

use crate::truth_candidates::{
    contradiction_count, TruthAdjudicationDecision, TruthAdjudicationResult,
    TruthStructuredCandidate,
};

#[derive(Debug, Clone, Default)]
pub struct SourceGovernanceRecord {
    pub source_type: String,
    pub trust_level: i64,
    pub authority_class: String,
    pub independence_group_key: String,
    pub freshness_ttl_days: i32,
    pub override_eligible: bool,
}

pub fn adjudicate_truth_candidates_with_governance(
    candidates: &[TruthStructuredCandidate],
    source_registry: &BTreeMap<String, SourceGovernanceRecord>,
) -> TruthAdjudicationResult {
    if candidates.is_empty() {
        return TruthAdjudicationResult {
            overall_status: "rejected".to_string(),
            rejected_count: 1,
            decisions: vec![TruthAdjudicationDecision {
                rule_candidate_id: String::new(),
                decision: "rejected".to_string(),
                publish_admissibility: "not_admissible".to_string(),
                verification_method: "truth_governance@1".to_string(),
                adjudication_reason: "no_structured_candidates".to_string(),
            }],
            ..TruthAdjudicationResult::default()
        };
    }

    // The caller supplies one semantic identity and a separately loaded registry.
    // Unknown independence never becomes a new group just because a URL differs.
    let mut decisions = Vec::new();
    let mut structured = Vec::new();
    let unresolved_identity = candidates
        .iter()
        .any(|candidate| candidate.epistemic_status == "needs_hitl");

    for candidate in candidates {
        let status = candidate.epistemic_status.as_str();
        if !matches!(status, "structured" | "needs_hitl") {
            decisions.push(governance_decision(
                candidate,
                "rejected",
                "non_structured_input".to_string(),
            ));
        } else if unresolved_identity {
            decisions.push(governance_decision(
                candidate,
                "needs_hitl",
                "unresolved_semantic_identity_requires_hitl".to_string(),
            ));
        } else if let Some(reason) = freshness_or_completeness_block_reason(
            candidate.freshness_class.as_str(),
            candidate.completeness_class.as_str(),
        ) {
            decisions.push(governance_decision(candidate, "needs_hitl", reason));
        } else if !candidate.params.decimals_are_finite() {
            decisions.push(governance_decision(
                candidate,
                "needs_hitl",
                "nonfinite_candidate_values".to_string(),
            ));
        } else {
            structured.push(candidate);
        }
    }

    let signal_tiers = BTreeSet::from_iter(
        structured
            .iter()
            .map(|candidate| candidate.source_tier.clone())
            .filter(|tier| !tier.trim().is_empty()),
    );
    let authority_classes = BTreeSet::from_iter(structured.iter().map(|candidate| {
        source_registry
            .get(&candidate.source_key)
            .map(|record| record.authority_class.clone())
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| "unknown".to_string())
    }));
    let context = format!(
        "source_tiers={}; authority_classes={}",
        join_set(&signal_tiers),
        join_set(&authority_classes)
    );

    let contradiction_count = contradiction_count(structured.as_slice());
    let unique_independence_groups = structured
        .iter()
        .filter_map(|candidate| independence_group(candidate, source_registry))
        .collect::<BTreeSet<_>>();
    let missing_independence = structured
        .iter()
        .any(|candidate| independence_group(candidate, source_registry).is_none());
    let has_authoritative_support = structured.iter().any(|candidate| {
        source_registry
            .get(&candidate.source_key)
            .is_some_and(is_trusted_authority)
    });
    let existing_hold = decisions
        .iter()
        .any(|decision| decision.decision == "needs_hitl");

    let (status, reason, authority_override) = if contradiction_count > 0 {
        (
            "needs_hitl",
            format!("contradictory_structured_candidates; {context}"),
            false,
        )
    } else if existing_hold {
        (
            "needs_hitl",
            "unresolved_candidate_in_semantic_identity".to_string(),
            false,
        )
    } else if structured.len() > 1 && missing_independence {
        (
            "needs_hitl",
            format!("source_independence_not_attested; {context}"),
            false,
        )
    } else if unique_independence_groups.len() >= 2 {
        let reason = if has_authoritative_support {
            "independent_corroboration"
        } else {
            "weak_source_corroboration"
        };
        (
            if has_authoritative_support {
                "verified"
            } else {
                "needs_hitl"
            },
            format!(
                "{reason}; independence_groups={}; {context}",
                join_set(&unique_independence_groups)
            ),
            false,
        )
    } else if let [candidate] = structured.as_slice() {
        let governance = source_registry
            .get(&candidate.source_key)
            .cloned()
            .unwrap_or_default();
        if governance.override_eligible && is_trusted_authority(&governance) {
            (
                "verified",
                format!(
                    "single_authoritative_source_override; authority_class={}; freshness_ttl_days={}",
                    governance.authority_class, governance.freshness_ttl_days,
                ),
                true,
            )
        } else {
            let reason = if governance.override_eligible {
                if matches!(
                    governance.authority_class.as_str(),
                    "primary_authority" | "delegated_authority" | "official_publisher"
                ) {
                    format!(
                        "override_not_allowed_for_authority_tier; authority_class={}; trust_level={}",
                        governance.authority_class, governance.trust_level
                    )
                } else {
                    format!(
                        "override_not_allowed_for_authority_class; authority_class={}",
                        governance.authority_class
                    )
                }
            } else {
                format!("single_source_requires_corroboration; {context}")
            };
            ("needs_hitl", reason, false)
        }
    } else {
        (
            "needs_hitl",
            format!(
                "non_independent_corroboration; independence_group={}; {context}",
                join_set(&unique_independence_groups)
            ),
            false,
        )
    };

    for candidate in structured {
        let mut decision = governance_decision(candidate, status, reason.clone());
        if authority_override {
            decision.verification_method = "authority_override@1".to_string();
        }
        decisions.push(decision);
    }
    summarize_governance(decisions, contradiction_count)
}

fn governance_decision(
    candidate: &TruthStructuredCandidate,
    status: &str,
    reason: String,
) -> TruthAdjudicationDecision {
    TruthAdjudicationDecision {
        rule_candidate_id: candidate.rule_candidate_id.clone(),
        decision: status.to_string(),
        publish_admissibility: match status {
            "verified" => "admissible",
            "needs_hitl" => "needs_hitl",
            _ => "not_admissible",
        }
        .to_string(),
        verification_method: "truth_governance@1".to_string(),
        adjudication_reason: reason,
    }
}

fn summarize_governance(
    decisions: Vec<TruthAdjudicationDecision>,
    contradiction_count: usize,
) -> TruthAdjudicationResult {
    let verified_count = decisions
        .iter()
        .filter(|decision| decision.decision == "verified")
        .count();
    let needs_hitl_count = decisions
        .iter()
        .filter(|decision| decision.decision == "needs_hitl")
        .count();
    let rejected_count = decisions.len() - verified_count - needs_hitl_count;
    TruthAdjudicationResult {
        overall_status: if needs_hitl_count > 0 {
            "needs_hitl"
        } else if verified_count > 0 {
            "verified"
        } else {
            "rejected"
        }
        .to_string(),
        verified_count,
        needs_hitl_count,
        rejected_count,
        contradiction_count,
        decisions,
    }
}

fn independence_group(
    candidate: &TruthStructuredCandidate,
    registry: &BTreeMap<String, SourceGovernanceRecord>,
) -> Option<String> {
    registry
        .get(&candidate.source_key)
        .map(|record| record.independence_group_key.trim())
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn is_trusted_authority(source: &SourceGovernanceRecord) -> bool {
    // Tier 5 is the original government/primary registry classification;
    // delegated VFS/official publishers are registered at tier 4. A curator
    // may lower that numeric tier without rewriting the source_type/class.
    // A class label by itself never grants authoritative verification.
    match source.authority_class.as_str() {
        "primary_authority" => source.trust_level >= 5,
        "delegated_authority" | "official_publisher" => source.trust_level >= 4,
        _ => false,
    }
}

fn freshness_or_completeness_block_reason(
    freshness_class: &str,
    completeness_class: &str,
) -> Option<String> {
    if freshness_class != "fresh" {
        return Some(format!(
            "freshness_block; freshness_class={freshness_class}"
        ));
    }
    if completeness_class != "complete" {
        return Some(format!(
            "completeness_block; completeness_class={completeness_class}"
        ));
    }
    None
}

fn join_set(values: &BTreeSet<String>) -> String {
    if values.is_empty() {
        "none".to_string()
    } else {
        values.iter().cloned().collect::<Vec<_>>().join(",")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::truth_candidates::TruthParamValue;

    fn candidate(id: &str, source_key: &str, amount: i64) -> TruthStructuredCandidate {
        TruthStructuredCandidate {
            rule_candidate_id: id.to_string(),
            context_key: "ctx".to_string(),
            role: "FEE_ITEM".to_string(),
            concept_canonical_key: "consular_fee".to_string(),
            params: TruthParamValue::Object(BTreeMap::from([
                (
                    "amount".to_string(),
                    TruthParamValue::Decimal(amount as f64),
                ),
                (
                    "currency".to_string(),
                    TruthParamValue::Text("EUR".to_string()),
                ),
            ])),
            source_key: source_key.to_string(),
            source_tier: "government".to_string(),
            confidence: 0.9,
            freshness_class: "fresh".to_string(),
            completeness_class: "complete".to_string(),
            evidence_quote: "Consular fee".to_string(),
            epistemic_status: "structured".to_string(),
        }
    }

    #[test]
    fn near_decimal_conflict_blocks_governance_auto_verification() {
        let registry = BTreeMap::from([
            (
                "a".to_string(),
                SourceGovernanceRecord {
                    authority_class: "primary_authority".to_string(),
                    independence_group_key: "gov-a".to_string(),
                    ..SourceGovernanceRecord::default()
                },
            ),
            (
                "b".to_string(),
                SourceGovernanceRecord {
                    authority_class: "delegated_authority".to_string(),
                    independence_group_key: "gov-b".to_string(),
                    ..SourceGovernanceRecord::default()
                },
            ),
        ]);
        let mut first = candidate("1", "a", 35);
        let mut second = candidate("2", "b", 35);
        first.params =
            TruthParamValue::object([("amount", TruthParamValue::Decimal(35.000000001))]);
        second.params =
            TruthParamValue::object([("amount", TruthParamValue::Decimal(35.000000002))]);

        let result = adjudicate_truth_candidates_with_governance(&[first, second], &registry);
        assert_eq!(result.overall_status, "needs_hitl");
        assert_eq!(result.contradiction_count, 1);
        assert!(result.decisions.iter().all(|decision| {
            decision.decision == "needs_hitl"
                && decision
                    .adjudication_reason
                    .contains("contradictory_structured_candidates")
        }));
    }

    #[test]
    fn independent_sources_verify() {
        let registry = BTreeMap::from([
            (
                "a".to_string(),
                SourceGovernanceRecord {
                    authority_class: "primary_authority".to_string(),
                    trust_level: 5,
                    independence_group_key: "gov-a".to_string(),
                    ..SourceGovernanceRecord::default()
                },
            ),
            (
                "b".to_string(),
                SourceGovernanceRecord {
                    authority_class: "delegated_authority".to_string(),
                    trust_level: 4,
                    independence_group_key: "gov-b".to_string(),
                    ..SourceGovernanceRecord::default()
                },
            ),
        ]);
        let result = adjudicate_truth_candidates_with_governance(
            &[candidate("1", "a", 80), candidate("2", "b", 80)],
            &registry,
        );
        assert_eq!(result.overall_status, "verified");
    }

    #[test]
    fn curator_downgrade_removes_authoritative_corroboration_even_with_primary_class() {
        let registry = BTreeMap::from([
            (
                "a".to_string(),
                SourceGovernanceRecord {
                    source_type: "government".to_string(),
                    authority_class: "primary_authority".to_string(),
                    trust_level: 1, // explicit curator downgrade from 5
                    independence_group_key: "gov-a".to_string(),
                    ..SourceGovernanceRecord::default()
                },
            ),
            (
                "b".to_string(),
                SourceGovernanceRecord {
                    source_type: "editorial".to_string(),
                    authority_class: "editorial".to_string(),
                    trust_level: 3,
                    independence_group_key: "media-b".to_string(),
                    ..SourceGovernanceRecord::default()
                },
            ),
        ]);
        let result = adjudicate_truth_candidates_with_governance(
            &[candidate("1", "a", 80), candidate("2", "b", 80)],
            &registry,
        );
        assert_eq!(result.overall_status, "needs_hitl");
        assert!(result.decisions.iter().all(|decision| decision
            .adjudication_reason
            .contains("weak_source_corroboration")));
    }

    #[test]
    fn curator_downgrade_removes_single_primary_override() {
        let registry = BTreeMap::from([(
            "a".to_string(),
            SourceGovernanceRecord {
                source_type: "government".to_string(),
                authority_class: "primary_authority".to_string(),
                trust_level: 1,
                override_eligible: true,
                ..SourceGovernanceRecord::default()
            },
        )]);
        let result =
            adjudicate_truth_candidates_with_governance(&[candidate("1", "a", 80)], &registry);
        assert_eq!(result.overall_status, "needs_hitl");
        assert!(result.decisions[0]
            .adjudication_reason
            .contains("override_not_allowed_for_authority_tier"));
    }

    #[test]
    fn two_independent_authoritative_sources_cannot_verify_conflicting_fees() {
        let registry = BTreeMap::from([
            (
                "a".to_string(),
                SourceGovernanceRecord {
                    authority_class: "primary_authority".to_string(),
                    independence_group_key: "gov-a".to_string(),
                    override_eligible: true,
                    ..SourceGovernanceRecord::default()
                },
            ),
            (
                "b".to_string(),
                SourceGovernanceRecord {
                    authority_class: "delegated_authority".to_string(),
                    independence_group_key: "gov-b".to_string(),
                    override_eligible: true,
                    ..SourceGovernanceRecord::default()
                },
            ),
        ]);
        let verdict = adjudicate_truth_candidates_with_governance(
            &[candidate("1", "a", 80), candidate("2", "b", 120)],
            &registry,
        );
        assert_eq!(verdict.overall_status, "needs_hitl");
        assert_eq!(verdict.verified_count, 0);
        assert_eq!(verdict.contradiction_count, 1);
        assert!(verdict
            .decisions
            .iter()
            .all(|decision| { decision.publish_admissibility != "admissible" }));
    }

    #[test]
    fn unresolved_scope_prevents_independent_officials_from_verifying_global_fact() {
        let registry = BTreeMap::from([
            (
                "a".to_string(),
                SourceGovernanceRecord {
                    authority_class: "primary_authority".to_string(),
                    independence_group_key: "official-a".to_string(),
                    ..SourceGovernanceRecord::default()
                },
            ),
            (
                "b".to_string(),
                SourceGovernanceRecord {
                    authority_class: "delegated_authority".to_string(),
                    independence_group_key: "official-b".to_string(),
                    ..SourceGovernanceRecord::default()
                },
            ),
        ]);
        let mut scoped = candidate("scoped", "a", 120);
        scoped.epistemic_status = "needs_hitl".to_string();
        let result = adjudicate_truth_candidates_with_governance(
            &[
                candidate("global-a", "a", 80),
                candidate("global-b", "b", 80),
                scoped,
            ],
            &registry,
        );
        assert_eq!(result.overall_status, "needs_hitl");
        assert_eq!(result.verified_count, 0);
        assert_eq!(result.needs_hitl_count, 3);
        assert!(result
            .decisions
            .iter()
            .all(|decision| { decision.publish_admissibility == "needs_hitl" }));
    }

    #[test]
    fn unresolved_semantic_identity_preserves_rejected_decision() {
        let mut scoped = candidate("scoped", "a", 120);
        scoped.epistemic_status = "needs_hitl".to_string();
        let mut fabricated = candidate("fabricated", "b", 80);
        fabricated.epistemic_status = "rejected".to_string();
        let result = adjudicate_truth_candidates_with_governance(
            &[candidate("global", "a", 80), scoped, fabricated],
            &BTreeMap::new(),
        );
        assert_eq!(result.verified_count, 0);
        assert_eq!(result.needs_hitl_count, 2);
        assert_eq!(result.rejected_count, 1);
        assert_eq!(
            result
                .decisions
                .iter()
                .find(|d| d.rule_candidate_id == "fabricated")
                .unwrap()
                .publish_admissibility,
            "not_admissible"
        );
    }

    #[test]
    fn non_independent_same_group_needs_hitl() {
        let registry = BTreeMap::from([
            (
                "a".to_string(),
                SourceGovernanceRecord {
                    authority_class: "primary_authority".to_string(),
                    independence_group_key: "shared-gov".to_string(),
                    ..SourceGovernanceRecord::default()
                },
            ),
            (
                "b".to_string(),
                SourceGovernanceRecord {
                    authority_class: "official_publisher".to_string(),
                    independence_group_key: "shared-gov".to_string(),
                    ..SourceGovernanceRecord::default()
                },
            ),
        ]);
        let result = adjudicate_truth_candidates_with_governance(
            &[candidate("1", "a", 80), candidate("2", "b", 80)],
            &registry,
        );
        assert_eq!(result.overall_status, "needs_hitl");
        assert!(result.decisions[0]
            .adjudication_reason
            .contains("non_independent_corroboration"));
    }

    #[test]
    fn authoritative_single_source_override_verifies() {
        let registry = BTreeMap::from([(
            "a".to_string(),
            SourceGovernanceRecord {
                authority_class: "primary_authority".to_string(),
                trust_level: 5,
                override_eligible: true,
                freshness_ttl_days: 14,
                ..SourceGovernanceRecord::default()
            },
        )]);
        let result =
            adjudicate_truth_candidates_with_governance(&[candidate("1", "a", 80)], &registry);
        assert_eq!(result.overall_status, "verified");
        assert_eq!(
            result.decisions[0].verification_method,
            "authority_override@1"
        );
    }

    #[test]
    fn weak_source_corroboration_does_not_verify() {
        let registry = BTreeMap::from([
            (
                "a".to_string(),
                SourceGovernanceRecord {
                    source_type: "editorial".to_string(),
                    trust_level: 2,
                    authority_class: "editorial".to_string(),
                    independence_group_key: "media-a".to_string(),
                    ..SourceGovernanceRecord::default()
                },
            ),
            (
                "b".to_string(),
                SourceGovernanceRecord {
                    source_type: "forum".to_string(),
                    trust_level: 1,
                    authority_class: "forum".to_string(),
                    independence_group_key: "forum-b".to_string(),
                    ..SourceGovernanceRecord::default()
                },
            ),
        ]);
        let result = adjudicate_truth_candidates_with_governance(
            &[candidate("1", "a", 80), candidate("2", "b", 80)],
            &registry,
        );
        assert_eq!(result.overall_status, "needs_hitl");
        assert!(result.decisions.iter().all(|decision| decision
            .adjudication_reason
            .contains("weak_source_corroboration")));
    }

    #[test]
    fn stale_candidate_is_blocked_before_verification() {
        let registry = BTreeMap::from([(
            "a".to_string(),
            SourceGovernanceRecord {
                authority_class: "primary_authority".to_string(),
                independence_group_key: "gov-a".to_string(),
                ..SourceGovernanceRecord::default()
            },
        )]);
        let mut stale = candidate("1", "a", 80);
        stale.freshness_class = "stale".to_string();
        let result = adjudicate_truth_candidates_with_governance(&[stale], &registry);
        assert_eq!(result.overall_status, "needs_hitl");
        assert!(result.decisions[0]
            .adjudication_reason
            .contains("freshness_block; freshness_class=stale"));
    }

    #[test]
    fn override_is_denied_for_non_authoritative_source_class() {
        let registry = BTreeMap::from([(
            "a".to_string(),
            SourceGovernanceRecord {
                authority_class: "editorial".to_string(),
                override_eligible: true,
                ..SourceGovernanceRecord::default()
            },
        )]);
        let result =
            adjudicate_truth_candidates_with_governance(&[candidate("1", "a", 80)], &registry);
        assert_eq!(result.overall_status, "needs_hitl");
        assert!(result.decisions[0]
            .adjudication_reason
            .contains("override_not_allowed_for_authority_class"));
    }
    #[test]
    fn missing_independence_never_becomes_an_independent_source() {
        let mut registry = BTreeMap::from([(
            "a".to_string(),
            SourceGovernanceRecord {
                authority_class: "primary_authority".to_string(),
                trust_level: 5,
                independence_group_key: "registered-group".to_string(),
                ..SourceGovernanceRecord::default()
            },
        )]);
        let candidates = [candidate("1", "a", 80), candidate("2", "b", 80)];
        for missing_record in [true, false] {
            if !missing_record {
                registry.insert(
                    "b".to_string(),
                    SourceGovernanceRecord {
                        authority_class: "official_publisher".to_string(),
                        trust_level: 4,
                        ..SourceGovernanceRecord::default()
                    },
                );
            }
            let result = adjudicate_truth_candidates_with_governance(&candidates, &registry);
            assert_eq!(result.verified_count, 0);
            assert_eq!(result.needs_hitl_count, 2);
            assert!(result.decisions.iter().all(|decision| decision
                .adjudication_reason
                .contains("source_independence_not_attested")));
        }
    }

    #[test]
    fn held_candidate_blocks_group_and_override_preserves_every_decision() {
        let registry = BTreeMap::from([
            (
                "a".to_string(),
                SourceGovernanceRecord {
                    authority_class: "primary_authority".to_string(),
                    trust_level: 5,
                    independence_group_key: "a".to_string(),
                    override_eligible: true,
                    ..SourceGovernanceRecord::default()
                },
            ),
            (
                "b".to_string(),
                SourceGovernanceRecord {
                    authority_class: "official_publisher".to_string(),
                    trust_level: 4,
                    independence_group_key: "b".to_string(),
                    ..SourceGovernanceRecord::default()
                },
            ),
        ]);
        let a = candidate("a", "a", 80);
        let b = candidate("b", "b", 80);
        let mut held = candidate("held", "c", 120);
        held.freshness_class = "stale".to_string();
        let result = adjudicate_truth_candidates_with_governance(
            &[a.clone(), b, held],
            &registry,
        );
        assert_eq!(result.verified_count, 0);
        assert_eq!(result.needs_hitl_count, 3);
        assert_eq!(result.decisions.len(), 3);

        let mut rejected = candidate("rejected", "c", 120);
        rejected.epistemic_status = "rejected".to_string();
        let result = adjudicate_truth_candidates_with_governance(
            &[a, rejected],
            &registry,
        );
        assert_eq!(result.overall_status, "verified");
        assert_eq!(result.verified_count, 1);
        assert_eq!(result.rejected_count, 1);
        assert_eq!(result.decisions.len(), 2);
    }

}
