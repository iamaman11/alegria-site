//! Conversion at the Temporal wire boundary. No editorial policy lives here.

use contracts::generated::alegria::temporal::v1::{
    ClaimLedgerEntry, LinkRecommendationState, RenderedContentBlock, SectionTemplateBinding,
    SeoVerifiedFactSupportState,
};
use editorial_domain::editorial::{
    ContentBlock, EditorialClaim, EditorialProposal, PlannedContentBlock, SectionTemplate,
    VerifiedSupport,
};

/// Adapt the one canonical rendered-block shape at the wire boundary.
/// Content Contract and final Draft QA consume this same domain view.
pub fn content_block_views(blocks: &[RenderedContentBlock]) -> Vec<ContentBlock<'_>> {
    blocks
        .iter()
        .map(|block| ContentBlock {
            role: &block.section_role,
            block_type: &block.block_type,
            heading: &block.heading,
            markdown: &block.markdown,
            required: block.required,
            support_refs: &block.support_refs,
        })
        .collect()
}

pub fn claim_view(claim: &ClaimLedgerEntry) -> EditorialClaim<'_> {
    EditorialClaim {
        source_section_key: &claim.source_section_key,
        claim_kind: &claim.claim_kind,
        validation_verdict: &claim.validation_verdict,
        traceability_label: &claim.traceability_label,
        fragment_text: &claim.fragment_text,
        support_refs: &claim.support_refs,
        proposal: claim
            .editorial_proposal
            .as_ref()
            .map(|proposal| EditorialProposal {
                text: &proposal.text,
                question: &proposal.question,
                source_url: &proposal.source_url,
                evidence_spans: &proposal.evidence_spans,
            }),
    }
}

pub fn support_views(support: &[SeoVerifiedFactSupportState]) -> Vec<VerifiedSupport<'_>> {
    support
        .iter()
        .map(|entry| VerifiedSupport {
            support_ref: &entry.support_ref,
            fragment_text: &entry.fragment_text,
            role_type: &entry.role_type,
            freshness_class: &entry.freshness_class,
            source_url: &entry.source_url,
        })
        .collect()
}

pub fn block_plan(
    templates: &[SectionTemplateBinding],
    support: &[SeoVerifiedFactSupportState],
    required_links: &[LinkRecommendationState],
) -> Vec<PlannedContentBlock> {
    let templates = templates
        .iter()
        .map(|entry| SectionTemplate {
            section_role: &entry.section_role,
            heading: &entry.heading,
            required: entry.required,
        })
        .collect::<Vec<_>>();
    editorial_domain::editorial::planned_content_blocks(
        &templates,
        &support_views(support),
        required_links.iter().any(|link| link.required_flag),
    )
}

/// Select transport records using the one domain-owned applicability rule.
pub fn supports_for_role<'a>(
    support: &'a [SeoVerifiedFactSupportState],
    section_role: &str,
) -> Vec<&'a SeoVerifiedFactSupportState> {
    support
        .iter()
        .filter(|entry| {
            editorial_domain::editorial::role_matches_section(&entry.role_type, section_role)
        })
        .collect()
}

/// The existing persisted Draft QA boundary can bind the full strict
/// editorial DTO, including evidence and required roles. This conversion
/// makes no admission decision and does not infer a QA verdict.
pub fn normalized_revision_from_qa(
    input: &contracts::generated::alegria::temporal::v1::DraftQaInputPayload,
    title: &str,
    meta_description: &str,
) -> Result<
    crate::owner_pure_operations::EditorialNormalizedRevisionV1,
    crate::owner_pure_operations::EditorialNormalizationFailureV1,
