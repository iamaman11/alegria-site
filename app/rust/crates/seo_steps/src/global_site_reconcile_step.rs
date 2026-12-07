use contracts::generated::alegria::temporal::v1::{
    GlobalSiteReconcileInputPayload, GlobalSiteReconcileOutputPayload,
};
use primitives::errors::DomainError;

pub fn execute(
    input: &GlobalSiteReconcileInputPayload,
) -> Result<GlobalSiteReconcileOutputPayload, DomainError> {
    planning_contracts::global_reconcile::execute(
        input,
        Some(&|blueprint, verified_support| {
            let support = crate::page_wire::page_verified_support(blueprint, verified_support);
            (
                crate::page_wire::missing_required_factual_roles(blueprint, &support),
                support.into_iter().map(|entry| entry.support_ref).collect(),
            )
        }),
    )
}

#[cfg(test)]
use contracts::generated::alegria::temporal::v1::ContentGapState;
#[cfg(test)]
use contracts::generated::alegria::temporal::v1::LinkRecommendationState;
#[cfg(test)]
use contracts::generated::alegria::temporal::v1::PageNodeState;

#[cfg(test)]
mod tests {
    use super::*;
    use contracts::generated::alegria::temporal::v1::{
        GraphPlanningContextState, GraphPlanningCoverageSignalState, LinkRecommendInputPayload,
        PageBlueprintState, SeoVerifiedFactSupportState,
    };

    #[test]
    fn reconcile_preserves_arbitrary_explicit_site_branches() {
        let page = |key: &str, parent: &str, depth| PageNodeState {
            page_node_key: key.into(),
            scope_signature: "shop".into(),
            page_type_key: "detail_page".into(),
            lifecycle_state: "planned".into(),
            canonical_slug: key.into(),
            canonical_url_path: format!("/{key}/"),
            parent_page_node_key: parent.into(),
            hierarchy_depth: depth,
            ..Default::default()
        };
        let mut input = GlobalSiteReconcileInputPayload {
            page_nodes: vec![
                page("furniture", "", 1),
                page("warranty", "furniture", 2),
                page("hardware", "warranty", 3),
                page("delivery", "", 1),
            ],
            ..Default::default()
        };
        let result = execute(&input).unwrap();
        for (before, after) in input.page_nodes.iter().zip(&result.page_nodes) {
            assert_eq!(before.parent_page_node_key, after.parent_page_node_key);
            assert_eq!(before.hierarchy_depth, after.hierarchy_depth);
            assert_eq!(after.menu_group, "site");
        }
        assert_eq!(result.updated_link_count, 4);
        assert!(result.link_recommendations.iter().all(|link| {
            link.required_flag
                && link.source_page_key != "delivery"
                && link.target_page_key != "delivery"
        }));
        input.page_nodes[0].parent_page_node_key = "hardware".into();
        assert!(execute(&input).is_err());
    }

    #[test]
    fn structural_links_have_one_domain_key_and_reconcile_respects_needs_rebuild() {
        let page = |key: &str, page_type: &str, state: &str| PageNodeState {
            page_node_key: key.into(),
            scope_signature: "scope".into(),
            page_type_key: page_type.into(),
            lifecycle_state: state.into(),
            canonical_slug: key.into(),
            canonical_url_path: format!("/visa/{key}/"),
            ..Default::default()
        };
        let pages = vec![
            page("hub", "hub_page", "planned"),
            PageNodeState {
                parent_page_node_key: "hub".into(),
                ..page("detail", "detail_page", "planned")
            },
        ];
        let recommendations = crate::link_recommend_step::execute(&LinkRecommendInputPayload {
            page_nodes: pages.clone(),
            ..Default::default()
        })
        .link_recommendations;
        let result = execute(&GlobalSiteReconcileInputPayload {
            page_nodes: pages.clone(),
            link_recommendations: recommendations.clone(),
            ..Default::default()
        })
        .unwrap();
        for expected in recommendations.iter().filter(|link| link.required_flag) {
            let canonical = result
                .link_recommendations
                .iter()
                .filter(|actual| {
                    actual.source_page_key == expected.source_page_key
                        && actual.target_page_key == expected.target_page_key
                })
                .collect::<Vec<_>>();
            assert_eq!(canonical.len(), 1);
            assert_eq!(
                canonical[0].link_recommendation_key,
                expected.link_recommendation_key
            );
            assert_eq!(canonical[0].link_role, expected.link_role);
            assert_eq!(canonical[0].anchor_strategy, expected.anchor_strategy);
        }
        assert!(result
            .link_recommendations
            .iter()
            .all(|link| link.reason_code != "global_site_reconcile"));

        let mut rebuilding = pages;
        rebuilding[1].lifecycle_state = "needs_rebuild".into();
        let blocked = execute(&GlobalSiteReconcileInputPayload {
            page_nodes: rebuilding,
            link_recommendations: recommendations,
            ..Default::default()
        })
        .unwrap();
        assert!(blocked.link_recommendations.is_empty());
        assert_eq!(blocked.updated_link_count, 0);
    }

