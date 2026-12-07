fn overlay_generated_sections(
    mut candidate: LlmDraftCandidate,
    request: &LlmDraftRequest,
    generated: GeneratedSections,
) -> LlmDraftCandidate {
    let Some(brief) = request.editorial_brief.as_ref() else {
        return candidate;
    };
    let block_plan = planned_content_blocks(
        &brief.section_templates,
        &brief.verified_support,
        &brief.required_links,
    );
    let title = if generated.seo_title.is_empty() {
        editorial_core::editorial_renderer::draft_review_heading(&brief.locale_code)
    } else {
        &generated.seo_title
    };
    let mut body_parts = vec![format!("# {title}"), String::new()];
    for section in &mut candidate.sections {
        let Some(block) = block_plan
            .iter()
            .find(|block| block.section_role == section.section_role)
        else {
            continue;
        };
        if block.deterministic_only && section.section_role != "cta_disclaimer" {
            body_parts.push(format!(
                "## {}\n\n{}\n",
                section.heading, section.body_markdown
            ));
            continue;
        }
        if let Some(generated_markdown) = generated.sections.get(&section.section_role) {
            if !generated_markdown.trim().is_empty() {
                section.body_markdown = generated_markdown.trim().to_string();
            }
        }
        body_parts.push(format!(
            "## {}\n\n{}\n",
            section.heading, section.body_markdown
        ));
    }
    for block in &mut candidate.content_blocks {
        if let Some(generated_markdown) = generated.sections.get(&block.section_role) {
            let deterministic_only = block_plan
                .iter()
                .find(|plan| plan.section_role == block.section_role)
                .map(|plan| plan.deterministic_only)
                .unwrap_or(false);
            if (!deterministic_only || block.section_role == "cta_disclaimer")
                && !generated_markdown.trim().is_empty()
            {
                block.markdown = generated_markdown.trim().to_string();
            }
        }
    }
    candidate.body_markdown = body_parts.join("\n");
    candidate.seo_title = generated.seo_title;
    candidate.seo_meta_description = generated.seo_meta_description;
    // Rebuild Article schema with the verified editorial headline downstream,
    // rather than retaining the deterministic English placeholder.
    if !candidate.seo_title.is_empty() {
        candidate.schema_markup_json.clear();
    }
    candidate
}

fn candidate_from_generated_text(
    input: &EditorialDraftGenerateInputPayload,
    provider_key: &str,
    model_key: &str,
    text: &str,
) -> Result<LlmDraftCandidate, DomainError> {
    let request = input
        .request
        .as_ref()
        .ok_or_else(|| DomainError::ValidationFailure {
            message: "editorial draft generation requires LlmDraftRequest".to_string(),
        })?;
    let deterministic = build_deterministic_candidate(input, provider_key, model_key)?;
    let generated = parse_generated_sections(text)?;
    if generated.claims.is_some() {
        if request.output_contract != "llm_draft_candidate@2" {
            return Err(DomainError::ValidationFailure {
                message: "typed claims require explicit editorial contract v2".to_string(),
            });
        }
        return overlay_typed_claims(deterministic, request, generated);
    }
    if request.output_contract == "llm_draft_candidate@2" {
        return Err(DomainError::ValidationFailure {
            message: "typed editorial claims are mandatory for contract v2".to_string(),
        });
    }
    for role in generated.sections.keys() {
        if !deterministic
            .sections
            .iter()
            .any(|section| section.section_role == *role)
        {
            return Err(DomainError::ValidationFailure {
                message: format!("unknown editorial section role from LLM: {role}"),
            });
        }
    }
    Ok(overlay_generated_sections(
        deterministic,
        request,
        generated,
    ))
}

#[cfg(test)]
mod typed_claim_overlay_tests {
    use super::*;
    use contracts::generated::alegria::temporal::v1::{
        EditorialBrief, SectionTemplateBinding, SeoVerifiedFactSupportState,
    };

