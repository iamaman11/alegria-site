//! Shared verified Truth row mutation. The authorized caller owns the
//! context lock, adjudication and source-policy checks, projection intents,
//! chronology, receipt/journal and final COMMIT. No provider I/O.
use std::collections::{BTreeMap, BTreeSet};

use primitives::errors::DomainError;
use sqlx::{Postgres, Transaction};
use truth_domain::review_decisions::TruthAdjudicationCandidateDecision;
use truth_domain::semantic_truth_write::{
    persisted_candidate_status, truth_candidate_write_fields,
    validate_verified_truth_write_candidate, SemanticTruthWriteOutcome,
};

use crate::{
    sqlx_hitl_adapter,
    truth_source_fence::{lock_and_validate_prepared_sources_in_tx, RawSectionRecord},
    verified_truth_write::{
        demote_verified_rule_instance_in_tx, lock_truth_rule_projections_in_tx,
        upsert_extracted_rule_candidate_from_adjudication_in_tx,
        upsert_existing_verified_rule_instance_in_tx, upsert_verified_rule_instance_in_tx,
        VerifiedRuleInstanceWrite,
        VerifiedTruthCandidateWrite,
    },
};

/// Shared structural preflight, independent of the legacy journal and
/// external embedding adapter. It does not authenticate adjudication.
pub fn validate_truth_rows(
    run_id: &str,
    context_key: &str,
    decisions: &[TruthAdjudicationCandidateDecision],
    semantic_slots: &[String],
    semantic_outcomes: &BTreeMap<String, SemanticTruthWriteOutcome<'_>>,
    raw_by_section: &BTreeMap<i64, RawSectionRecord>,
) -> Result<(), DomainError> {
    let invalid = |detail: &str| DomainError::ContractViolation {
        message: format!("verified_truth_write contract: {detail}"),
    };
    if decisions.len() != semantic_slots.len() {
        return Err(invalid("semantic slot count differs from candidates"));
    }
    if run_id.trim().is_empty() || context_key.trim().is_empty() {
        return Err(invalid("run and context identities must not be empty"));
    }
    let mut candidate_ids = BTreeSet::new();
    let mut required_slots = BTreeSet::new();
    for (decision, slot) in decisions.iter().zip(semantic_slots) {
        if decision.rule_candidate_id.trim().is_empty() || slot.trim().is_empty() {
            return Err(invalid(
                "candidate and semantic slot identities must not be empty",
            ));
        }
        validate_verified_truth_write_candidate(decision).map_err(|error| {
            DomainError::ValidationFailure {
                message: error.to_string(),
            }
        })?;
        // `extracted.rule_candidates.rule_candidate_id` is a PRIMARY KEY. A
        // duplicate would silently update one row with a different claim and
        // corrupt the verified-rule FK association within this transaction.
        if !candidate_ids.insert(decision.rule_candidate_id.as_str()) {
            return Err(invalid("duplicate extractor candidate identity"));
        }
        let raw_section = raw_by_section.get(&decision.section_id).ok_or_else(|| {
            DomainError::ValidationFailure {
                message: format!(
                    "verified truth write missing raw section {} for candidate/source registration",
                    decision.section_id
                ),
            }
        })?;
        // A typed decision cannot claim a different page or globally trusted
        // source than the durable section that its own evidence came from.
        // This is independent of the later row/advisory locking: source keys
        // and page IDs must bind correctly even if no concurrent writer runs.
        if decision.page_id != raw_section.page_id
            || decision.source_key != raw_section.source_url
            || (!raw_section.content_hash.is_empty()
                && decision.source_snapshot_hash != raw_section.content_hash)
        {
            return Err(invalid(
                "candidate source/page/snapshot identity differs from raw evidence",
            ));
        }
        required_slots.insert(slot.as_str());
    }
    if required_slots != semantic_outcomes.keys().map(String::as_str).collect() {
        return Err(invalid("semantic outcomes do not match candidate slots"));
    }
    for (slot, outcome) in semantic_outcomes {
        if let SemanticTruthWriteOutcome::Verified(selected)
        | SemanticTruthWriteOutcome::Rejected(selected) = outcome
        {
            if !decisions
                .iter()
                .zip(semantic_slots)
                .any(|(decision, decision_slot)| decision_slot == slot && decision == *selected)
            {
                return Err(invalid(
                    "semantic outcome references a different candidate decision",
                ));
            }
        }
    }
    Ok(())
}

