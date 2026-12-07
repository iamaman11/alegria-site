fn procedural_review_gaps(
    raw: &str,
    reviews: &[seo_steps::procedural_extraction_step::ProceduralReviewV1],
    run_id: &str,
    section_id: i64,
) -> Result<Vec<truth_domain::completeness::MissingElement>, DomainError> {
    use seo_steps::procedural_extraction_step::ProceduralReviewReasonV1 as Reason;
    let mut seen = BTreeSet::new();
    let mut gaps = Vec::new();
    for review in reviews {
        // EX-04 V1 reports the entire assessed section, not a factual span.
        if review.source_byte_start != 0
            || review.source_byte_end != raw.len()
            || !seen.insert(review.reason)
        {
            return Err(DomainError::ContractViolation {
                message: format!(
                    "completeness_judge run_id={run_id} section_id={section_id}: invalid or duplicate procedural review range/reason"
                ),
            });
        }
        let (reason, action) = match review.reason {
            Reason::AmbiguousApplicability => ("ambiguous_applicability", "review_applicability"),
            Reason::UnsupportedScalarStatement => {
                ("unsupported_scalar_statement", "review_scalar_statement")
            }
            Reason::CompetingScalarValues => ("competing_scalar_values", "review_competing_values"),
            Reason::MissingOrMismatchedMention => {
                ("missing_or_mismatched_mention", "review_source_mention")
            }
            Reason::UnmodeledDocumentMention => {
                ("unmodeled_document_mention", "review_document_mention")
            }
        };
        gaps.push(truth_domain::completeness::MissingElement {
            loss_type: "procedural_extraction_review".to_string(),
            raw_fragment: raw.to_string(),
            reason: reason.to_string(),
            action: action.to_string(),
        });
    }
    Ok(gaps)
}

pub(crate) async fn completeness_judge_sweep_impl(
    acts: &AlegriaActivities,
    input: &CompletenessJudgeSweepInput,
) -> Result<CompletenessJudgeSweepOutput, DomainError> {
    ensure_graph_required_for_phase("completeness_judge").await?;
    let raw_sections =
        raw_crawl_adapter::load_raw_sections_by_page_ids(&acts.pool, &input.raw_page_ids).await?;
    let raw_by_section: BTreeMap<i64, &raw_crawl_adapter::RawSectionRecord> = raw_sections
        .iter()
        .map(|section| (section.id, section))
        .collect();
    let entity_by_section: BTreeMap<i64, &EntitySpanSectionMentions> = input
        .entity_spans
        .sections
        .iter()
        .map(|section| (section.section_id, section))
        .collect();
    let mut sections = Vec::with_capacity(input.procedural.sections.len());
    let manual_selected = infrastructure::adapters::manual_llm_queue::truth_manual_selected();
    for section in &input.procedural.sections {
        let raw = required_section(
            &raw_by_section,
            &input.run_id,
            section.section_id,
            "completeness_judge",
            "raw source",
        )?;
        let entity = required_section(
            &entity_by_section,
            &input.run_id,
            section.section_id,
            "completeness_judge",
            "entity mentions",
        )?;
        let numeric_tokens: BTreeSet<String> = section
            .rules
            .iter()
            .flat_map(|rule| normalize_numeric_token_fragments(&rule.numeric_tokens))
            .collect();
        let source_numeric_tokens: BTreeSet<String> = entity
            .mentions
            .iter()
            .filter(|mention| mention.has_numeric)
            .flat_map(|mention| {
                normalize_numeric_token_fragments(std::slice::from_ref(&mention.raw_text))
            })
            .collect();
        let review_gaps = if section.blocked_by_gate || section.skipped || manual_selected {
            Vec::new()
        } else {
            procedural_review_gaps(
                &raw.content_md,
                &section.review_required,
                &input.run_id,
                section.section_id,
            )?
        };
        let output = truth_domain::completeness::execute_with_review_gaps(
            &truth_domain::completeness::CompletenessJudgeInput {
                section_id: section.section_id.to_string(),
                raw_text: raw.content_md.clone(),
                source_numeric_tokens: source_numeric_tokens.into_iter().collect(),
                extracted_numeric_tokens: numeric_tokens.into_iter().collect(),
                extracted_rule_keys: section
                    .rules
                    .iter()
                    .map(|rule| rule.rule_key.clone())
                    .collect(),
            },
            review_gaps,
        );
        let mut retrieval_collection_used = None;
        let mut retrieval_evidence_refs = Vec::new();
        let mut semantic_diagnostic_reason_codes = Vec::new();
        if !section.blocked_by_gate {
            let lookup = retrieve_semantic_neighbors(
                &raw.content_md,
                SemanticNeighborCollection::RawContextual,
                Some(SemanticNeighborCollection::RawStandard),
                4,
            )
            .await?;
            retrieval_collection_used = lookup.collection_used;
            retrieval_evidence_refs = lookup.neighbors
                .into_iter()
                .map(|record| format!("{}:{:.4}", record.entity_key, record.score))
                .collect();
            semantic_diagnostic_reason_codes.extend(lookup.reason_codes);
            if retrieval_evidence_refs.is_empty() {
                semantic_diagnostic_reason_codes.push("semantic_neighbor_gap_detected".to_string());
            }
        }
        sections.push(CompletenessJudgeSectionState {
            section_id: section.section_id,
            page_id: section.page_id,
            blocked_by_gate: section.blocked_by_gate,
            status: if section.blocked_by_gate {
                "blocked"
            } else if output.needs_hitl {
                "needs_hitl"
            } else {
                "pass"
            }
            .to_string(),
            output,
            retrieval_collection_used,
            retrieval_evidence_refs,
            semantic_diagnostic_reason_codes,
        });
    }
    Ok(CompletenessJudgeSweepOutput {
        section_count: sections.len(),
        blocked_section_count: sections
            .iter()
            .filter(|section| section.blocked_by_gate)
            .count(),
        needs_hitl_count: sections
            .iter()
            .filter(|section| !section.blocked_by_gate && section.output.needs_hitl)
            .count(),
        sections,
    })
}