    fn input() -> EditorialDraftGenerateInputPayload {
        EditorialDraftGenerateInputPayload {
            request: Some(LlmDraftRequest {
                output_contract: "llm_draft_candidate@2".into(),
                editorial_brief: Some(EditorialBrief {
                    locale_code: "ru".into(),
                    page_node_key: "test-page".into(),
                    section_templates: vec![SectionTemplateBinding {
                        section_role: "timing".into(),
                        heading: "Сроки".into(),
                        required: true,
                        ..Default::default()
                    }],
                    verified_support: vec![SeoVerifiedFactSupportState {
                        support_ref: "rule1".into(),
                        role_type: "timeline_item".into(),
                        freshness_class: "fresh".into(),
                        fragment_text: "The decision normally takes 15 days.".into(),
                        source_url: "https://example.org/official".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn envelope(text: &str, reference: &str) -> String {
        json!({"metadata":{"title":"Сроки рассмотрения заявления","description":"Официальные сведения о порядке и сроках рассмотрения заявлений."},
            "claims":{"timing":[{"support_ref":reference,"text":text}]}}).to_string()
    }

    #[test]
    fn v2_builds_localized_blocks_and_preserves_exact_original() {
        let out = candidate_from_generated_text(
            &input(),
            "test",
            "test",
            &envelope("Обычно решение принимается за 15 дней.", "rule1"),
        )
        .unwrap();
        assert!(out
            .body_markdown
            .contains("Обычно решение принимается за 15 дней."));
        assert!(!out.body_markdown.contains("The decision normally takes"));
        assert_eq!(
            out.claim_ledger[0].fragment_text,
            "The decision normally takes 15 days."
        );
        assert!(out.claim_ledger[0].editorial_proposal.is_some());
        assert!(out.content_blocks[0]
            .markdown
            .contains("https://example.org/official"));
    }

    #[test]
    fn native_manual_response_produces_ed03_input_without_fabricated_schema() {
        use seo_steps::editorial_effect_contracts::{
            ManualEditorialClaimV1, ManualEditorialResponseV1,
        };

        let mut input = input();
        input.run_id = "run-1".into();
        let request = input.request.as_mut().unwrap();
        request.run_id = "run-1".into();
        request.request_key = "request-1".into();
        request.editorial_brief.as_mut().unwrap().truth_snapshot_ref = "snapshot-1".into();
        let mut response = ManualEditorialResponseV1 {
            title: "Сроки рассмотрения заявления".into(),
            description: "Официальные сведения о порядке и сроках рассмотрения заявлений.".into(),
            claims: BTreeMap::from([(
                "timing".into(),
                vec![ManualEditorialClaimV1 {
                    support_ref: "rule1".into(),
                    text: "Обычно решение принимается за 15 дней.".into(),
                    question: String::new(),
                    evidence_spans: Vec::new(),
                }],
            )]),
        };
        let output = render_native_manual_draft(&input, "test", &response).unwrap();
        assert_eq!(output.page_node_key, "test-page");
        assert_eq!(output.draft.truth_snapshot_ref, "snapshot-1");
        assert!(output.draft.schema_markup_json.is_empty());
        assert_eq!(
            output.draft.claims[0].fragment_text,
            "The decision normally takes 15 days."
        );
        assert_eq!(output.draft.claims[0].support_refs, vec!["rule1"]);
        let raw = envelope("Обычно решение принимается за 15 дней.", "rule1");
        let mut candidate =
            candidate_from_generated_text(&input, "chat_manual", "test", &raw).unwrap();
        assert!(seo_steps::editorial_wire::native_draft_from_candidate(
            &input, &candidate, "chat_manual", "other-model",
        )
        .is_err());
        let original = candidate.sections[0].body_markdown.clone();
        let forged = original.replace("15", "3");
        candidate.sections[0].body_markdown = forged.clone();
        candidate.content_blocks[0].markdown = forged.clone();
        candidate.body_markdown = candidate.body_markdown.replace(&original, &forged);
        assert!(seo_steps::editorial_wire::native_draft_from_candidate(
            &input, &candidate, "chat_manual", "test",
        )
        .is_err());
        response.claims.get_mut("timing").unwrap()[0].text =
            "Обычно решение принимается за 3 дня.".into();
        assert!(render_native_manual_draft(&input, "test", &response).is_err());
    }

    #[test]
    fn typed_manual_and_provider_wire_share_the_same_renderer() {
        let input = input();
        let raw = envelope("Обычно решение принимается за 15 дней.", "rule1");
        let typed: TypedEditorialResponse = serde_json::from_str(&raw).unwrap();
        let from_wire = candidate_from_generated_text(&input, "chat_manual", "test", &raw).unwrap();
        let direct = candidate_from_typed_manual_response(&input, "test", &typed).unwrap();
        assert_eq!(direct, from_wire);
        let mut bad = typed;
        bad.metadata.title = "short".into();
        assert!(candidate_from_typed_manual_response(&input, "test", &bad).is_err());
    }

    #[test]
    fn v2_rejects_legacy_unbound_text_unknown_refs_and_numeric_drift() {
        for body in [
            r#"{"sections":{"timing":"Some text."}}"#.to_string(),
            envelope("Обычно решение принимается за 15 дней.", "other"),
            envelope("Обычно решение принимается за 3 дня.", "rule1"),
        ] {
            assert!(candidate_from_generated_text(&input(), "test", "test", &body).is_err());
        }
    }

    #[test]
    fn v2_loopback_evidence_survives_assembly_normalize_and_independent_qa() {
        use contracts::generated::alegria::temporal::v1::{
            DraftAssembleInputPayload, DraftNormalizeInputPayload, DraftQaInputPayload,
            LinkRecommendationState, PageBlueprintState, PageNodeState,
        };
        let url = "http://127.0.0.1:41671/official/visa";
        let support = [
            (
                "document_required",
                "Passport is required for the visa application.",
            ),
            (
                "eligibility_rule",
                "Eligibility rule: standard tourist applicant.",
            ),
            ("fee_item", "Consular fee is 80 EUR."),
            ("step", "Application step 1: submit the application."),
            ("timeline_item", "Processing time is 15 days."),
            (
                "where_to_apply",
                "Where to apply: consulate via appointment.",
            ),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (role, quote))| SeoVerifiedFactSupportState {
            support_ref: format!("rule-{i}"),
            role_type: role.into(),
            fragment_text: quote.into(),
            source_label: "Official source".into(),
            source_url: url.into(),
            freshness_class: "fresh".into(),
            ..Default::default()
        })
        .collect::<Vec<_>>();
        let fragments = support
            .iter()
            .map(|s| s.fragment_text.clone())
            .collect::<Vec<_>>();
        let links = vec![LinkRecommendationState {
            source_page_key: "test-page".into(),
            target_page_key: "related".into(),
            link_role: "context".into(),
            required_flag: true,
            ..Default::default()
        }];
        let page_node = Some(PageNodeState {
            page_node_key: "test-page".into(),
            canonical_url_path: "/en/visa/spain/".into(),
            canonical_slug: "spain-visa".into(),
            ..Default::default()
        });
        let page_blueprint = Some(PageBlueprintState {
            blueprint_key: "test-blueprint".into(),
            ..Default::default()
        });
        let assembled = seo_steps::draft_assemble_step::execute(&DraftAssembleInputPayload {
            run_id: "test-run".into(),
            page_node: page_node.clone(),
            page_blueprint: page_blueprint.clone(),
            verified_support: support.clone(),
            factual_fragments: fragments.clone(),
            required_links: links.clone(),
            ..Default::default()
        });
        let req = assembled.llm_request.unwrap();
        assert_eq!(req.output_contract, "llm_draft_candidate@2");
        let brief = req.editorial_brief.as_ref().unwrap();
        assert!(brief.verified_support.iter().all(|s| s.source_url == url));
        let mut claims = BTreeMap::new();
        for block in planned_content_blocks(
            &brief.section_templates,
            &brief.verified_support,
            &brief.required_links,
        ) {
            if !factual_role(&block.section_role) {
                continue;
            }
            let entries = supports_for_role(&brief.verified_support, &block.section_role);
            let proposals = entries
                .iter()
                .take(
                    if matches!(block.section_role.as_str(), "overview" | "faq") {
                        1
                    } else {
                        usize::MAX
                    },
                )
                .map(|s| {
                    let mut claim = json!({"support_ref":s.support_ref,"text":s.fragment_text});
                    if block.section_role == "faq" {
                        claim["question"] = json!("What does the verified source say?");
                    }
                    claim
                })
                .collect::<Vec<_>>();
            claims.insert(block.section_role, proposals);
        }
        let response = json!({"claims":claims,"metadata":{"title":"Source-backed expert guide","description":"An editorial guide based on verified sources for this integration fixture."}});
        let candidate = candidate_from_generated_text(
            &EditorialDraftGenerateInputPayload {
                run_id: "test-run".into(),
                request: Some(req),
                ..Default::default()
            },
            "test",
            "test",
            &response.to_string(),
        )
        .unwrap();
        let normalized = seo_steps::draft_normalize_step::execute(&DraftNormalizeInputPayload {
            run_id: "test-run".into(),
            page_node,
            page_blueprint,
            verified_support: support.clone(),
            factual_fragments: fragments.clone(),
            required_links: links.clone(),
            llm_candidate: Some(candidate),
            content_block_plan: assembled.content_block_plan,
            ..Default::default()
        });
        let draft = normalized.draft.unwrap();
        assert!(draft.body_markdown.contains(url));
        assert!(!draft.body_markdown.contains("[redacted:phone]"));
        assert!(draft.claim_ledger.iter().all(|claim| claim
            .editorial_proposal
            .as_ref()
            .unwrap()
            .source_url
            == url));
        let mut qa = DraftQaInputPayload {
            run_id: "test-run".into(),
            draft: Some(draft),
            supported_fragments: fragments,
            required_links: links,
            verified_support: support,
            expected_required_sections: seo_domain::editorial::required_section_roles(&[]),
        };
        let accepted = seo_steps::draft_qa_step::execute(&qa);
        assert_eq!(
            accepted.verdict, "publish_ready",
            "{:?}",
            accepted.blocking_reasons
        );
        qa.verified_support[0].source_url = "https://wrong.example/".into();
        let rejected = seo_steps::draft_qa_step::execute(&qa);
        assert_eq!(rejected.verdict, "qa_failed");
    }
}
