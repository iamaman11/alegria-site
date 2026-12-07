//! Independent, versioned source-owner contracts for pure SEO decisions.
//!
//! These owner DTOs intentionally do not replace permissive historical
//! Temporal V1 protobuf payloads. They are strict, directly schema-generatable
//! boundaries for a separately deployed owner Child/ValidateOnly adapter.
//! Registration here never creates a route, grants source authority, or starts
//! a provider effect. A new owner release does not require editing the DAG.

use operation_protocol::{ContractCatalog, PlanError};

mod editorial;
mod planning;
mod procedural;
mod search_demand;

pub use editorial_core::cms_review_contracts::{
    CheckCmsReviewDecision, CmsCheckedDecisionV1, CmsDecisionCheckInputV1,
};
use editorial_core::owner_pure_operations::{canonical_editorial_role, pure_contract};
    AssembleEditorialDraft, EditorialAssemblyBlockV1, EditorialAssemblyBriefV1,
    EditorialAssemblyFailureV1, EditorialAssemblyInputV1, EditorialAssemblyOutputV1,
    EditorialAssemblySectionV1, EditorialAssemblyStatusV1, EditorialContractEvidenceV1,
    EditorialDraftInputV1, EditorialNormalizationFailureV1, EditorialNormalizedRevisionV1,
    EditorialPageAdmissibilityIssueV1, EditorialPageAdmissibilityOutputV1,
    EditorialPageAdmissibilityStatusV1, EditorialQualityPolicyV1, NormalizeEditorialDraft,
};
pub use operation_protocol::OwnerPureOperation;

pub use editorial::*;
pub use planning::*;
pub use procedural::*;
pub use search_demand::*;