> {
    use crate::owner_pure_operations::{
        EditorialDraftInputV1, EditorialNormalizationFailureV1, NormalizeEditorialDraft,
        OwnerPureOperation,
    };
    use editorial_domain::content_contract::operations::ContentBlockInput;
    use editorial_domain::draft_quality::operations::{
        DraftQualityInput, DraftSectionInput, EditorialClaimInput, EditorialProposalInput,
        TraceabilityInput, VerifiedSupportInput,
    };

    let draft = input
        .draft
        .as_ref()
        .ok_or(EditorialNormalizationFailureV1::InvalidIdentity)?;
    NormalizeEditorialDraft::evaluate(&EditorialDraftInputV1 {
        page_node_key: draft.page_node_key.clone(),
        draft_key: draft.page_draft_key.clone(),
        title: title.to_owned(),
        meta_description: meta_description.to_owned(),
        draft: DraftQualityInput {
            body_markdown: draft.body_markdown.clone(),
            locale: draft.editorial_locale.clone(),
            truth_snapshot_ref: draft.truth_snapshot_ref.clone(),
            schema_markup_json: draft.schema_markup_json.clone(),
            sections: draft
                .sections
                .iter()
                .map(|section| DraftSectionInput {
                    role: section.section_role.clone(),
                    heading: section.heading.clone(),
                    body_markdown: section.body_markdown.clone(),
                    support_refs: section.support_refs.clone(),
                    required: section.required,
                })
                .collect(),
            expected_required_sections: input.expected_required_sections.clone(),
            blocks: draft
                .content_blocks
                .iter()
                .map(|block| ContentBlockInput {
                    role: block.section_role.clone(),
                    block_type: block.block_type.clone(),
                    heading: block.heading.clone(),
                    markdown: block.markdown.clone(),
                    required: block.required,
                    support_refs: block.support_refs.clone(),
                })
                .collect(),
            claims: draft
                .claim_ledger
                .iter()
                .map(|claim| EditorialClaimInput {
                    source_section_key: claim.source_section_key.clone(),
                    claim_kind: claim.claim_kind.clone(),
                    validation_verdict: claim.validation_verdict.clone(),
                    traceability_label: claim.traceability_label.clone(),
                    fragment_text: claim.fragment_text.clone(),
                    support_refs: claim.support_refs.clone(),
                    proposal: claim.editorial_proposal.as_ref().map(|proposal| {
                        EditorialProposalInput {
                            text: proposal.text.clone(),
                            question: proposal.question.clone(),
                            source_url: proposal.source_url.clone(),
                            evidence_spans: proposal.evidence_spans.clone(),
                        }
                    }),
                })
                .collect(),
            traceability: draft
                .traceability_entries
                .iter()
                .map(|entry| TraceabilityInput {
                    fragment_kind: entry.fragment_kind.clone(),
                    fragment_text: entry.fragment_text.clone(),
                    traceability_label: entry.traceability_label.clone(),
                    validation_verdict: entry.validation_verdict.clone(),
                    support_refs: entry.support_refs.clone(),
                })
                .collect(),
            verified_support: input
                .verified_support
                .iter()
                .map(|entry| VerifiedSupportInput {
                    support_ref: entry.support_ref.clone(),
                    fragment_text: entry.fragment_text.clone(),
                    role_type: entry.role_type.clone(),
                    freshness_class: entry.freshness_class.clone(),
                    source_url: entry.source_url.clone(),
                })
                .collect(),
            supported_fragments: input.supported_fragments.clone(),
        },
    })
}

/// Convert the existing, exact typed candidate to the ED-03 input DTO.
/// This is a data adapter, not an admission. No support record is invented,
/// no schema markup is manufactured, and no QA result is inferred.
pub fn native_draft_from_candidate(
    input: &contracts::generated::alegria::temporal::v1::EditorialDraftGenerateInputPayload,
    candidate: &contracts::generated::alegria::temporal::v1::LlmDraftCandidate,
    expected_provider: &str,
    expected_model: &str,
) -> Result<
    crate::owner_pure_operations::EditorialDraftInputV1,
    crate::editorial_effect_contracts::EditorialEffectFailureV1,
