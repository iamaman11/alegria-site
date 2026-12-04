//! Independent, locked preparation of Verified Truth from durable candidates.
//! Neither a caller-supplied verdict nor a previously stored Verified flag is
//! authority. The snapshot is complete; current policy and exact evidence are
//! rechecked before the canonical mutation. No provider or Temporal dependency.
use std::collections::{BTreeMap, BTreeSet};

use primitives::hash::blake3_hex;
use serde::{Deserialize, Serialize};
use sqlx::{types::Json, Postgres, Transaction};
use truth_domain::{
    evidence::{
        classify_candidate_completeness_from_flags, classify_candidate_freshness_local,
        section_uncertainty_flags,
    },
    review_decisions::{apply_exact_review_rejection_veto, TruthAdjudicationCandidateDecision},
    semantic_truth_write::semantic_truth_write_outcome,
    truth_candidates::{
        truth_scope_target, validate_truth_candidate, TruthCandidateRuntime, TruthParamValue,
        TruthScopeTarget, TruthStructuredCandidate,
    },
    truth_governance::{adjudicate_truth_candidates_with_governance, SourceGovernanceRecord},
    verified_commit_contract::{
        VerifiedTruthCommitFailureV1 as Failure, VerifiedTruthCommitInputV1,
        VerifiedTruthCommitReceiptV1,
    },
};
use uuid::Uuid;

use crate::{
    truth_source_fence::RawSectionRecord,
    verified_truth_state::{
        apply_existing_verified_truth_rows_in_tx, AppliedTruthRows, PreparedTruthRows,
    },
};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CandidateSnapshot {
    candidate_id: String,
    role: String,
    concept: String,
    raw_mention: String,
    params: TruthParamValue,
    scope: TruthParamValue,
    unresolved_applicability: bool,
    severity: String,
    derivation_type: String,
    confidence: f64,
    is_numeric: bool,
    is_range: bool,
    is_incomplete: bool,
    uncertainty_flags: Vec<String>,
    stored_status: String,
    quote: String,
    span_start: i32,
    span_end: i32,
    provider: String,
    model: String,
    prompt: String,
    section_id: i64,
    page_id: i64,
    source_url: String,
    source_domain: String,
    source_dtype: String,
    heading_path: String,
    heading_level: usize,
    section_order: usize,
    section_type: String,
    section_text: String,
    section_hash: String,
    raw_html: String,
    page_hash: String,
    source_type: String,
    authority_class: String,
    trust_level: i64,
    independence_group: String,
    ttl_days: i32,
    override_eligible: bool,
    confirmation_id: Uuid,
    policy_hash: String,
    freshness: String,
    human_rejected: bool,
}

#[derive(Serialize)]
struct PolicyIdentity<'a> {
    source_key: &'a str,
    confirmation_id: Uuid,
    policy_hash: &'a str,
    freshness: &'a str,
}

#[derive(Serialize)]
struct AdjudicationDigest<'a> {
    revision: u32,
    context_key: &'a str,
    candidate_set_sha256: &'a str,
    policy: Vec<PolicyIdentity<'a>>,
    semantic_slots: &'a [String],
    decisions: &'a [TruthAdjudicationCandidateDecision],
}

/// The only constructor reads authoritative PostgreSQL state. This is not
/// serializable or a bearer capability. Keep the transaction that observed it
/// open through applying the mutation and recording the durable receipt.
pub struct PreparedVerifiedTruthCommit {
    input: VerifiedTruthCommitInputV1,
    decisions: Vec<TruthAdjudicationCandidateDecision>,
    slots: Vec<String>,
    registry: BTreeMap<String, SourceGovernanceRecord>,
    raw: BTreeMap<i64, RawSectionRecord>,
}

impl PreparedVerifiedTruthCommit {
    pub fn input(&self) -> &VerifiedTruthCommitInputV1 {
        &self.input
    }