    #[test]
    fn superseded_links_expire_in_domain_output_but_active_link_count_is_unchanged() {
        let current = LinkRecommendationState {
            link_recommendation_key: "current-link".into(),
            source_page_key: "a".into(),
            target_page_key: "b".into(),
            status: "candidate".into(),
            score: 0.9,
            ..Default::default()
        };
        let prior = LinkRecommendationState {
            link_recommendation_key: "prior-link".into(),
            status: "accepted".into(),
            ..current.clone()
        };
        let outside_scope = LinkRecommendationState {
            link_recommendation_key: "outside-scope".into(),
            target_page_key: "other".into(),
            ..prior.clone()
        };
        let output = execute(&GlobalSiteReconcileInputPayload {
            page_nodes: ["a", "b"]
                .into_iter()
                .map(|key| PageNodeState {
                    page_node_key: key.into(),
                    canonical_url_path: format!("/{key}/"),
                    lifecycle_state: "planned".into(),
                    ..Default::default()
                })
                .collect(),
            link_recommendations: vec![current],
            graph_context: Some(GraphPlanningContextState {
                link_recommendations: vec![prior, outside_scope],
                ..Default::default()
            }),
            ..Default::default()
        })
        .unwrap();

        assert_eq!(output.updated_link_count, 1);
        assert!(output.link_recommendations.iter().any(|link| {
            link.link_recommendation_key == "current-link" && link.status == "candidate"
        }));
        assert!(output.link_recommendations.iter().any(|link| {
            link.link_recommendation_key == "prior-link" && link.status == "expired"
        }));
        assert!(output
            .link_recommendations
            .iter()
            .all(|link| link.link_recommendation_key != "outside-scope"));
    }

    #[test]
    fn restored_page_evidence_resolves_prior_gap_but_does_not_resolve_unrelated_gaps() {
        let previous = ContentGapState {
            content_gap_key: "previous-gap".into(),
            scope_signature: "scope".into(),
            page_node_key: "documents".into(),
            missing_topic: "documents".into(),
            status: "open".into(),
            reason_code: "page_missing_verified_support".into(),
            ..Default::default()
        };
        let unrelated = ContentGapState {
            content_gap_key: "unrelated-gap".into(),
            reason_code: "global_reconcile_missing_topic".into(),
            ..previous.clone()
        };
        let output = execute(&GlobalSiteReconcileInputPayload {
            page_nodes: vec![PageNodeState {
                page_node_key: "documents".into(),
                blueprint_key: "doc".into(),
                scope_signature: "scope".into(),
                canonical_url_path: "/documents/".into(),
                page_type_key: "detail_page".into(),
                lifecycle_state: "planned".into(),
                ..Default::default()
            }],
            page_blueprints: vec![PageBlueprintState {
                blueprint_key: "doc".into(),
                required_sections: vec!["overview".into(), "documents".into()],
                ..Default::default()
            }],
            verified_support: vec![SeoVerifiedFactSupportState {
                support_ref: "verified-document".into(),
                fragment_text: "Verified document requirements".into(),
                role_type: "document_required".into(),
                freshness_class: "fresh".into(),
                ..Default::default()
            }],
            graph_context: Some(GraphPlanningContextState {
                content_gaps: vec![previous, unrelated],
                ..Default::default()
            }),
            ..Default::default()
        })
        .unwrap();

        assert_eq!(output.page_nodes[0].lifecycle_state, "planned");
        assert_eq!(output.content_gaps.len(), 1);
        assert_eq!(output.content_gaps[0].content_gap_key, "previous-gap");
        assert_eq!(output.content_gaps[0].status, "resolved");
    }