> {
    use crate::editorial_effect_contracts::EditorialEffectFailureV1 as Failure;
    use crate::owner_pure_operations::{
        EditorialDraftInputV1, NormalizeEditorialDraft, OwnerPureOperation,
    };
    use editorial_domain::content_contract::operations::ContentBlockInput;
    use editorial_domain::draft_quality::operations::{
        DraftQualityInput, DraftSectionInput, EditorialClaimInput, EditorialProposalInput,
        TraceabilityInput, VerifiedSupportInput,
    };

    let request = input.request.as_ref().ok_or(Failure::InvalidRequest)?;
    let brief = request
        .editorial_brief
        .as_ref()
        .ok_or(Failure::InvalidRequest)?;
    if input.run_id.trim().is_empty()
        || request.run_id != input.run_id
        || request.request_key.trim().is_empty()
        || request.output_contract != "llm_draft_candidate@2"
        || candidate.request_key != request.request_key
        || candidate.status != "ready"
        || candidate.prompt_version != "seo_editorial_prompt@2"
        || expected_provider.trim().is_empty()
        || expected_model.trim().is_empty()
        || candidate.provider_key != expected_provider
        || candidate.model_key != expected_model
        || candidate.candidate_key
            != primitives::hash::artifact_key(
                "llm_draft_candidate",
                &[
                    &request.request_key,
                    &candidate.provider_key,
                    &candidate.model_key,
                ],
            )
    {
        return Err(Failure::InvalidDraft);
    }
    let plan = block_plan(
        &brief.section_templates,
        &brief.verified_support,
        &brief.required_links,
    );
    if plan.len() != candidate.sections.len()
        || plan
            .iter()
            .zip(&candidate.sections)
            .any(|(planned, section)| {
                planned.section_role != section.section_role
                    || planned.heading != section.heading
                    || planned.required != section.required
            })
    {
        return Err(Failure::InvalidDraft);
    }
    let support = support_views(&brief.verified_support);
    for claim in &candidate.claim_ledger {
        editorial_domain::editorial::validate_editorial_claim(claim_view(claim), &support)
            .map_err(|_| Failure::InvalidDraft)?;
    }
    let draft = EditorialDraftInputV1 {
        page_node_key: brief.page_node_key.clone(),
        draft_key: candidate.candidate_key.clone(),
        title: candidate.seo_title.clone(),
        meta_description: candidate.seo_meta_description.clone(),
        draft: DraftQualityInput {
            body_markdown: candidate.body_markdown.clone(),
            locale: brief.locale_code.clone(),
            truth_snapshot_ref: brief.truth_snapshot_ref.clone(),
            schema_markup_json: candidate.schema_markup_json.clone(),
            sections: candidate
                .sections
                .iter()
                .map(|section| DraftSectionInput {
                    role: section.section_role.clone(),
                    heading: section.heading.clone(),
                    body_markdown: section.body_markdown.clone(),
                    support_refs: section.support_refs.clone(),
                    required: section.required,
                })
                .collect(),
            expected_required_sections: brief
                .section_templates
                .iter()
                .filter(|section| section.required)
                .map(|section| section.section_role.clone())
                .collect(),
            blocks: candidate
                .content_blocks
                .iter()
                .map(|block| ContentBlockInput {
                    role: block.section_role.clone(),
                    block_type: block.block_type.clone(),
                    heading: block.heading.clone(),
                    markdown: block.markdown.clone(),
                    required: block.required,
                    support_refs: block.support_refs.clone(),
                })
                .collect(),
            claims: candidate
                .claim_ledger
                .iter()
                .map(|claim| EditorialClaimInput {
                    source_section_key: claim.source_section_key.clone(),
                    claim_kind: claim.claim_kind.clone(),
                    validation_verdict: claim.validation_verdict.clone(),
                    traceability_label: claim.traceability_label.clone(),
                    fragment_text: claim.fragment_text.clone(),
                    support_refs: claim.support_refs.clone(),
                    proposal: claim.editorial_proposal.as_ref().map(|proposal| {
                        EditorialProposalInput {
                            text: proposal.text.clone(),
                            question: proposal.question.clone(),
                            source_url: proposal.source_url.clone(),
                            evidence_spans: proposal.evidence_spans.clone(),
                        }
                    }),
                })
                .collect(),
            traceability: candidate
                .claim_ledger
                .iter()
                .map(|claim| TraceabilityInput {
                    fragment_kind: claim.claim_kind.clone(),
                    fragment_text: claim.fragment_text.clone(),
                    traceability_label: claim.traceability_label.clone(),
                    validation_verdict: claim.validation_verdict.clone(),
                    support_refs: claim.support_refs.clone(),
                })
                .collect(),
            verified_support: brief
                .verified_support
                .iter()
                .map(|entry| VerifiedSupportInput {
                    support_ref: entry.support_ref.clone(),
                    fragment_text: entry.fragment_text.clone(),
                    role_type: entry.role_type.clone(),
                    freshness_class: entry.freshness_class.clone(),
                    source_url: entry.source_url.clone(),
                })
                .collect(),
            supported_fragments: brief
                .verified_support
                .iter()
                .map(|entry| entry.fragment_text.clone())
                .collect(),
        },
    };
    // This verifies the structural contract without running another Temporal
    // operation or substituting a legacy fallback for missing content.
    let normalized = NormalizeEditorialDraft::evaluate(&draft)
        .map_err(|_| Failure::InvalidDraft)?
        .normalized;
    // Reuse the canonical rendering and ledger policy. A coherent forged
    // body/section/block must not pass merely because the three agree.
    // Missing schema markup or persisted snapshot remain QA blockers.
    use editorial_domain::draft_quality::{operations::ValidateDraftQuality, Violation};
    let assessment = ValidateDraftQuality::evaluate(&normalized.draft);
    if assessment.unsupported_claims != 0
        || assessment.diagnostics.iter().any(|diagnostic| {
            diagnostic.code != Violation::MissingSchemaMarkup.reason_code()
                && diagnostic.code != Violation::MissingRequiredMetadata.reason_code()
        })
    {
        return Err(Failure::InvalidDraft);
    }
    Ok(normalized)
}

