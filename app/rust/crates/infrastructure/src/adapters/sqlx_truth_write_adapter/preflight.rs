//! Pure, side-effect-free validation of a prepared PostgreSQL Truth commit.
//!
//! Application/domain code owns which outcomes should be projected. This
//! boundary checks typed identity, durable SQL cardinality, and projection
//! references before the atomic transaction or its locks are opened.

use postgres_store::verified_truth_state::validate_truth_rows;
use std::collections::BTreeSet;

use super::{
    raw_crawl_adapter, BTreeMap, DomainError, SemanticTruthWriteOutcome,
    TruthAdjudicationCandidateDecision, VerifiedRuleEmbeddingBatch, VerifiedRuleUpsertBatch,
};

/// Reject a malformed Activity payload *before* opening PostgreSQL. The
/// upstream adjudication normally guarantees unique candidate IDs and matching
/// semantic slots, but this SQL boundary must also be safe when called
/// directly or after a future workflow composition change.
pub(super) fn validate_prepared_truth_write(
    run_id: &str,
    context_key: &str,
    decisions: &[TruthAdjudicationCandidateDecision],
    semantic_slots: &[String],
    semantic_outcomes: &BTreeMap<String, SemanticTruthWriteOutcome<'_>>,
    raw_by_section: &BTreeMap<i64, raw_crawl_adapter::RawSectionRecord>,
    projection_change: &VerifiedRuleUpsertBatch,
    projection_embeddings: Option<&VerifiedRuleEmbeddingBatch>,
) -> Result<(), DomainError> {
    validate_truth_rows(
        run_id,
        context_key,
        decisions,
        semantic_slots,
        semantic_outcomes,
        raw_by_section,
    )?;
    let invalid = |detail: &str| DomainError::ContractViolation {
        message: format!("verified_truth_write contract: {detail}"),
    };
    // The application owns which verified global rules enter the projection;
    // SQL only checks that the submitted Outbox identities belong to verified
    // semantic outcomes. Do not repeat the business projection-selection rule.
    if projection_change.run_id != run_id || projection_change.context_key != context_key {
        return Err(invalid("projection run/context does not match Truth write"));
    }
    let mut projected_ids = BTreeSet::new();
    for candidate in &projection_change.upserts {
        if !projected_ids.insert(candidate.rule_instance_id.as_str())
            || !matches!(
                semantic_outcomes.get(&candidate.rule_instance_id),
                Some(SemanticTruthWriteOutcome::Verified(_))
            )
        {
            return Err(invalid(
                "Qdrant projection references a non-verified semantic identity",
            ));
        }
    }
    if let Some(embeddings) = projection_embeddings {
        if embeddings.model.trim().is_empty()
            || embeddings.vectors.len() != projection_change.upserts.len()
            || embeddings
                .vectors
                .iter()
                .any(|vector| vector.len() != 1024 || vector.iter().any(|value| !value.is_finite()))
        {
            return Err(invalid("Qdrant embedding shape does not match projection"));
        }
    }
    Ok(())
}