pub fn unstaged_global_verified_rule_ids(
    semantic_outcomes: &BTreeMap<String, SemanticTruthWriteOutcome<'_>>,
    staged_upserts: &BTreeSet<&str>,
) -> Vec<String> {
    semantic_outcomes
        .iter()
        .filter_map(|(rule_id, outcome)| match outcome {
            SemanticTruthWriteOutcome::Verified(decision)
                if matches!(
                    truth_domain::truth_candidates::truth_scope_target(&decision.scope),
                    Some(truth_domain::truth_candidates::TruthScopeTarget::Global)
                ) && !staged_upserts.contains(rule_id.as_str()) =>
            {
                Some(rule_id.clone())
            }
            _ => None,
        })
        .collect()
}

fn serialize_truth_value(
    value: &truth_domain::truth_candidates::TruthParamValue,
    label: &str,
) -> Result<serde_json::Value, DomainError> {
    serde_json::to_value(value).map_err(|error| DomainError::ValidationFailure {
        message: format!("verified_truth_write could not encode {label}: {error}"),
    })
}

/// Typed transaction data; an independently authorized owner must verify
/// the complete adjudication before constructing it. These fields are not
/// an external DTO or admission.
pub struct PreparedTruthRows<'a> {
    pub run_id: &'a str,
    pub context_key: &'a str,
    pub decisions: &'a [TruthAdjudicationCandidateDecision],
    pub semantic_slots: &'a [String],
    pub semantic_outcomes: BTreeMap<String, SemanticTruthWriteOutcome<'a>>,
    pub raw_by_section: &'a BTreeMap<i64, RawSectionRecord>,
}

/// The canonical Truth rows and all required tombstones have been staged
/// in the enclosing transaction. The caller still owns any replacement
/// upserts, journal/receipt, and COMMIT.
#[must_use]
pub struct AppliedTruthRows {
    pub verified_rule_count: usize,
    pub demoted_rule_count: usize,
    pub changed_truth_keys: Vec<String>,
}

pub async fn apply_verified_truth_rows_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    prepared: PreparedTruthRows<'_>,
    staged_upserts: &BTreeSet<&str>,
) -> Result<AppliedTruthRows, DomainError> {
    apply_truth_rows(tx, prepared, staged_upserts, false).await
}

/// Already observed and independently governed candidate set. Preserve every
/// extraction field; only its epistemic status may change. The independent
/// projection operation can rebuild a new vector after the old one is
/// explicitly tombstoned in this same canonical Truth transaction.
pub(crate) async fn apply_existing_verified_truth_rows_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    prepared: PreparedTruthRows<'_>,
) -> Result<AppliedTruthRows, DomainError> {
    apply_truth_rows(tx, prepared, &BTreeSet::new(), true).await
}