#[cfg(test)]
mod required_link_plan_tests {
    use super::*;

    #[test]
    fn optional_link_does_not_activate_an_unrequired_related_pages_block() {
        let template = SectionTemplateBinding {
            section_role: "related_pages".into(),
            required: false,
            ..Default::default()
        };
        let optional = LinkRecommendationState {
            target_page_key: "optional-target".into(),
            required_flag: false,
            ..Default::default()
        };
        assert!(block_plan(&[template.clone()], &[], &[optional]).is_empty());

        let required = LinkRecommendationState {
            target_page_key: "required-target".into(),
            required_flag: true,
            ..Default::default()
        };
        let plan = block_plan(&[template], &[], &[required]);
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].section_role, "related_pages");
    }
}

#[cfg(test)]
mod localized_claim_tests {
    use super::*;
    fn validate_editorial_claim(
        claim: &ClaimLedgerEntry,
        support: &[SeoVerifiedFactSupportState],
    ) -> Result<(), editorial_domain::editorial::EditorialClaimError> {
        editorial_domain::editorial::validate_editorial_claim(
            claim_view(claim),
            &support_views(support),
        )
    }

    fn render_editorial_claim(
        claim: &ClaimLedgerEntry,
        locale: &str,
    ) -> Result<String, editorial_domain::editorial::EditorialClaimError> {
        editorial_domain::editorial::render_editorial_claim(claim_view(claim), locale)
    }

    use editorial_domain::editorial::EditorialClaimError;

    use contracts::generated::alegria::temporal::v1::{ClaimLedgerEntry, EditorialClaimProposal};

    fn sample() -> (ClaimLedgerEntry, SeoVerifiedFactSupportState) {
        let source = SeoVerifiedFactSupportState {
            support_ref: "rule-one".into(),
            role_type: "timeline_item".into(),
            freshness_class: "fresh".into(),
            fragment_text: "The decision normally takes 15 days.".into(),
            source_url: "https://example.org/official".into(),
            ..Default::default()
        };
        let claim = ClaimLedgerEntry {
            claim_kind: "factual".into(),
            traceability_label: "verified_fact".into(),
            validation_verdict: "supported".into(),
            source_section_key: "timing".into(),
            support_refs: vec![source.support_ref.clone()],
            fragment_text: source.fragment_text.clone(),
            editorial_proposal: Some(EditorialClaimProposal {
                text: "Обычно решение принимается за 15 дней.".into(),
                source_url: source.source_url.clone(),
                question: String::new(),
                evidence_spans: Vec::new(),
            }),
            ..Default::default()
        };
        (claim, source)
    }

    #[test]
    fn verified_original_and_proposed_localized_text_are_distinct() {
        let (claim, source) = sample();
        assert_eq!(validate_editorial_claim(&claim, &[source.clone()]), Ok(()));
        let rendered = render_editorial_claim(&claim, "ru").unwrap();
        assert!(rendered.contains("Обычно решение принимается за 15 дней."));
        assert!(rendered.contains("[Источник](https://example.org/official)"));
        assert!(!rendered.contains(&source.fragment_text));
        assert_eq!(claim.fragment_text, source.fragment_text);
    }