/// An already-projected global rule must never be rewritten unless this
/// transaction also stages its replacement Qdrant revision. Whether an
/// embedding is optional for *new* Truth must not silently unproject a rule
/// that has been materialized before. SQL checks projection history after
/// the context/rule advisory locks; this pure function only identifies keys
/// with no corresponding prepared intent.
#[cfg(test)]
fn unstaged_global_verified_rule_ids(
    semantic_outcomes: &BTreeMap<String, SemanticTruthWriteOutcome<'_>>,
    projection_change: &VerifiedRuleUpsertBatch,
    projection_embeddings: Option<&VerifiedRuleEmbeddingBatch>,
) -> Vec<String> {
    let staged_upserts = if projection_embeddings.is_some() {
        projection_change
            .upserts
            .iter()
            .map(|candidate| candidate.rule_instance_id.as_str())
            .collect::<BTreeSet<_>>()
    } else {
        BTreeSet::new()
    };
    postgres_store::verified_truth_state::unstaged_global_verified_rule_ids(
        semantic_outcomes,
        &staged_upserts,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use seo_ports::knowledge::VerifiedRuleProjectionCandidate;

    fn decision(id: &str) -> TruthAdjudicationCandidateDecision {
        serde_json::from_value(serde_json::json!({
            "section_id": 42,
            "page_id": 7,
            "rule_candidate_id": id,
            "role": "FEE_ITEM",
            "concept_canonical_key": "tuition_fee",
            "params": {},
            "scope": {},
            "source_key": "https://official.example.test/fees",
            "source_tier": "primary",
            "confidence": 0.99,
            "freshness_class": "fresh",
            "completeness_class": "complete",
            "evidence_quote": "fee schedule",
            "span_start": 0,
            "span_end": 12,
            "source_snapshot_hash": "hash",
            "decision": "verified",
            "publish_admissibility": "admissible",
            "verification_method": "source_check",
            "adjudication_reason": "source_verified"
        }))
        .expect("valid candidate fixture")
    }

    fn raw_sections() -> BTreeMap<i64, raw_crawl_adapter::RawSectionRecord> {
        BTreeMap::from([(
            42,
            raw_crawl_adapter::RawSectionRecord {
                id: 42,
                page_id: 7,
                source_url: "https://official.example.test/fees".into(),
                source_domain: "official.example.test".into(),
                source_dtype: "html".into(),
                heading_path: "fees".into(),
                section_type: "fees".into(),
                content_md: "fee schedule".into(),
                content_hash: "hash".into(),
            },
        )])
    }

    fn projection() -> VerifiedRuleUpsertBatch {
        VerifiedRuleUpsertBatch {
            run_id: "run".into(),
            context_key: "context".into(),
            upserts: vec![VerifiedRuleProjectionCandidate {
                rule_instance_id: "slot".into(),
                role_type: "fee_item".into(),
                concept_key: "tuition_fee".into(),
                source_key: "https://official.example.test/fees".into(),
                evidence_quote: "fee schedule".into(),
            }],
        }
    }

    #[test]
    fn complete_verified_truth_write_matches_its_projection_before_sql() {
        let decisions = vec![decision("candidate")];
        let slots = vec!["slot".into()];
        // A composed step may reconstruct a typed decision rather than retain
        // the exact input allocation; SQL compares its immutable value.
        let selected = decisions[0].clone();
        let outcomes = BTreeMap::from([(
            "slot".into(),
            SemanticTruthWriteOutcome::Verified(&selected),
        )]);
        let sections = raw_sections();
        let change = projection();
        assert!(validate_prepared_truth_write(
            "run", "context", &decisions, &slots, &outcomes, &sections, &change, None,
        )
        .is_ok());
    }

    #[test]
    fn candidate_cannot_spoof_raw_page_source_or_evidence_snapshot() {
        let valid = decision("candidate");
        let mut wrong_page = valid.clone();
        wrong_page.page_id = 999;
        let mut wrong_source = valid.clone();
        wrong_source.source_key = "https://different.example.gov".into();
        let mut wrong_hash = valid;
        wrong_hash.source_snapshot_hash = "other-evidence".into();
        for forged in [wrong_page, wrong_source, wrong_hash] {
            let slots = vec!["slot".to_string()];
            let outcomes = BTreeMap::from([(
                "slot".to_string(),
                SemanticTruthWriteOutcome::Verified(&forged),
            )]);
            assert!(validate_prepared_truth_write(
                "run",
                "context",
                std::slice::from_ref(&forged),
                &slots,
                &outcomes,
                &raw_sections(),
                &projection(),
                None,
            )
            .is_err());
        }
    }

    #[test]
    fn projected_global_truth_requires_a_real_upsert_intent_on_every_reverification() {
        let global = decision("candidate-global");
        let mut scoped = decision("candidate-scoped");
        scoped.scope = serde_json::from_value(serde_json::json!({
            "applicant_profile": "student"
        }))
        .unwrap();
        let outcomes = BTreeMap::from([
            ("slot".into(), SemanticTruthWriteOutcome::Verified(&global)),
            (
                "scoped-slot".into(),
                SemanticTruthWriteOutcome::Verified(&scoped),
            ),
        ]);
        let change = projection();
        assert_eq!(
            unstaged_global_verified_rule_ids(&outcomes, &change, None),
            vec!["slot".to_string()]
        );
        let embeddings = VerifiedRuleEmbeddingBatch {
            model: "voyage".into(),
            vectors: vec![vec![0.0; 1024]],
        };
        assert!(
            unstaged_global_verified_rule_ids(&outcomes, &change, Some(&embeddings)).is_empty()
        );
        let mut not_staged = change;
        not_staged.upserts.clear();
        assert_eq!(
            unstaged_global_verified_rule_ids(&outcomes, &not_staged, Some(&embeddings)),
            vec!["slot".to_string()]
        );
    }

    #[test]
    fn duplicate_candidate_identity_cannot_overwrite_a_different_claim() {
        let decisions = vec![decision("reused"), decision("reused")];
        let slots = vec!["slot".into(), "different-slot".into()];
        let outcomes = BTreeMap::from([(
            "slot".into(),
            SemanticTruthWriteOutcome::Verified(&decisions[0]),
        )]);
        let error = validate_prepared_truth_write(
            "run",
            "context",
            &decisions,
            &slots,
            &outcomes,
            &raw_sections(),
            &projection(),
            None,
        )
        .unwrap_err();
        assert!(matches!(&error, DomainError::ContractViolation { .. }));
        assert!(error.to_string().contains("duplicate extractor candidate"));
    }

    #[test]
    fn orphan_semantic_outcome_or_wrong_projection_is_rejected() {
        let decisions = vec![decision("candidate")];
        let slots = vec!["slot".into()];
        let outcomes = BTreeMap::from([(
            "orphan-slot".into(),
            SemanticTruthWriteOutcome::Verified(&decisions[0]),
        )]);
        let sections = raw_sections();
        let change = projection();
        assert!(matches!(
            validate_prepared_truth_write(
                "run", "context", &decisions, &slots, &outcomes, &sections, &change, None,
            ),
            Err(DomainError::ContractViolation { .. })
        ));

        let outcomes = BTreeMap::from([(
            "slot".into(),
            SemanticTruthWriteOutcome::Verified(&decisions[0]),
        )]);
        let mut wrong = change;
        wrong.run_id = "another-run".into();
        assert!(matches!(
            validate_prepared_truth_write(
                "run", "context", &decisions, &slots, &outcomes, &sections, &wrong, None,
            ),
            Err(DomainError::ContractViolation { .. })
        ));
        wrong.run_id = "run".into();
        wrong.upserts[0].rule_instance_id = "unknown-semantic-slot".into();
        assert!(matches!(
            validate_prepared_truth_write(
                "run", "context", &decisions, &slots, &outcomes, &sections, &wrong, None,
            ),
            Err(DomainError::ContractViolation { .. })
        ));
    }

    #[test]
    fn incomplete_embedding_batch_cannot_stage_partial_outbox() {
        let decisions = vec![decision("candidate")];
        let slots = vec!["slot".into()];
        let outcomes = BTreeMap::from([(
            "slot".into(),
            SemanticTruthWriteOutcome::Verified(&decisions[0]),
        )]);
        let embeddings = VerifiedRuleEmbeddingBatch {
            model: "voyage".into(),
            vectors: Vec::new(),
        };
        assert!(matches!(
            validate_prepared_truth_write(
                "run",
                "context",
                &decisions,
                &slots,
                &outcomes,
                &raw_sections(),
                &projection(),
                Some(&embeddings),
            ),
            Err(DomainError::ContractViolation { .. })
        ));
    }
}