async fn apply_truth_rows(
    tx: &mut Transaction<'_, Postgres>,
    prepared: PreparedTruthRows<'_>,
    staged_upserts: &BTreeSet<&str>,
    existing_candidates: bool,
) -> Result<AppliedTruthRows, DomainError> {
    let PreparedTruthRows {
        run_id,
        context_key,
        decisions,
        semantic_slots,
        semantic_outcomes,
        raw_by_section,
    } = prepared;
    validate_truth_rows(
        run_id,
        context_key,
        decisions,
        semantic_slots,
        &semantic_outcomes,
        raw_by_section,
    )?;
    if staged_upserts.iter().any(|id| {
        !matches!(
            semantic_outcomes.get(*id),
            Some(SemanticTruthWriteOutcome::Verified(_))
        )
    }) {
        return Err(DomainError::ContractViolation {
            message: "projection references a non-verified Truth identity".into(),
        });
    }
    lock_and_validate_prepared_sources_in_tx(tx, raw_by_section).await?;
    lock_truth_rule_projections_in_tx(tx, semantic_outcomes.keys()).await?;

    // Optional Voyage embedding is safe for a never-projected identity, but
    // not for a previously materialized global rule. Otherwise a new Truth
    // commit would leave its old Qdrant point live with no revisioned Outbox
    // replacement. The PG helper checks both active and tombstoned projection
    // history while these SAME per-rule locks are held. Scoped verification
    // may proceed because it is explicitly tombstoned below.
    let unstaged_global_rules =
        unstaged_global_verified_rule_ids(&semantic_outcomes, staged_upserts);
    // Native commit intentionally invalidates existing vectors rather than
    // using an old embedding for new Truth. Legacy path still requires its
    // replacement intent. Both paths use the same per-rule uncertainty fence.
    let invalidated_existing_projections = if existing_candidates {
        sqlx::query_scalar::<_, String>(
            "SELECT DISTINCT aggregate_key FROM system.verified_rule_projection_heads
             WHERE aggregate_key=ANY($1)
             UNION SELECT DISTINCT aggregate_key FROM system.sync_outbox
             WHERE target_system='qdrant' AND aggregate_type='rule_instance'
               AND aggregate_key=ANY($1)
             UNION SELECT DISTINCT entity_key FROM kb.qdrant_points
             WHERE collection_name='verified_rules_4' AND entity_type='rule_instance'
               AND entity_key=ANY($1)",
        )
        .bind(&unstaged_global_rules)
        .fetch_all(&mut **tx)
        .await
        .map_err(crate::sqlx_error::classify_sqlx)?
    } else {
        crate::sqlx_outbox_adapter::lock_and_reject_projected_legacy_truth_write_in_tx(
            tx,
            &unstaged_global_rules,
        )
        .await
        .map_err(|error| DomainError::InfraUnavailable {
            message: format!(
                "verified Truth global-rule update lacks atomic revisioned Qdrant intent: {error}"
            ),
        })?;
        Vec::new()
    };

    let mut persisted_candidate_ids = BTreeMap::<String, String>::new();
    for (decision, semantic_slot) in decisions.iter().zip(semantic_slots) {
        // Validated above before acquiring any SQL locks.
        let raw_section = &raw_by_section[&decision.section_id];
        let fields = truth_candidate_write_fields(decision);
        let slot_outcome =
            semantic_outcomes
                .get(semantic_slot)
                .ok_or_else(|| DomainError::ValidationFailure {
                    message: format!("missing write verdict for semantic identity {semantic_slot}"),
                })?;
        let candidate_status = persisted_candidate_status(decision, slot_outcome);
        let persisted_candidate_id = if existing_candidates {
            let id: String = sqlx::query_scalar(
                "UPDATE extracted.rule_candidates SET epistemic_status=$4,updated_at=now()
                 WHERE context_key=$1 AND rule_candidate_id=$2 AND raw_section_id=$3
                 RETURNING rule_candidate_id",
            )
            .bind(context_key)
            .bind(&decision.rule_candidate_id)
            .bind(decision.section_id)
            .bind(candidate_status)
            .fetch_one(&mut **tx)
            .await
            .map_err(crate::sqlx_error::classify_sqlx)?;
            id
        } else {
            crate::truth_source_registry::ensure_source_in_tx(tx, raw_section).await?;
            upsert_extracted_rule_candidate_from_adjudication_in_tx(
                tx,
                &VerifiedTruthCandidateWrite {
                    rule_candidate_id: decision.rule_candidate_id.clone(),
                    context_key: context_key.to_string(),
                    section_id: decision.section_id,
                    role: decision.role.clone(),
                    concept_canonical_key: decision.concept_canonical_key.clone(),
                    evidence_quote: fields.evidence_quote,
                    params: serialize_truth_value(&decision.params, "candidate params")?,
                    scope: serialize_truth_value(&decision.scope, "candidate scope")?,
                    severity: fields.severity,
                    is_numeric: fields.is_numeric,
                    is_incomplete: decision.completeness_class != "complete",
                    confidence: decision.confidence,
                    span_start: fields.span_start,
                    span_end: fields.span_end,
                    source_key: decision.source_key.clone(),
                    source_snapshot_hash: decision.source_snapshot_hash.clone(),
                    provider_key: decision.provider_key.clone(),
                    model_key: decision.model_key.clone(),
                    prompt_version: decision.prompt_version.clone(),
                    epistemic_status: candidate_status.to_string(),
                },
            )
            .await?
        };
        persisted_candidate_ids.insert(decision.rule_candidate_id.clone(), persisted_candidate_id);
    }

    // HITL reconciliation covers the entire context, not merely the newly
    // adjudicated slots, and is inside this same transaction.
    if existing_candidates {
        // The native writer has no direct HITL vote/update grant. The
        // capability is limited to this pending receipt and transaction.
        sqlx::query("SELECT pipeline.reconcile_verified_truth_commit_reviews_v1($1,$2)")
            .bind(context_key)
            .bind(run_id)
            .execute(&mut **tx)
            .await
            .map_err(crate::sqlx_error::classify_sqlx)?;
    } else {
        sqlx_hitl_adapter::reconcile_truth_candidate_reviews_in_tx(tx, context_key, run_id).await?;
    }

    let mut changed_truth_keys = Vec::new();
    let mut demoted_rule_projection_ids = Vec::new();
    let mut suppressed_scoped_projection_ids = Vec::new();
    let mut verified_rule_count = 0;
    let mut demoted_rule_count = 0;
    for (rule_instance_id, outcome) in semantic_outcomes {
        let changed_key = format!("verified.rule_instance:{rule_instance_id}");
        match outcome {
            SemanticTruthWriteOutcome::Verified(decision) => {
                let role_type = decision.role.to_ascii_lowercase();
                let rule = VerifiedRuleInstanceWrite {
                        rule_instance_id: rule_instance_id.clone(),
                        context_key: context_key.to_string(),
                        rule_type_key: role_type.clone(),
                        concept_key: decision.concept_canonical_key.clone(),
                        role_type: role_type.clone(),
                        params: serialize_truth_value(&decision.params, "verified params")?,
                        scope: serialize_truth_value(&decision.scope, "verified scope")?,
                        source_key: decision.source_key.clone(),
                        confidence: decision.confidence,
                        rule_candidate_id: persisted_candidate_ids
                            .get(&decision.rule_candidate_id)
                            .ok_or_else(|| DomainError::ValidationFailure {
                                message: format!(
                                    "verified candidate {} was not persisted",
                                    decision.rule_candidate_id
                                ),
                            })?
                            .clone(),
                        evidence_section_id: decision.section_id,
                        evidence_quote: decision.evidence_quote.clone(),
                        span_start: decision.span_start.max(0) as i32,
                        span_end: std::cmp::max(
                            decision.span_end as i32,
                            decision.span_start.max(0) as i32 + 1,
                        ),
                        source_snapshot_hash: decision.source_snapshot_hash.clone(),
                        verification_method: decision.verification_method.clone(),
                        adjudication_reason: decision.adjudication_reason.clone(),
                        publish_admissibility: decision.publish_admissibility.clone(),
                        freshness_class: decision.freshness_class.clone(),
                        completeness_class: decision.completeness_class.clone(),
                    };
                if existing_candidates {
                    upsert_existing_verified_rule_instance_in_tx(tx, &rule).await?;
                } else {
                    upsert_verified_rule_instance_in_tx(tx, &rule).await?;
                }
                verified_rule_count += 1;
                if !matches!(
                    truth_domain::truth_candidates::truth_scope_target(&decision.scope),
                    Some(truth_domain::truth_candidates::TruthScopeTarget::Global)
                ) {
                    suppressed_scoped_projection_ids.push(rule_instance_id.clone());
                }
            }
            SemanticTruthWriteOutcome::Disputed => {
                demote_verified_rule_instance_in_tx(
                    tx,
                    &rule_instance_id,
                    "disputed",
                    "needs_hitl",
                    "truth_write_semantic_guard@1",
                    "mixed_or_conflicting_semantic_adjudication",
                )
                .await?;
                demoted_rule_count += 1;
                demoted_rule_projection_ids.push(rule_instance_id.clone());
            }
            SemanticTruthWriteOutcome::Rejected(decision) => {
                demote_verified_rule_instance_in_tx(
                    tx,
                    &rule_instance_id,
                    "deprecated",
                    "not_admissible",
                    &decision.verification_method,
                    &decision.adjudication_reason,
                )
                .await?;
                demoted_rule_count += 1;
                demoted_rule_projection_ids.push(rule_instance_id.clone());
            }
        }
        changed_truth_keys.push(changed_key);
    }

    demoted_rule_projection_ids.extend(suppressed_scoped_projection_ids);
    demoted_rule_projection_ids.extend(invalidated_existing_projections);
    if existing_candidates {
        // Do not create a Qdrant deletion intent for an identity with no
        // current durable rule or prior projection. SQL ownership must be
        // attributable to an existing rule in this context.
        demoted_rule_projection_ids = sqlx::query_scalar::<_, String>(
            "SELECT rule_instance_id FROM verified.rule_instances
             WHERE context_key=$1 AND rule_instance_id=ANY($2) ORDER BY rule_instance_id",
        )
        .bind(context_key)
        .bind(&demoted_rule_projection_ids)
        .fetch_all(&mut **tx)
        .await
        .map_err(crate::sqlx_error::classify_sqlx)?;
    }
    demoted_rule_projection_ids.sort();
    demoted_rule_projection_ids.dedup();
    crate::verified_truth_projection::stage_rule_point_deletes_in_tx(
        tx,
        run_id,
        &demoted_rule_projection_ids,
    )
    .await?;
    changed_truth_keys.sort();
    changed_truth_keys.dedup();
    Ok(AppliedTruthRows {
        verified_rule_count,
        demoted_rule_count,
        changed_truth_keys,
    })
}