    /// The caller still owns independent run admission and the SQL receipt.
    /// No legacy workflow, provider or preceding subject action is required.
    async fn apply(
        self,
        tx: &mut Transaction<'_, Postgres>,
        run_id: &str,
        expected: &VerifiedTruthCommitInputV1,
    ) -> Result<AppliedTruthRows, Failure> {
        if self.input.candidate_set_sha256 != expected.candidate_set_sha256 {
            return Err(Failure::CandidateSetChanged);
        }
        if &self.input != expected {
            return Err(Failure::AdjudicationChanged);
        }
        let mut grouped = BTreeMap::<String, Vec<&TruthAdjudicationCandidateDecision>>::new();
        for (slot, decision) in self.slots.iter().zip(&self.decisions) {
            grouped.entry(slot.clone()).or_default().push(decision);
        }
        let outcomes = grouped
            .iter()
            .map(|(slot, group)| {
                semantic_truth_write_outcome(group, &self.registry)
                    .map(|outcome| (slot.clone(), outcome))
                    .map_err(|_| Failure::AdjudicationChanged)
            })
            .collect::<Result<BTreeMap<_, _>, _>>()?;
        apply_existing_verified_truth_rows_in_tx(
            tx,
            PreparedTruthRows {
                run_id,
                context_key: &self.input.context_key,
                decisions: &self.decisions,
                semantic_slots: &self.slots,
                semantic_outcomes: outcomes,
                raw_by_section: &self.raw,
            },
        )
        .await
        .map_err(|_| Failure::PersistenceDenied)
    }
}

fn database_failure(error: sqlx::Error) -> Failure {
    match error.as_database_error().and_then(|e| e.code()).as_deref() {
        Some("AV001" | "42501") => Failure::AdmissionDenied,
        Some("CS001") => Failure::SourceAuthorityChanged,
        Some("TR001") => Failure::StaleRun,
        Some("54000") => Failure::ResultTooLarge,
        Some("P0002" | "40001" | "40P01" | "55P03") => Failure::OutcomeUnknown,
        _ if matches!(error, sqlx::Error::Io(_) | sqlx::Error::PoolTimedOut) => {
            Failure::OutcomeUnknown
        }
        _ => Failure::PersistenceDenied,
    }
}

fn semantic_slot(context: &str, row: &CandidateSnapshot) -> Result<String, Failure> {
    match truth_scope_target(&row.scope) {
        Some(TruthScopeTarget::Global) => Ok(blake3_hex(
            format!("{context}|{}|{}", row.role, row.concept).as_bytes(),
        )),
        Some(TruthScopeTarget::ApplicantProfile(_)) => Ok(blake3_hex(
            format!(
                "{context}|{}|{}|scope:{}",
                row.role,
                row.concept,
                row.scope.stable_signature()
            )
            .as_bytes(),
        )),
        None => Err(Failure::ReviewRequired),
    }
}