    #[test]
    fn composite_fee_uses_exact_applicable_spans_without_unrelated_rate() {
        let (mut claim, mut source) = sample();
        source.role_type = "fee_item".into();
        source.fragment_text = concat!(
            "EUR 35 for applicants from Armenia, Azerbaijan, and Belarus\n",
            "EUR 67,50 for applicants from Cabo Verde.\n",
            "An additional fee may apply at visa service centres.\n",
            "The visa fee can be waived for specific categories."
        )
        .into();
        claim.source_section_key = "fees".into();
        claim.fragment_text = source.fragment_text.clone();
        let proposal = claim.editorial_proposal.as_mut().unwrap();
        proposal.text = "Для заявителей из Беларуси сбор EUR 35; сервисный сбор возможен отдельно, для некоторых категорий есть освобождение.".into();
        proposal.evidence_spans = vec![
            "EUR 35 for applicants from Armenia, Azerbaijan, and Belarus".into(),
            "An additional fee may apply at visa service centres.".into(),
            "The visa fee can be waived for specific categories.".into(),
        ];
        assert_eq!(validate_editorial_claim(&claim, &[source.clone()]), Ok(()));

        claim.editorial_proposal.as_mut().unwrap().evidence_spans[0] = "EUR 35".into();
        assert_eq!(
            validate_editorial_claim(&claim, &[source.clone()]),
            Err(EditorialClaimError::InvalidEvidenceSpan)
        );
        claim.editorial_proposal.as_mut().unwrap().evidence_spans[0] =
            "EUR 35 for applicants from Armenia, Azerbaijan, and Belarus".into();
        claim
            .editorial_proposal
            .as_mut()
            .unwrap()
            .evidence_spans
            .push("EUR 67,50 for applicants from Cabo Verde.".into());
        assert_eq!(
            validate_editorial_claim(&claim, &[source]),
            Err(EditorialClaimError::NumericEvidenceMismatch)
        );
    }

    #[test]
    fn reject_wrong_ref_quote_role_or_untrusted_link() {
        let (original, source) = sample();
        for claim in [
            ClaimLedgerEntry {
                support_refs: vec!["wrong".into()],
                ..original.clone()
            },
            ClaimLedgerEntry {
                fragment_text: "The decision takes 3 days.".into(),
                ..original.clone()
            },
            ClaimLedgerEntry {
                source_section_key: "fees".into(),
                ..original.clone()
            },
            ClaimLedgerEntry {
                editorial_proposal: Some(EditorialClaimProposal {
                    source_url: "https://unverified.test".into(),
                    ..original.editorial_proposal.clone().unwrap()
                }),
                ..original.clone()
            },
        ] {
            assert!(validate_editorial_claim(&claim, &[source.clone()]).is_err());
        }
    }

    #[test]
    fn reject_stale_ambiguous_evidence_and_markup_injection() {
        let (mut claim, mut source) = sample();
        assert!(validate_editorial_claim(&claim, &[source.clone(), source.clone()]).is_err());
        source.freshness_class = "stale".into();
        assert!(validate_editorial_claim(&claim, &[source.clone()]).is_err());
        claim.editorial_proposal.as_mut().unwrap().text =
            "[injected](https://elsewhere.test)".into();
        assert_eq!(
            render_editorial_claim(&claim, "ru"),
            Err(EditorialClaimError::InvalidText)
        );
    }

    #[test]
    fn faq_produces_reviewable_question_and_answer() {
        let (mut claim, source) = sample();
        claim.source_section_key = "faq".into();
        claim.traceability_label = "verified_summary".into();
        claim.editorial_proposal.as_mut().unwrap().question = "Сколько ждать решения?".into();
        assert!(validate_editorial_claim(&claim, &[source]).is_ok());
        assert!(render_editorial_claim(&claim, "ru")
            .unwrap()
            .starts_with("### Сколько ждать решения?"));
    }

    #[test]
    fn reject_new_or_dropped_numeric_values() {
        let (mut claim, source) = sample();
        for text in [
            "Решение принимается за 3 дня.",
            "Решение принимается быстро.",
        ] {
            claim.editorial_proposal.as_mut().unwrap().text = text.into();
            assert_eq!(
                validate_editorial_claim(&claim, &[source.clone()]),
                Err(EditorialClaimError::NumericEvidenceMismatch)
            );
        }
    }

    #[test]
    fn evidence_binding_is_not_a_semantic_verification() {
        let (mut claim, source) = sample();
        claim.editorial_proposal.as_mut().unwrap().text =
            "Решение никогда не принимается за 15 дней.".into();
        // Matching provenance does not prove the meaning of a paraphrase.
        // This proposal must still be rejected by the separate human review.
        assert!(validate_editorial_claim(&claim, &[source]).is_ok());
    }
}