pub(crate) async fn resolution_loop_impl(
    input: &ResolutionLoopInput,
) -> Result<ResolutionLoopOutput, DomainError> {
    ensure_graph_required_for_phase("resolution_loop").await?;
    let ontology_by_section: BTreeMap<i64, &OntologyIntakeGateDecision> = input
        .ontology
        .sections
        .iter()
        .map(|section| (section.section_id, section))
        .collect();
    let schema_by_section: BTreeMap<i64, &ExtractionSchemaSectionDecision> = input
        .schema_validate
        .sections
        .iter()
        .map(|section| (section.section_id, section))
        .collect();
    let mut sections = Vec::with_capacity(input.completeness.sections.len());
    for section in &input.completeness.sections {
        let ontology = required_section(
            &ontology_by_section,
            &input.run_id,
            section.section_id,
            "resolution_loop",
            "ontology",
        )?;
        let schema = required_section(
            &schema_by_section,
            &input.run_id,
            section.section_id,
            "resolution_loop",
            "schema validation",
        )?;
        let decision = if section.blocked_by_gate {
            "drop_with_reason"
        } else if section.output.needs_hitl || ontology.needs_hitl {
            "pause_for_hitl"
        } else if schema.status == "invalid" {
            "drop_with_reason"
        } else {
            "accept"
        };
        let blockers = section
            .output
            .missing_elements
            .iter()
            .map(|missing| missing.action.clone())
            .chain(ontology.unresolved_mentions.iter().cloned())
            .collect::<Vec<_>>();
        let mut retrieval_trace_refs = section.retrieval_evidence_refs.clone();
        let mut retrieval_trace_reason_codes = section.semantic_diagnostic_reason_codes.clone();
        if !section.blocked_by_gate
            && (decision == "pause_for_hitl" || decision == "drop_with_reason")
        {
            let retrieval_query = if blockers.is_empty() {
                section
                    .retrieval_evidence_refs
                    .iter()
                    .take(3)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" ")
            } else {
                blockers.join(" ")
            };
            if !retrieval_query.trim().is_empty() {
                let verified = retrieve_semantic_neighbors(
                    &retrieval_query,
                    SemanticNeighborCollection::VerifiedRules,
                    None,
                    3,
                )
                .await?;
                for neighbor in verified.neighbors {
                    retrieval_trace_refs.push(format!(
                        "verified_rules_4:{}:{:.4}",
                        neighbor.entity_key, neighbor.score
                    ));
                }
                retrieval_trace_reason_codes.extend(verified.reason_codes);
                let canonical = retrieve_semantic_neighbors(
                    &retrieval_query,
                    SemanticNeighborCollection::CanonicalConcepts,
                    None,
                    2,
                )
                .await?;
                for neighbor in canonical.neighbors {
                    retrieval_trace_refs.push(format!(
                        "kb_canonical_4:{}:{:.4}",
                        neighbor.entity_key, neighbor.score
                    ));
                }
                retrieval_trace_reason_codes.extend(canonical.reason_codes);
            }
        }
        sections.push(ResolutionLoopSectionState {
            section_id: section.section_id,
            page_id: section.page_id,
            decision: decision.to_string(),
            blockers,
            needs_hitl: !section.blocked_by_gate
                && (section.output.needs_hitl || ontology.needs_hitl),
            blocked_by_gate: section.blocked_by_gate,
            retrieval_trace_refs,
            retrieval_trace_reason_codes,
        });
    }
    Ok(ResolutionLoopOutput {
        section_count: sections.len(),
        blocked_section_count: sections
            .iter()
            .filter(|section| section.blocked_by_gate)
            .count(),
        needs_hitl_count: sections.iter().filter(|section| section.needs_hitl).count(),
        rejected_count: sections
            .iter()
            .filter(|section| !section.blocked_by_gate && section.decision == "drop_with_reason")
            .count(),
        sections,
    })
}