/// The source owner's explicit, versioned contract list; it is not a
/// separately installed trusted route catalog or worker readiness proof.
pub fn owner_pure_contracts() -> Result<ContractCatalog, PlanError> {
    let mut catalog = ContractCatalog::default();
    catalog.register::<crate::design_spec::ValidateDesignSiteSpec>()?;
    catalog.register::<crate::quality_audit::AuditTechnicalQuality>()?;
    catalog.register::<crate::quality_audit::AuditBrowserQuality>()?;
    catalog.register::<crate::monitoring_series::CompareMonitoringSeries>()?;
    catalog.register::<ExtractProceduralRules>()?;
    catalog.register::<NormalizeSerpQueries>()?;
    catalog.register::<BuildSeoOpportunities>()?;
    catalog.register::<PrepareOpportunityInput>()?;
    catalog.register::<BuildInformationArchitecture>()?;
    catalog.register::<RecommendInternalLinks>()?;
    catalog.register::<crate::site_reconcile_operation::ReconcileSite>()?;
    catalog.register::<RedactEditorialPii>()?;
    catalog.register::<AssessEditorialContentContract>()?;
    catalog.register::<AssessEditorialDraftQuality>()?;
    catalog.register::<AssessEditorialPageAdmissibility>()?;
    catalog.register::<AssembleEditorialDraft>()?;
    catalog.register::<NormalizeEditorialDraft>()?;
    catalog.register::<CheckCmsReviewDecision>()?;
    catalog.register::<crate::publishing_operations::ValidatePublishingPreview>()?;
    catalog.register::<crate::publishing_operations::DetectPublishingRebuildImpact>()?;
    Ok(catalog)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use operation_protocol::{IdempotencyPolicy, Operation, OperationOwnerId};
    use schemars::JsonSchema;

    use super::*;

    fn typed_schema<T: JsonSchema>() {}

    #[test]
    fn pure_operations_have_real_strict_owner_dto_schema_bounds() {
        typed_schema::<ProceduralRulesInputV1>();
        typed_schema::<StrictEntityMentionV1>();
        typed_schema::<ProceduralRulesOutputV1>();
        typed_schema::<ProceduralRoleV1>();
        typed_schema::<SerpQueryNormalizeInputV1>();
        typed_schema::<SerpQueryNormalizeOutputV1>();
        typed_schema::<SerpNormalizeFailureV1>();
        typed_schema::<OpportunityBuildInputV1>();
        typed_schema::<OpportunityGraphContextV1>();
        typed_schema::<OpportunityBuildOutputV1>();
        typed_schema::<OpportunityBuildFailureV1>();
        typed_schema::<PrepareOpportunityInputFailureV1>();
        typed_schema::<IaBuildInputV1>();
        typed_schema::<IaBuildOutputV1>();
        typed_schema::<LinkPlanInputV1>();
        typed_schema::<LinkPlanOutputV1>();
        typed_schema::<PlanningFailureV1>();
        typed_schema::<EditorialPiiInputV1>();
        typed_schema::<EditorialPiiOutputV1>();
        typed_schema::<EditorialPiiFailureV1>();
        typed_schema::<EditorialContractInputV1>();
        typed_schema::<EditorialContractAssessmentV1>();
        typed_schema::<EditorialContractFailureV1>();
        typed_schema::<EditorialQualityInputV1>();
        typed_schema::<EditorialQualityAssessmentV1>();
        typed_schema::<EditorialQualityFailureV1>();
        typed_schema::<EditorialPageAdmissibilityInputV1>();
        typed_schema::<EditorialPageAdmissibilityOutputV1>();
        typed_schema::<EditorialPageAdmissibilityFailureV1>();
        typed_schema::<EditorialAssemblyInputV1>();
        typed_schema::<EditorialAssemblyOutputV1>();
        typed_schema::<EditorialAssemblyFailureV1>();
        typed_schema::<EditorialDraftInputV1>();
        typed_schema::<EditorialNormalizedRevisionV1>();
        typed_schema::<EditorialNormalizationFailureV1>();
        typed_schema::<crate::monitoring_series::MonitoringSeriesCompareInputV1>();
        typed_schema::<crate::monitoring_series::MonitoringSeriesAssessmentV1>();
        typed_schema::<crate::monitoring_series::MonitoringSeriesFailureV1>();
        for contract in [
            crate::monitoring_series::CompareMonitoringSeries::contract(),
            ExtractProceduralRules::contract(),
            NormalizeSerpQueries::contract(),
            BuildSeoOpportunities::contract(),
            PrepareOpportunityInput::contract(),
            BuildInformationArchitecture::contract(),
            RecommendInternalLinks::contract(),
            RedactEditorialPii::contract(),
            AssessEditorialContentContract::contract(),
            AssessEditorialDraftQuality::contract(),
            AssessEditorialPageAdmissibility::contract(),
            AssembleEditorialDraft::contract(),
            NormalizeEditorialDraft::contract(),
        ] {
            assert_eq!(contract.owner, OperationOwnerId::from("seo_steps"));
            assert_eq!(contract.idempotency, IdempotencyPolicy::Pure);
            assert!(contract.effects.is_empty());
            assert_eq!(contract.inputs.len(), 1);
            assert_eq!(contract.outputs.len(), 1);
            assert!(contract.fingerprint().is_ok());
        }
        let reconcile = crate::site_reconcile_operation::ReconcileSite::contract();
        assert_eq!(reconcile.owner, OperationOwnerId::from("seo_steps"));
        assert_eq!(reconcile.idempotency, IdempotencyPolicy::Pure);
        assert!(reconcile.effects.is_empty());
        assert_eq!(reconcile.inputs.len(), 3);
        assert_eq!(reconcile.outputs.len(), 1);
        let check = CheckCmsReviewDecision::contract();
        assert_eq!(check.owner, OperationOwnerId::from("seo_steps"));
        assert_eq!(check.idempotency, IdempotencyPolicy::Pure);
        assert!(check.effects.is_empty());
        assert_eq!(check.inputs.len(), 2);
        assert_eq!(check.outputs.len(), 1);
        assert_eq!(owner_pure_contracts().unwrap().contracts().count(), 20);
    }

    #[test]
    fn draft_normalization_preserves_content_and_is_idempotent() {
        use seo_domain::content_contract::operations::ContentBlockInput;
        use seo_domain::draft_quality::operations::{DraftQualityInput, DraftSectionInput};

        let mut input = EditorialDraftInputV1 {
            page_node_key: "kitchen".into(),
            draft_key: "draft-1".into(),
            title: "Kitchen warranty".into(),
            meta_description: "Warranty terms".into(),
            draft: DraftQualityInput {
                body_markdown: "# Kitchen warranty\r\n\r\n## Coverage\r\n\r\nFive years\r\n".into(),
                locale: "en".into(),
                truth_snapshot_ref: "snapshot-1".into(),
                schema_markup_json: String::new(),
                sections: vec![DraftSectionInput {
                    role: "overview".into(),
                    heading: "Coverage".into(),
                    body_markdown: "Five years".into(),
                    support_refs: vec!["source-1".into()],
                    required: true,
                }],
                expected_required_sections: vec!["overview".into()],
                blocks: vec![ContentBlockInput {
                    role: "overview".into(),
                    block_type: "incorrect".into(),
                    heading: "Coverage".into(),
                    markdown: "Five years".into(),
                    support_refs: vec!["source-1".into()],
                    required: true,
                }],
                claims: Vec::new(),
                traceability: Vec::new(),
                verified_support: Vec::new(),
                supported_fragments: Vec::new(),
            },
        };
        let output = NormalizeEditorialDraft::evaluate(&input).unwrap();
        assert_eq!(output.normalized.draft.blocks[0].block_type, "prose");
        assert_eq!(
            output.normalized.draft.body_markdown,
            "# Kitchen warranty\n\n## Coverage\n\nFive years\n"
        );
        assert_eq!(output.normalized.draft.claims, input.draft.claims);
        assert_eq!(
            output.normalized.draft.sections[0].support_refs,
            input.draft.sections[0].support_refs
        );
        assert_eq!(
            NormalizeEditorialDraft::evaluate(&output.normalized).unwrap(),
            output
        );
        input.draft.blocks[0].markdown = "Ten years".into();
        assert_eq!(
            NormalizeEditorialDraft::evaluate(&input),
            Err(EditorialNormalizationFailureV1::InconsistentContent)
        );
        input.draft.blocks[0].markdown = "Five years".into();
        input.draft.body_markdown.push_str("Undeclared content");
        assert_eq!(
            NormalizeEditorialDraft::evaluate(&input),
            Err(EditorialNormalizationFailureV1::InconsistentContent)
        );
    }

    #[test]
    fn draft_assembly_uses_explicit_sections_and_excludes_stale_support() {
        let mut input = EditorialAssemblyInputV1 {
            policy: EditorialQualityPolicyV1::ExistingTypedEditorial,
            brief: EditorialAssemblyBriefV1 {
                page_node_key: "kitchen".into(),
                title: "Kitchen warranty".into(),
                locale: "en".into(),
                target_audience: "Homeowners".into(),
                expertise_goal: "Explain warranty coverage".into(),
                sections: vec![EditorialAssemblySectionV1 {
                    role: "overview".into(),
                    heading: "Coverage".into(),
                    required: true,
                }],
                required_link_targets: Vec::new(),
            },
            support: vec![
                seo_domain::draft_quality::operations::VerifiedSupportInput {
                    support_ref: "source-1".into(),
                    fragment_text: "Five years".into(),
                    role_type: "warranty".into(),
                    freshness_class: "fresh".into(),
                    source_url: "https://example.test/warranty".into(),
                },
            ],
        };
        let output = AssembleEditorialDraft::evaluate(&input).unwrap();
        assert_eq!(output.status, EditorialAssemblyStatusV1::PlanPrepared);
        assert_eq!(output.blocks.len(), 1);
        assert_eq!(output.blocks[0].candidate_support_refs, vec!["source-1"]);
        assert_eq!(
            output.evidence_basis,
            EditorialContractEvidenceV1::CallerSupplied
        );
        input.support[0].freshness_class = "stale".into();
        let output = AssembleEditorialDraft::evaluate(&input).unwrap();
        assert_eq!(
            output.status,
            EditorialAssemblyStatusV1::MissingRequiredSupport
        );
        assert_eq!(output.missing_required_roles, vec!["overview"]);
        assert_eq!(output.excluded_support_refs, vec!["source-1"]);
        assert!(output.candidate_support.is_empty());
        input.support.push(input.support[0].clone());
        assert_eq!(
            AssembleEditorialDraft::evaluate(&input),
            Err(EditorialAssemblyFailureV1::InvalidSupportIdentity)
        );
    }

    #[test]
    fn page_admissibility_respects_policy_and_untrusted_assessments() {
        let mut input = EditorialPageAdmissibilityInputV1 {
            page_node_key: "kitchen".into(),
            revision_id: "revision-1".into(),
            lifecycle: EditorialPageLifecycleV1::Planned,
            canonical_slug: "kitchen".into(),
            canonical_url_path: "/kitchen/".into(),
            required_roles: vec!["overview".into()],
            support: vec![
                seo_domain::draft_quality::operations::VerifiedSupportInput {
                    support_ref: "source-1".into(),
                    fragment_text: "Five years".into(),
                    role_type: "warranty".into(),
                    freshness_class: "fresh".into(),
                    source_url: "https://example.test/warranty".into(),
                },
            ],
            gaps: Vec::new(),
            contract_assessment: EditorialContractAssessmentV1 {
                status: EditorialContractStatusV1::StructurallyConsistent,
                evidence_basis: EditorialContractEvidenceV1::CallerSupplied,
                missing_required_roles: Vec::new(),
                violations: Vec::new(),
            },
            quality_assessment: EditorialQualityAssessmentV1 {
                policy: EditorialQualityPolicyV1::ExistingTypedEditorial,
                status: EditorialQualityStatusV1::ConditionallyConsistent,
                evidence_basis: EditorialContractEvidenceV1::CallerSupplied,
                supported_claims: 1,
                unsupported_claims: 0,
                diagnostics: Vec::new(),
            },
        };
        let output = AssessEditorialPageAdmissibility::evaluate(&input).unwrap();
        assert_eq!(
            output.status,
            EditorialPageAdmissibilityStatusV1::ConditionallyEligible
        );
        assert_eq!(
            output.evidence_basis,
            EditorialContractEvidenceV1::CallerSupplied
        );
        input.support[0].freshness_class = "stale".into();
        let output = AssessEditorialPageAdmissibility::evaluate(&input).unwrap();
        assert_eq!(output.status, EditorialPageAdmissibilityStatusV1::Blocked);
        assert!(matches!(
            &output.issues[0],
            EditorialPageAdmissibilityIssueV1::PagePolicyBlocked { detail }
                if detail.contains("page_missing_verified_support")
        ));
        input.lifecycle = EditorialPageLifecycleV1::Deprecated;
        assert_eq!(
            AssessEditorialPageAdmissibility::evaluate(&input)
                .unwrap()
                .status,
            EditorialPageAdmissibilityStatusV1::Retired
        );
        input.quality_assessment.unsupported_claims = 1;
        assert_eq!(
            AssessEditorialPageAdmissibility::evaluate(&input),
            Err(EditorialPageAdmissibilityFailureV1::InconsistentAssessment)
        );
    }

    #[test]
    fn editorial_quality_is_conditional_and_retains_domain_diagnostics() {
        let mut input = EditorialQualityInputV1 {
            policy: EditorialQualityPolicyV1::ExistingTypedEditorial,
            draft: seo_domain::draft_quality::operations::DraftQualityInput {
                body_markdown: String::new(),
                locale: "en".into(),
                truth_snapshot_ref: String::new(),
                schema_markup_json: String::new(),
                sections: Vec::new(),
                expected_required_sections: vec!["warranty".into()],
                blocks: Vec::new(),
                claims: Vec::new(),
                traceability: Vec::new(),
                verified_support: Vec::new(),
                supported_fragments: Vec::new(),
            },
        };
        let result = AssessEditorialDraftQuality::evaluate(&input).unwrap();
        assert_eq!(result.status, EditorialQualityStatusV1::NeedsRevision);
        assert_eq!(
            result.evidence_basis,
            EditorialContractEvidenceV1::CallerSupplied
        );
        assert!(result
            .diagnostics
            .iter()
            .any(|d| d.code == "missing_required_sections"));
        assert!(result
            .diagnostics
            .iter()
            .any(|d| d.code == "missing_claim_ledger"));
        input.draft.expected_required_sections.clear();
        assert_eq!(
            AssessEditorialDraftQuality::evaluate(&input),
            Err(EditorialQualityFailureV1::InvalidBrief)
        );
    }

    #[test]
    fn editorial_contract_uses_explicit_brief_and_never_authenticates_evidence() {
        use seo_domain::content_contract::operations::{
            ContentBlockInput, ContentContractInput, EvidenceInput,
        };

        let evidence = EvidenceInput {
            validation_verdict: "supported".into(),
            traceability_label: "verified_fact".into(),
            support_refs: vec!["source-ref".into()],
        };
        let mut input = EditorialContractInputV1 {
            required_roles: vec!["warranty".into()],
            content: ContentContractInput {
                blocks: vec![ContentBlockInput {
                    role: "warranty".into(),
                    block_type: "prose".into(),
                    heading: "Kitchen warranty".into(),
                    markdown: "Five years".into(),
                    required: false,
                    support_refs: vec!["source-ref".into()],
                }],
                claims: vec![evidence.clone()],
                traceability: vec![evidence],
                links: Vec::new(),
                publish_links: None,
            },
        };
        let output = AssessEditorialContentContract::evaluate(&input).unwrap();
        assert_eq!(
            output.status,
            EditorialContractStatusV1::StructurallyConsistent
        );
        assert_eq!(
            output.evidence_basis,
            EditorialContractEvidenceV1::CallerSupplied
        );
        input.content.traceability.clear();
        let output = AssessEditorialContentContract::evaluate(&input).unwrap();
        assert_eq!(output.status, EditorialContractStatusV1::NeedsRevision);
        assert!(output
            .violations
            .iter()
            .any(|violation| violation.code == "unmatched_factual_support_ref"));
        input.required_roles.push("installation".into());
        let output = AssessEditorialContentContract::evaluate(&input).unwrap();
        assert_eq!(output.missing_required_roles, vec!["installation"]);
        input.required_roles.push("warranty".into());
        assert_eq!(
            AssessEditorialContentContract::evaluate(&input),
            Err(EditorialContractFailureV1::InvalidBrief)
        );
    }

    #[test]
    fn pii_redaction_is_independent_bounded_and_not_a_privacy_certificate() {
        let input = EditorialPiiInputV1 {
            text: "Kitchen warranty: 5 years. Email demo@example.test; passport no AB123456."
                .into(),
        };
        let output = RedactEditorialPii::evaluate(&input).unwrap();
        assert!(output.changed);
        assert!(output.text.contains("Kitchen warranty: 5 years."));
        assert!(output.text.contains("[redacted:email]"));
        assert!(output.text.contains("[redacted:passport]"));
        assert!(!output.text.contains("AB123456"));
        assert_eq!(
            output.coverage,
            EditorialPiiCoverageV1::EmailPhoneAndLabeledPassportPatterns
        );
        let again = RedactEditorialPii::evaluate(&EditorialPiiInputV1 {
            text: output.text.clone(),
        })
        .unwrap();
        assert!(!again.changed);
        assert_eq!(again.text, output.text);
        let empty = RedactEditorialPii::evaluate(&EditorialPiiInputV1 {
            text: String::new(),
        })
        .unwrap();
        assert!(!empty.changed);
        assert_eq!(
            RedactEditorialPii::evaluate(&EditorialPiiInputV1 {
                text: "x".repeat(MAX_EDITORIAL_PII_TEXT_BYTES + 1),
            }),
            Err(EditorialPiiFailureV1::InputTooLarge)
        );
    }

    #[test]
    fn planning_uses_explicit_scope_and_recommends_only_candidate_links() {
        let input = IaBuildInputV1 {
            scope: PlanningScopeV1 {
                market: "alegria-site".into(),
                locale: "ru-RU".into(),
                country_code: "ES".into(),
                visa_type: "tourist".into(),
                applicant_profile: "standard".into(),
                raw_scope_tuple: None,
                scope_signature: None,
            },
            keyword_clusters: Vec::new(),
        };
        let tree = BuildInformationArchitecture::evaluate(&input).unwrap();
        assert_eq!(tree.page_nodes.len(), 2);
        assert!(tree.cannibalization_conflicts.is_empty());
        assert_eq!(
            tree,
            BuildInformationArchitecture::evaluate(&input).unwrap()
        );
        let mut link_input = LinkPlanInputV1 {
            tree,
            max_optional_per_page: 2,
            topics_by_cluster: BTreeMap::new(),
        };
        let links = RecommendInternalLinks::evaluate(&link_input).unwrap();
        assert_eq!(links.links.len(), 2);
        assert!(links
            .links
            .iter()
            .all(|l| l.required && l.status == "candidate"));
        link_input.tree.page_nodes.reverse();
        assert_eq!(
            links,
            RecommendInternalLinks::evaluate(&link_input).unwrap()
        );
        link_input.tree.page_nodes[0].scope_signature = "foreign".into();
        assert!(RecommendInternalLinks::evaluate(&link_input)
            .unwrap()
            .links
            .is_empty());
        link_input.max_optional_per_page = 0;
        assert!(matches!(
            RecommendInternalLinks::evaluate(&link_input),
            Err(PlanningFailureV1::InvalidBudget)
        ));
        let mut invalid = input;
        invalid.scope.scope_signature = Some("forged".into());
        assert!(matches!(
            BuildInformationArchitecture::evaluate(&invalid),
            Err(PlanningFailureV1::InvalidScope)
        ));
    }

    #[test]
    fn independently_extracts_rules_from_typed_mentions() {
        let output = ExtractProceduralRules::evaluate(&ProceduralRulesInputV1 {
            section_id: "section".into(),
            raw_text: "unverified context".into(),
            mentions: vec![StrictEntityMentionV1 {
                raw_text: "80 EUR".into(),
                entity_type: "fee".into(),
                has_numeric: true,
                is_central: true,
                confidence: 0.9,
            }],
        })
        .unwrap();
        assert_eq!(output.rules.len(), 1);
        assert_eq!(output.rules[0].rule_key, "consular_fee");
        assert_eq!(output.rules[0].role_type, ProceduralRoleV1::MustPay);
        assert_eq!(output.rules[0].numeric_tokens, vec!["80 EUR"]);
    }

    #[test]
    fn independent_serp_normalizer_refuses_invalid_scope_and_empty_run() {
        let input = SerpQueryNormalizeInputV1 {
            run_id: "run".into(),
            query_batch_key: None,
            scope: None,
            queries: vec![" price  of visa ".into(), "price of visa".into()],
        };
        let output = NormalizeSerpQueries::evaluate(&input).unwrap();
        // The existing owner algorithm trims and lowercases, but does not
        // collapse internal repeated whitespace. Preserve that exact rule.
        assert_eq!(output.normalized_query_count, 2);
        assert_eq!(output.serp_patterns[0].query, "price  of visa");
        assert_eq!(output.serp_patterns[1].query, "price of visa");
        assert_eq!(output.serp_patterns[0].dominant_intent, "commercial");
        assert_eq!(NormalizeSerpQueries::evaluate(&input).unwrap(), output);

        let missing = SerpQueryNormalizeInputV1 {
            run_id: " ".into(),
            ..input.clone()
        };
        assert_eq!(
            NormalizeSerpQueries::evaluate(&missing),
            Err(SerpNormalizeFailureV1::MissingRunId)
        );

        let invalid = SerpQueryNormalizeInputV1 {
            scope: Some(PlanningScopeV1 {
                market: "alegria-site".into(),
                locale: "ru-RU".into(),
                country_code: "ES".into(),
                visa_type: "tourist".into(),
                applicant_profile: "standard".into(),
                raw_scope_tuple: Some("forged".into()),
                scope_signature: None,
            }),
            ..input
        };
        assert_eq!(
            NormalizeSerpQueries::evaluate(&invalid),
            Err(SerpNormalizeFailureV1::InvalidScope)
        );
    }

    #[test]
    fn normalized_serp_bridge_preserves_scope_and_rejects_forged_patterns() {
        let normalized = NormalizeSerpQueries::evaluate(&SerpQueryNormalizeInputV1 {
            run_id: "bridge-run".into(),
            query_batch_key: None,
            scope: None,
            queries: vec!["visa fee".into(), "visa fee".into(), "visa".into()],
        })
        .unwrap();
        let prepared = PrepareOpportunityInput::evaluate(&normalized).unwrap();
        assert_eq!(prepared.serp_patterns, normalized.serp_patterns);
        assert!(prepared.scope.is_none() && prepared.graph_context.is_none());
        let opportunities = BuildSeoOpportunities::evaluate(&prepared).unwrap();
        assert_eq!(opportunities.keyword_clusters.len(), 2);
        assert!(opportunities.keyword_clusters.iter().all(|cluster| {
            cluster.scope_signature == normalized.scope_signature
                && cluster.triple_refs.is_empty()
                && cluster.support_refs.is_empty()
        }));
        let mut wrong_count = normalized.clone();
        wrong_count.normalized_query_count += 1;
        assert!(matches!(
            PrepareOpportunityInput::evaluate(&wrong_count),
            Err(PrepareOpportunityInputFailureV1::CountMismatch)
        ));
        let mut wrong_scope = normalized.clone();
        wrong_scope.serp_patterns[0].scope_signature = "other".into();
        assert!(matches!(
            PrepareOpportunityInput::evaluate(&wrong_scope),
            Err(PrepareOpportunityInputFailureV1::InvalidPattern)
        ));
        let mut wrong_score = normalized.clone();
        wrong_score.serp_patterns[0].reliability_score = f64::NAN;
        assert!(matches!(
            PrepareOpportunityInput::evaluate(&wrong_score),
            Err(PrepareOpportunityInputFailureV1::InvalidPattern)
        ));
        let mut duplicate = normalized;
        duplicate.serp_patterns[1] = duplicate.serp_patterns[0].clone();
        assert!(matches!(
            PrepareOpportunityInput::evaluate(&duplicate),
            Err(PrepareOpportunityInputFailureV1::InvalidPattern)
        ));
    }

    #[test]
    fn opportunity_builder_uses_only_typed_serp_and_graph_signals() {
        let input = OpportunityBuildInputV1 {
            scope: None,
            serp_patterns: vec![NormalizedSerpPatternV1 {
                serp_pattern_key: "pattern".into(),
                query_batch_key: "batch".into(),
                scope_signature: "scope".into(),
                query: "spain visa refusal guide".into(),
                pattern_type: "query_intent".into(),
                dominant_intent: "informational".into(),
                reliability_score: 0.72,
                evidence_ref: "batch".into(),
                status: "active".into(),
            }],
            graph_context: Some(OpportunityGraphContextV1 {
                scope_signature: "scope".into(),
                topic_signals: vec![OpportunityTopicSignalV1 {
                    topic_key: "spain visa refusal guide".into(),
                    support_refs: vec!["section://1".into()],
                    graph_confidence: 0.86,
                }],
                triple_signals: vec![OpportunityTripleSignalV1 {
                    triple_id: "truth-triple".into(),
                    object_key: "topic:spain visa refusal guide".into(),
                }],
                coverage_signals: vec![OpportunityCoverageSignalV1 {
                    page_node_key: "page".into(),
                    missing_topic_keys: vec!["missing-topic".into()],
                    graph_confidence: 0.5,
                }],
                page_scopes: vec![OpportunityPageScopeV1 {
                    page_node_key: "page".into(),
                    scope_signature: "scope".into(),
                }],
            }),
        };
        let output = BuildSeoOpportunities::evaluate(&input).unwrap();
        assert_eq!(output.keyword_clusters.len(), 1);
        assert_eq!(
            output.keyword_clusters[0].reason_code,
            "graph_topic_family_merge"
        );
        assert_eq!(output.keyword_clusters[0].triple_refs, vec!["truth-triple"]);
        assert_eq!(output.content_gaps.len(), 1);
        assert_eq!(output.content_gaps[0].missing_topic, "missing-topic");
        assert_eq!(BuildSeoOpportunities::evaluate(&input).unwrap(), output);

        let invalid = OpportunityBuildInputV1 {
            scope: Some(PlanningScopeV1 {
                market: "alegria-site".into(),
                locale: "ru-RU".into(),
                country_code: "ES".into(),
                visa_type: "tourist".into(),
                applicant_profile: "standard".into(),
                raw_scope_tuple: Some("forged".into()),
                scope_signature: None,
            }),
            ..input
        };
        assert_eq!(
            BuildSeoOpportunities::evaluate(&invalid),
            Err(OpportunityBuildFailureV1::InvalidScope)
        );
    }
}