    #[test]
    fn emits_graph_backed_missing_topic_gap_without_upgrading_page_state() {
        let output = execute(&GlobalSiteReconcileInputPayload {
            page_blueprints: Vec::new(),
            verified_support: Vec::new(),
            graph_context: Some(
                contracts::generated::alegria::temporal::v1::GraphPlanningContextState {
                    coverage_signals: vec![GraphPlanningCoverageSignalState {
                        page_node_key: "detail".to_string(),
                        keyword_cluster_key: "cluster-a".to_string(),
                        covered_topic_keys: vec!["topic_a".to_string()],
                        missing_topic_keys: vec!["topic_b".to_string()],
                        graph_confidence: 0.73,
                    }],
                    ..Default::default()
                },
            ),
            page_nodes: vec![
                PageNodeState {
                    page_node_key: "country".to_string(),
                    scope_signature: "scope".to_string(),
                    page_type_key: "country_hub_page".to_string(),
                    lifecycle_state: "planned".to_string(),
                    ..Default::default()
                },
                PageNodeState {
                    page_node_key: "hub".to_string(),
                    scope_signature: "scope".to_string(),
                    page_type_key: "hub_page".to_string(),
                    lifecycle_state: "planned".to_string(),
                    ..Default::default()
                },
                PageNodeState {
                    page_node_key: "detail".to_string(),
                    scope_signature: "scope".to_string(),
                    page_type_key: "detail_page".to_string(),
                    lifecycle_state: "planned".to_string(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        })
        .unwrap();
        assert_eq!(output.content_gaps.len(), 1);
        assert_eq!(
            output.content_gaps[0].reason_code,
            "global_reconcile_missing_topic"
        );
        assert!(output
            .page_nodes
            .iter()
            .all(|page| page.lifecycle_state == "planned"));
    }
}

#[cfg(test)]
mod actual_coverage_tests {
    use super::*;
    use contracts::generated::alegria::temporal::v1::{
        PageBlueprintState, SeoVerifiedFactSupportState,
    };

    #[test]
    fn missing_and_duplicate_evidence_are_real_gaps_not_publishable_pages() {
        let page = |key: &str, blueprint: &str| PageNodeState {
            page_node_key: key.into(),
            blueprint_key: blueprint.into(),
            scope_signature: "scope".into(),
            page_type_key: "detail_page".into(),
            canonical_url_path: format!("/{key}/"),
            lifecycle_state: "planned".into(),
            ..Default::default()
        };
        let blueprint = |key: &str, role: &str| PageBlueprintState {
            blueprint_key: key.into(),
            required_sections: vec!["overview".into(), role.into()],
            ..Default::default()
        };
        let output = execute(&GlobalSiteReconcileInputPayload {
            page_nodes: vec![
                page("documents", "doc"),
                page("duplicate", "doc"),
                page("cost", "fee"),
                PageNodeState {
                    page_type_key: "hub_page".into(),
                    ..page("summary", "doc")
                },
            ],
            page_blueprints: vec![blueprint("doc", "documents"), blueprint("fee", "fees")],
            verified_support: vec![SeoVerifiedFactSupportState {
                support_ref: "verified".into(),
                fragment_text: "Document required".into(),
                role_type: "document_required".into(),
                freshness_class: "fresh".into(),
                ..Default::default()
            }],
            ..Default::default()
        })
        .unwrap();
        assert_eq!(
            output
                .page_nodes
                .iter()
                .filter(|page| page.lifecycle_state == "blocked")
                .count(),
            2
        );
        assert!(output
            .content_gaps
            .iter()
            .any(|gap| gap.page_node_key == "cost" && gap.missing_topic == "fees"));
        assert!(output
            .content_gaps
            .iter()
            .any(|gap| gap.page_node_key == "duplicate"
                && gap.reason_code == "page_duplicate_verified_evidence"));
        assert!(output
            .page_nodes
            .iter()
            .any(|page| page.page_node_key == "summary" && page.lifecycle_state == "planned"));
        assert!(output
            .link_recommendations
            .iter()
            .all(|link| link.target_page_key != "duplicate" && link.target_page_key != "cost"));
    }
}