#[cfg(test)]
mod procedural_review_gap_tests {
    use super::*;
    use seo_steps::procedural_extraction_step::{
        ProceduralReviewReasonV1 as Reason, ProceduralReviewV1,
    };

    #[test]
    fn all_abstention_reasons_become_review_gaps_not_facts() {
        let raw = "Паспорт при условии.";
        let cases = [
            (Reason::AmbiguousApplicability, "review_applicability"),
            (Reason::UnsupportedScalarStatement, "review_scalar_statement"),
            (Reason::CompetingScalarValues, "review_competing_values"),
            (Reason::MissingOrMismatchedMention, "review_source_mention"),
            (Reason::UnmodeledDocumentMention, "review_document_mention"),
        ];
        for (reason, action) in cases {
            let gaps = procedural_review_gaps(
                raw,
                &[ProceduralReviewV1 {
                    reason,
                    source_byte_start: 0,
                    source_byte_end: raw.len(),
                }],
                "review-run",
                17,
            )
            .unwrap();
            assert_eq!(gaps.len(), 1);
            assert_eq!(gaps[0].raw_fragment, raw);
            assert_eq!(gaps[0].action, action);
        }
    }

    #[test]
    fn invalid_or_duplicate_review_range_is_a_traced_contract_error() {
        let raw = "Паспорт";
        let review = ProceduralReviewV1 {
            reason: Reason::UnmodeledDocumentMention,
            source_byte_start: 0,
            source_byte_end: raw.len(),
        };
        let mut invalid = review.clone();
        invalid.source_byte_end = 1;
        for reviews in [vec![invalid], vec![review.clone(), review]] {
            let error = procedural_review_gaps(raw, &reviews, "review-run", 17).unwrap_err();
            assert!(matches!(error, DomainError::ContractViolation { .. }));
            assert!(error.to_string().contains("run_id=review-run"));
            assert!(error.to_string().contains("section_id=17"));
        }
    }
}