fn candidate_decision(
    context: &str,
    row: &CandidateSnapshot,
) -> Result<(TruthAdjudicationCandidateDecision, TruthStructuredCandidate), Failure> {
    let span_start =
        usize::try_from(row.span_start).map_err(|_| Failure::SourceAuthorityChanged)?;
    let span_end = usize::try_from(row.span_end).map_err(|_| Failure::SourceAuthorityChanged)?;
    if row.candidate_id.trim().is_empty()
        || !row.params.decimals_are_finite()
        || !row.scope.decimals_are_finite()
        || row.section_id <= 0
        || row.page_id <= 0
        || row.section_text.get(span_start..span_end).map(str::trim) != Some(row.quote.trim())
        || row.quote.trim().is_empty()
    {
        return Err(Failure::SourceAuthorityChanged);
    }
    let mut flags = row.uncertainty_flags.clone();
    flags.extend(section_uncertainty_flags(&row.section_text));
    let runtime = TruthCandidateRuntime {
        rule_candidate_id: row.candidate_id.clone(),
        context_key: context.to_owned(),
        role: row.role.clone(),
        concept_canonical_key: row.concept.clone(),
        raw_mention: row.raw_mention.clone(),
        params: row.params.clone(),
        scope: row.scope.clone(),
        unresolved_applicability: row.unresolved_applicability,
        severity: row.severity.clone(),
        derivation_type: row.derivation_type.clone(),
        confidence: row.confidence,
        evidence_section_id: row.section_id,
        evidence_quote: row.quote.clone(),
        span_start,
        span_end,
        source_key: row.source_url.clone(),
        source_tier: row.source_type.clone(),
        source_snapshot_hash: row.section_hash.clone(),
        is_numeric: row.is_numeric,
        is_range: row.is_range,
        is_incomplete: row.is_incomplete,
        uncertainty_flags: flags.clone(),
    };
    let validation = validate_truth_candidate(&runtime, &row.section_text);
    flags.extend(
        validation
            .issues
            .iter()
            .map(|issue| format!("validator:{}", issue.code)),
    );
    let freshness = if row.freshness == "fresh" {
        classify_candidate_freshness_local(&flags)
    } else {
        row.freshness.clone()
    };
    // Persisted needs_hitl/rejected is a veto, never an input authorizing
    // verification. A stored Verified row is revalidated from its evidence.
    let status = if validation.epistemic_status == "rejected" || row.stored_status == "rejected" {
        "rejected"
    } else if validation.epistemic_status != "structured"
        || !matches!(row.stored_status.as_str(), "structured" | "verified")
        || freshness != "fresh"
        || row.derivation_type != "direct"
        || row.human_rejected
    {
        "needs_hitl"
    } else {
        "structured"
    };
    let completeness = classify_candidate_completeness_from_flags(status, &flags);
    let structured = TruthStructuredCandidate {
        rule_candidate_id: row.candidate_id.clone(),
        context_key: context.to_owned(),
        role: row.role.clone(),
        concept_canonical_key: row.concept.clone(),
        params: row.params.clone(),
        source_key: row.source_url.clone(),
        source_tier: row.source_type.clone(),
        confidence: row.confidence,
        freshness_class: freshness.clone(),
        completeness_class: completeness.clone(),
        evidence_quote: row.quote.clone(),
        epistemic_status: status.to_owned(),
    };
    let decision = TruthAdjudicationCandidateDecision {
        section_id: row.section_id,
        page_id: row.page_id,
        rule_candidate_id: row.candidate_id.clone(),
        role: row.role.clone(),
        concept_canonical_key: row.concept.clone(),
        params: row.params.clone(),
        scope: row.scope.clone(),
        source_key: row.source_url.clone(),
        source_tier: row.source_type.clone(),
        confidence: row.confidence,
        freshness_class: freshness,
        completeness_class: completeness,
        evidence_quote: row.quote.clone(),
        span_start,
        span_end,
        source_snapshot_hash: row.section_hash.clone(),
        provider_key: row.provider.clone(),
        model_key: row.model.clone(),
        prompt_version: row.prompt.clone(),
        decision: "needs_hitl".into(),
        publish_admissibility: "needs_hitl".into(),
        verification_method: "truth_governance@1".into(),
        adjudication_reason: "candidate_validation_requires_hitl".into(),
    };
    Ok((decision, structured))
}

