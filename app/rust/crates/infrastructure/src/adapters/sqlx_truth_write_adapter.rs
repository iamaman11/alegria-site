//! The single PostgreSQL owner of the verified Truth state transition.
//!
//! The caller first validates evidence, decides semantic outcomes in
//! `truth_domain`, and prepares optional external embeddings. This adapter
//! commits candidates, HITL, rule instances, projection Outbox, and the
//! typed step result atomically. No external Qdrant or Temporal call occurs
//! while the transaction is open.

use std::collections::BTreeMap;

use postgres_store::verified_truth_state::{apply_verified_truth_rows_in_tx, PreparedTruthRows};
use primitives::errors::DomainError;
use seo_ports::knowledge::{VerifiedRuleEmbeddingBatch, VerifiedRuleUpsertBatch};
use sqlx::{PgPool, Postgres, Transaction};
use truth_domain::review_decisions::TruthAdjudicationCandidateDecision;
use truth_domain::semantic_truth_write::SemanticTruthWriteOutcome;

use super::proto_runtime_payload_store::RuntimeProtoPayload;
use super::{
    raw_crawl_adapter, sqlx_seo_adapter, sqlx_step_ledger_adapter, verified_rule_projection_adapter,
};

mod preflight;
mod source_fence;
use preflight::validate_prepared_truth_write;
pub(in crate::adapters) use source_fence::lock_and_validate_prepared_sources_in_tx;

/// Read-only idempotent replay before any external embedding call. The
/// transaction below repeats this check under the context lock.
pub async fn completed_verified_truth_write<O: RuntimeProtoPayload>(
    pool: &PgPool,
    run_id: &str,
    idempotency_key: &str,
) -> Result<Option<O>, DomainError> {
    sqlx_step_ledger_adapter::load_completed_step_result::<O>(
        pool,
        run_id,
        "verified_truth_write",
        idempotency_key,
    )
    .await
}

/// Prepared data, not a second Truth policy. An outcome is decided by the
/// domain and all source sections have already passed preflight validation.
pub struct PreparedTruthWrite<'a, I> {
    pub pool: &'a PgPool,
    pub run_id: &'a str,
    pub context_key: &'a str,
    pub step_input: &'a I,
    pub decisions: &'a [TruthAdjudicationCandidateDecision],
    pub semantic_slots: &'a [String],
    pub semantic_outcomes: BTreeMap<String, SemanticTruthWriteOutcome<'a>>,
    pub raw_by_section: &'a BTreeMap<i64, raw_crawl_adapter::RawSectionRecord>,
    pub projection_change: &'a VerifiedRuleUpsertBatch,
    pub projection_embeddings: Option<VerifiedRuleEmbeddingBatch>,
}