/// Compute the exact compare-and-commit input in a caller-owned PG
/// transaction. The function can also be used by a read-only operator to
/// prepare a typed request; that request carries no execution authority.
pub async fn prepare_verified_truth_commit_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant: &str,
    context: &str,
) -> Result<PreparedVerifiedTruthCommit, Failure> {
    let (candidate_hash, Json(rows)): (String, Json<Vec<CandidateSnapshot>>) =
        sqlx::query_as("SELECT * FROM pipeline.read_verified_truth_commit_snapshot_v1($1,$2)")
            .bind(tenant)
            .bind(context)
            .fetch_one(&mut **tx)
            .await
            .map_err(database_failure)?;
    if rows.is_empty() || rows.len() > 128 {
        return Err(Failure::CandidateSetChanged);
    }

    let mut registry = BTreeMap::new();
    let mut raw = BTreeMap::new();
    let mut slots = Vec::new();
    let mut decisions = Vec::new();
    let mut structured = Vec::new();
    let mut rejected = BTreeSet::new();
    let mut identities = BTreeSet::new();
    let mut scope_sets = BTreeMap::<(String, String), (bool, BTreeSet<String>)>::new();
    for row in &rows {
        if !identities.insert(row.candidate_id.as_str())
            || row.confirmation_id.is_nil()
            || row.policy_hash.len() != 64
            || blake3_hex(row.raw_html.as_bytes()) != row.page_hash
            || blake3_hex(row.section_text.as_bytes()) != row.section_hash
            || !(1..=5).contains(&row.trust_level)
            || row.ttl_days <= 0
            || row.independence_group.trim().is_empty()
        {
            return Err(Failure::SourceAuthorityChanged);
        }
        // A self-consistent invented section hash is not enough: derive the
        // actual stored chunk from its exact HTML using the canonical parser.
        if !raw.contains_key(&row.section_id) {
            let sections = source_html::html_sections::bounded_raw_sections(
                source_html::html_sections::extract_sections_typed(&row.raw_html, &row.source_url),
            );
            if !sections.iter().any(|s| {
                s.section_order == row.section_order
                    && s.heading_path == row.heading_path
                    && s.heading_level == row.heading_level
                    && s.section_type == row.section_type
                    && s.content_md == row.section_text
                    && s.content_hash == row.section_hash
            }) {
                return Err(Failure::SourceAuthorityChanged);
            }
            raw.insert(
                row.section_id,
                RawSectionRecord {
                    id: row.section_id,
                    page_id: row.page_id,
                    source_url: row.source_url.clone(),
                    source_domain: row.source_domain.clone(),
                    source_dtype: row.source_dtype.clone(),
                    heading_path: row.heading_path.clone(),
                    section_type: row.section_type.clone(),
                    content_md: row.section_text.clone(),
                    content_hash: row.section_hash.clone(),
                },
            );
        }
        registry.insert(
            row.source_url.clone(),
            SourceGovernanceRecord {
                source_type: row.source_type.clone(),
                trust_level: row.trust_level,
                authority_class: row.authority_class.clone(),
                independence_group_key: row.independence_group.clone(),
                freshness_ttl_days: row.ttl_days,
                override_eligible: row.override_eligible,
            },
        );
        let slot = semantic_slot(context, row)?;
        let group = scope_sets
            .entry((row.role.clone(), row.concept.clone()))
            .or_default();
        group.0 |= matches!(
            truth_scope_target(&row.scope),
            Some(TruthScopeTarget::Global)
        );
        group.1.insert(slot.clone());
        let (decision, candidate) = candidate_decision(context, row)?;
        if row.human_rejected {
            rejected.insert(row.candidate_id.clone());
        }
        slots.push(slot);
        decisions.push(decision);
        structured.push(candidate);
    }
    // A global claim overlaps every applicant profile. Do not select one
    // scope independently while ignoring a contradictory or unresolved
    // overlapping claim. Distinct supported profiles are separate slots.
    let overlapping = scope_sets
        .values()
        .filter(|(global, slots)| *global && slots.len() > 1)
        .flat_map(|(_, slots)| slots.iter().cloned())
        .collect::<BTreeSet<_>>();
    let mut groups = BTreeMap::<String, Vec<usize>>::new();
    for (index, slot) in slots.iter().enumerate() {
        groups.entry(slot.clone()).or_default().push(index);
    }
    for (slot, indices) in groups {
        if overlapping.contains(&slot) {
            for index in indices {
                decisions[index].adjudication_reason =
                    "overlapping_scope_requires_review".to_owned();
            }
            continue;
        }
        let candidates = indices
            .iter()
            .map(|&i| structured[i].clone())
            .collect::<Vec<_>>();
        let adjudication = adjudicate_truth_candidates_with_governance(&candidates, &registry);
        let verdicts = adjudication
            .decisions
            .iter()
            .map(|decision| (decision.rule_candidate_id.as_str(), decision))
            .collect::<BTreeMap<_, _>>();
        // A rejected durable proposal may not disappear from the complete set.
        let held = candidates
            .iter()
            .any(|candidate| candidate.epistemic_status == "rejected");
        for index in indices {
            let decision = &mut decisions[index];
            let verdict = verdicts
                .get(decision.rule_candidate_id.as_str())
                .ok_or(Failure::AdjudicationChanged)?;
            decision.decision = verdict.decision.clone();
            decision.publish_admissibility = verdict.publish_admissibility.clone();
            decision.verification_method = verdict.verification_method.clone();
            decision.adjudication_reason = verdict.adjudication_reason.clone();
            if held && decision.decision == "verified" {
                decision.decision = "needs_hitl".to_owned();
                decision.publish_admissibility = "needs_hitl".to_owned();
                decision.adjudication_reason = "rejected_candidate_requires_review".to_owned();
            }
        }
    }
    apply_exact_review_rejection_veto(&mut decisions, &rejected);
    let digest_bytes = serde_json::to_vec(&AdjudicationDigest {
        revision: 1,
        context_key: context,
        candidate_set_sha256: &candidate_hash,
        policy: rows
            .iter()
            .map(|row| PolicyIdentity {
                source_key: &row.source_url,
                confirmation_id: row.confirmation_id,
                policy_hash: &row.policy_hash,
                freshness: &row.freshness,
            })
            .collect(),
        semantic_slots: &slots,
        decisions: &decisions,
    })
    .map_err(|_| Failure::AdjudicationChanged)?;
    if digest_bytes.len() > 524288 {
        return Err(Failure::ResultTooLarge);
    }
    let adjudication_hash: String =
        sqlx::query_scalar("SELECT encode(public.digest($1::bytea,'sha256'),'hex')")
            .bind(digest_bytes)
            .fetch_one(&mut **tx)
            .await
            .map_err(database_failure)?;
    let input = VerifiedTruthCommitInputV1 {
        context_key: context.to_owned(),
        candidate_set_sha256: candidate_hash,
        adjudication_sha256: adjudication_hash,
    };
    if !input.is_well_formed() {
        return Err(Failure::AdjudicationChanged);
    }
    Ok(PreparedVerifiedTruthCommit {
        input,
        decisions,
        slots,
        registry,
        raw,
    })
}

/// Actual native owner execution identity, after independent server History
/// attestation. PostgreSQL rechecks the exact parent and input bytes against
/// separate governance. This function never owns COMMIT.
pub struct VerifiedTruthCommitExecution<'a> {
    pub run_id: Uuid,
    pub instance: &'a str,
    pub tenant: &'a str,
    pub parent_run: &'a str,
    pub child_run: &'a str,
    pub dispatch: &'a str,
    pub parent_start: &'a [u8],
    pub source: &'a [u8],
}

pub async fn execute_verified_truth_commit_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    identity: VerifiedTruthCommitExecution<'_>,
) -> Result<VerifiedTruthCommitReceiptV1, Failure> {
    let input =
        truth_domain::operation_owner_schema_json::decode_verified_truth_commit(identity.source)?;
    let (receipt_id, previous): (Uuid, Option<Vec<u8>>) = sqlx::query_as(
        "SELECT * FROM pipeline.prepare_verified_truth_commit_v1($1,$2,$3,$4,$5,$6,$7,$8)",
    )
    .bind(identity.run_id)
    .bind(identity.instance)
    .bind(identity.tenant)
    .bind(identity.parent_run)
    .bind(identity.child_run)
    .bind(identity.dispatch)
    .bind(identity.parent_start)
    .bind(identity.source)
    .fetch_one(&mut **tx)
    .await
    .map_err(database_failure)?;
    if let Some(bytes) = previous {
        let receipt: VerifiedTruthCommitReceiptV1 =
            serde_json::from_slice(&bytes).map_err(|_| Failure::ReceiptConflict)?;
        if receipt.receipt_id != receipt_id.to_string()
            || !receipt.matches_request(&input)
            || serde_json::to_vec(&receipt).map_err(|_| Failure::ReceiptConflict)? != bytes
        {
            return Err(Failure::ReceiptConflict);
        }
        return Ok(receipt);
    }
    let prepared =
        prepare_verified_truth_commit_in_tx(tx, identity.tenant, &input.context_key).await?;
    let applied = prepared
        .apply(tx, &identity.run_id.to_string(), &input)
        .await?;
    let receipt = VerifiedTruthCommitReceiptV1 {
        receipt_id: receipt_id.to_string(),
        context_key: input.context_key.clone(),
        candidate_set_sha256: input.candidate_set_sha256.clone(),
        adjudication_sha256: input.adjudication_sha256.clone(),
        verified_rule_count: u32::try_from(applied.verified_rule_count)
            .map_err(|_| Failure::ResultTooLarge)?,
        demoted_rule_count: u32::try_from(applied.demoted_rule_count)
            .map_err(|_| Failure::ResultTooLarge)?,
        changed_truth_keys: applied.changed_truth_keys,
    };
    if !receipt.matches_request(&input) {
        return Err(Failure::ReceiptConflict);
    }
    let bytes = serde_json::to_vec(&receipt).map_err(|_| Failure::ReceiptConflict)?;
    let recorded: Vec<u8> =
        sqlx::query_scalar("SELECT pipeline.finish_verified_truth_commit_v1($1,$2,$3)")
            .bind(receipt_id)
            .bind(identity.dispatch)
            .bind(&bytes)
            .fetch_one(&mut **tx)
            .await
            .map_err(database_failure)?;
    if recorded != bytes {
        return Err(Failure::ReceiptConflict);
    }
    Ok(receipt)
}