/// Own one COMMIT and its run-order fencing. The output constructor belongs
/// to the caller's typed Activity contract; the *actual* serialized output
/// is written to the step journal before committing.
pub async fn commit_verified_truth_write<'a, I, O>(
    prepared: PreparedTruthWrite<'a, I>,
    make_output: impl FnOnce(usize, usize, Vec<String>) -> O,
) -> Result<O, DomainError>
where
    I: RuntimeProtoPayload,
    O: RuntimeProtoPayload,
{
    let PreparedTruthWrite {
        pool,
        run_id,
        context_key,
        step_input,
        decisions,
        semantic_slots,
        semantic_outcomes,
        raw_by_section,
        projection_change,
        projection_embeddings,
    } = prepared;

    validate_prepared_truth_write(
        run_id,
        context_key,
        decisions,
        semantic_slots,
        &semantic_outcomes,
        raw_by_section,
        projection_change,
        projection_embeddings.as_ref(),
    )?;

    let mut tx = pool
        .begin()
        .await
        .map_err(|error| DomainError::InfraUnavailable {
            message: format!("verified_truth_write begin transaction: {error}"),
        })?;
    // First serialize all writers to this context, then lock semantic
    // identities in a stable order. The journal replay is checked under lock.
    sqlx_seo_adapter::lock_truth_context_in_tx(&mut tx, context_key).await?;
    let replay: Option<O> = sqlx_step_ledger_adapter::load_completed_step_result_in_tx(
        &mut tx,
        run_id,
        "verified_truth_write",
        1,
        step_input,
    )
    .await?;
    if let Some(previous) = replay {
        return Ok(previous);
    }
    sqlx_seo_adapter::reject_stale_truth_run_in_tx(&mut tx, run_id, context_key).await?;
    let result = apply_verified_truth_state_in_tx(
        &mut tx,
        PreparedTruthStateWrite {
            run_id,
            context_key,
            decisions,
            semantic_slots,
            semantic_outcomes,
            raw_by_section,
            projection_change,
            projection_embeddings,
        },
    )
    .await?;
    let output = make_output(
        result.verified_rule_count,
        result.demoted_rule_count,
        result.changed_truth_keys,
    );
    sqlx_step_ledger_adapter::complete_step_execution_with_output_in_tx(
        &mut tx,
        run_id,
        "verified_truth_write",
        1,
        step_input,
        &output,
    )
    .await?;
    tx.commit()
        .await
        .map_err(|error| DomainError::InfraUnavailable {
            message: format!("verified_truth_write commit transaction: {error}"),
        })?;
    Ok(output)
}

/// Prepared mutation data is independent of the legacy RuntimeProtoPayload
/// and journal. Keep it private until an independent native admission and
/// receipt owner can prove the same authoritative preconditions.
struct PreparedTruthStateWrite<'a> {
    run_id: &'a str,
    context_key: &'a str,
    decisions: &'a [TruthAdjudicationCandidateDecision],
    semantic_slots: &'a [String],
    semantic_outcomes: BTreeMap<String, SemanticTruthWriteOutcome<'a>>,
    raw_by_section: &'a BTreeMap<i64, raw_crawl_adapter::RawSectionRecord>,
    projection_change: &'a VerifiedRuleUpsertBatch,
    projection_embeddings: Option<VerifiedRuleEmbeddingBatch>,
}

struct AppliedTruthState {
    verified_rule_count: usize,
    demoted_rule_count: usize,
    changed_truth_keys: Vec<String>,
}

/// Single canonical Truth/Outbox mutation implementation. The caller MUST
/// hold the context lock, validate prepared decisions and source authority,
/// check replay and reject stale run order before invoking this function.
/// The enclosing transaction owns the durable journal/receipt and COMMIT.
async fn apply_verified_truth_state_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    prepared: PreparedTruthStateWrite<'_>,
) -> Result<AppliedTruthState, DomainError> {
    let PreparedTruthStateWrite {
        run_id,
        context_key,
        decisions,
        semantic_slots,
        semantic_outcomes,
        raw_by_section,
        projection_change,
        projection_embeddings,
    } = prepared;
    let staged_upserts = if projection_embeddings.is_some() {
        projection_change
            .upserts
            .iter()
            .map(|candidate| candidate.rule_instance_id.as_str())
            .collect()
    } else {
        std::collections::BTreeSet::new()
    };
    let applied = apply_verified_truth_rows_in_tx(
        tx,
        PreparedTruthRows {
            run_id,
            context_key,
            decisions,
            semantic_slots,
            semantic_outcomes,
            raw_by_section,
        },
        &staged_upserts,
    )
    .await?;
    verified_rule_projection_adapter::stage_rule_point_deletes_in_tx(
        tx,
        run_id,
        context_key,
        &applied.required_projection_deletes,
    )
    .await?;
    if let Some(embeddings) = projection_embeddings {
        verified_rule_projection_adapter::stage_rule_upserts_in_tx(
            tx,
            projection_change,
            embeddings,
        )
        .await?;
    }
    Ok(AppliedTruthState {
        verified_rule_count: applied.verified_rule_count,
        demoted_rule_count: applied.demoted_rule_count,
        changed_truth_keys: applied.changed_truth_keys,
    })
}
