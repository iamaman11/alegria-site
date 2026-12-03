//! PostgreSQL-owned Truth/HITL queue. Canonical reconciliation, human review
//! and exact-source guards live alongside their authoritative transactions.
use anyhow::Context;
use primitives::errors::DomainError;
use serde::Serialize;
use serde_json::{json, Value};
use sqlx::{types::Json, PgPool, Row};
use std::collections::BTreeSet;
use truth_domain::review_decisions::{
    TruthHumanReviewDecisionV1, TruthReviewQueueStateV1, TruthReviewRecordedV1,
    TruthReviewRecordingV1, TruthReviewRequestInputV1, TruthReviewRequestedV1,
    TruthReviewTaskIdentityV1, TruthReviewerDecisionInputV1,
};

fn contract_violation(message: impl Into<String>) -> DomainError {
    DomainError::ContractViolation {
        message: message.into(),
    }
}

fn infra_unavailable(message: impl Into<String>) -> DomainError {
    DomainError::InfraUnavailable {
        message: message.into(),
    }
}

pub async fn write_context_fragment<T: Serialize>(
    pool: &PgPool,
    task_id: i64,
    key: &str,
    payload: &T,
) -> std::result::Result<(), DomainError> {
    let json = serde_json::to_string(payload).map_err(|e| {
        contract_violation(format!("failed to serialize HITL context fragment: {e}"))
    })?;
    sqlx::query(
        "UPDATE pipeline.hitl_tasks
         SET context = jsonb_set(COALESCE(context, '{}'::jsonb), $1::text[], $2::jsonb, true),
             updated_at = now()
         WHERE id = $3",
    )
    .bind(vec![key])
    .bind(json)
    .bind(task_id)
    .execute(pool)
    .await
    .map_err(|e| infra_unavailable(e.to_string()))?;
    Ok(())
}

pub async fn count_open_hitl_tasks(pool: &PgPool) -> anyhow::Result<i64> {
    sqlx::query_scalar("SELECT count(*)::bigint FROM pipeline.hitl_tasks WHERE status = 'pending'")
        .fetch_one(pool)
        .await
        .context("count open hitl tasks")
}

// Truth review is an operator decision, never an alternative verification
// engine. The existing site.seo_hitl_tasks queue owns identity and audit.
// Source-backed candidates remain epistemically "needs_hitl" until the
// independent truth adjudicator reruns successfully.
pub async fn reconcile_truth_candidate_reviews(
    pool: &PgPool,
    context_key: &str,
    run_id: &str,
) -> std::result::Result<u64, DomainError> {
    let mut tx = pool
        .begin()
        .await
        .map_err(|e| infra_unavailable(e.to_string()))?;
    let count = reconcile_truth_candidate_reviews_in_tx(&mut tx, context_key, run_id).await?;
    tx.commit()
        .await
        .map_err(|e| infra_unavailable(e.to_string()))?;
    Ok(count)
}

/// Reconcile canonical Truth review state inside the owning SQL transaction.
pub async fn reconcile_truth_candidate_reviews_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    context_key: &str,
    run_id: &str,
) -> std::result::Result<u64, DomainError> {
    if context_key.trim().is_empty() || run_id.trim().is_empty() {
        return Err(contract_violation(
            "truth HITL context_key and run_id are required",
        ));
    }
    // One canonical SQL policy is shared by the existing app writer and the
    // admission-gated SECURITY DEFINER owner function. The SQL helper is
    // SECURITY INVOKER: calling it alone never elevates a restricted worker.
    let created: i64 =
        sqlx::query_scalar("SELECT site.reconcile_truth_candidate_reviews_v1($1, $2)")
            .bind(context_key)
            .bind(run_id)
            .fetch_one(&mut **tx)
            .await
            .map_err(|e| infra_unavailable(e.to_string()))?;
    Ok(created as u64)
}

/// A rejection is a conservative input to the *existing* canonical
/// adjudication. Approval is intentionally not returned as verification.
/// Exact evidence fingerprint supplied by the canonical Rust adjudicator.
/// JSON comparisons and review storage belong only to this infrastructure
/// adapter; Temporal handles typed candidate IDs and typed truth decisions.
#[derive(Debug, Clone)]
pub struct TruthReviewCandidateSnapshot {
    pub candidate_id: String,
    pub context_key: String,
    pub source_snapshot_hash: String,
    pub source_url: String,
    pub role: String,
    pub concept: String,
    pub params: Value,
    pub scope: Value,
    pub evidence_quote: String,
    pub span_start: usize,
    pub span_end: usize,
    pub llm_provider: String,
    pub llm_model: String,
    pub prompt_version: String,
}

fn matches_exact_rejected_review(
    candidate: &TruthReviewCandidateSnapshot,
    payload: &Value,
) -> bool {
    let txt = |key: &str| payload.get(key).and_then(Value::as_str);
    txt("context_key") == Some(candidate.context_key.as_str())
        && txt("candidate_id") == Some(candidate.candidate_id.as_str())
        && txt("source_snapshot_hash") == Some(candidate.source_snapshot_hash.as_str())
        && txt("source_url") == Some(candidate.source_url.as_str())
        && txt("role") == Some(candidate.role.as_str())
        && txt("concept") == Some(candidate.concept.as_str())
        && payload.get("params") == Some(&candidate.params)
        && payload.get("scope") == Some(&candidate.scope)
        && txt("evidence_quote") == Some(candidate.evidence_quote.as_str())
        && payload.get("span_start").and_then(Value::as_u64) == Some(candidate.span_start as u64)
        && payload.get("span_end").and_then(Value::as_u64) == Some(candidate.span_end as u64)
        && txt("llm_provider") == Some(candidate.llm_provider.as_str())
        && txt("llm_model") == Some(candidate.llm_model.as_str())
        && txt("prompt_version") == Some(candidate.prompt_version.as_str())
        && payload.pointer("/review/decision").and_then(Value::as_str) == Some("reject")
}

pub async fn load_exact_rejected_truth_candidate_ids(
    pool: &PgPool,
    context_key: &str,
    candidates: &[TruthReviewCandidateSnapshot],
) -> std::result::Result<BTreeSet<String>, DomainError> {
    let payloads = load_rejected_truth_review_payloads(pool, context_key).await?;
    Ok(candidates
        .iter()
        .filter(|candidate| {
            candidate.context_key == context_key
                && payloads
                    .iter()
                    .any(|payload| matches_exact_rejected_review(candidate, payload))
        })
        .map(|candidate| candidate.candidate_id.clone())
        .collect())
}

pub async fn load_rejected_truth_review_payloads(
    pool: &PgPool,
    context_key: &str,
) -> std::result::Result<Vec<Value>, DomainError> {
    if context_key.trim().is_empty() {
        return Err(contract_violation("truth review context_key required"));
    }
    let rows = sqlx::query(
        r#"
        SELECT t.decision_payload
        FROM site.seo_hitl_tasks AS t
        JOIN extracted.rule_candidates AS c
          ON c.rule_candidate_id = t.blocking_execution_key
         AND c.context_key = t.scope_signature
        JOIN raw.sections AS s ON s.id = c.raw_section_id
        WHERE t.scope_signature = $1
          AND t.task_type = 'truth_candidate_review'
          AND t.queue_state = 'in_review'
          AND t.decision_payload->'review'->>'decision' = 'reject'
          AND c.epistemic_status IN ('needs_hitl', 'rejected')
          AND c.source_snapshot_hash = t.decision_payload->>'source_snapshot_hash'
          AND s.content_hash = c.source_snapshot_hash
        "#,
    )
    .bind(context_key)
    .fetch_all(pool)
    .await
    .map_err(|e| infra_unavailable(e.to_string()))?;
    Ok(rows
        .into_iter()
        .map(|row| row.get::<Json<Value>, _>("decision_payload").0)
        .collect())
}

/// Show bounded evidence context, never duplicate the original raw section
/// into the persisted review task. Byte offsets stay UTF-8 exact.
fn reviewer_evidence_excerpt(raw: &str, start: usize, end: usize) -> Option<String> {
    let matched = raw.get(start..end)?;
    let prefix = raw
        .get(..start)?
        .chars()
        .rev()
        .take(180)
        .collect::<Vec<_>>();
    let before = prefix.into_iter().rev().collect::<String>();
    let after = raw.get(end..)?.chars().take(220).collect::<String>();
    Some(format!("{before}{matched}{after}"))
}

pub async fn list_truth_candidate_reviews(
    pool: &PgPool,
    context_key: &str,
    limit: i64,
) -> std::result::Result<Vec<Value>, DomainError> {
    if context_key.trim().is_empty() || !(1..=500).contains(&limit) {
        return Err(contract_violation(
            "truth HITL context_key and limit 1..=500 required",
        ));
    }
    let rows = sqlx::query(
        r#"
        SELECT task_key, queue_state, decision_payload, audit_log_payload,
               updated_at::text AS updated_at
        FROM site.seo_hitl_tasks
        WHERE task_type = 'truth_candidate_review'
          AND scope_signature = $1
        ORDER BY created_at, task_key
        LIMIT $2
        "#,
    )
    .bind(context_key)
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(|e| infra_unavailable(e.to_string()))?;
    Ok(rows
        .into_iter()
        .map(|row| {
            json!({
                "task_key": row.get::<String, _>("task_key"),
                "queue_state": row.get::<String, _>("queue_state"),
                "candidate": row.get::<Json<Value>, _>("decision_payload").0,
                "audit_log": row.get::<Json<Value>, _>("audit_log_payload").0,
                "updated_at": row.get::<String, _>("updated_at"),
            })
        })
        .collect())
}

pub async fn show_truth_candidate_review(
    pool: &PgPool,
    task_key: &str,
) -> std::result::Result<Value, DomainError> {
    let row = sqlx::query(
        r#"
        SELECT task_key, queue_state, decision_payload, audit_log_payload,
               updated_at::text AS updated_at
        FROM site.seo_hitl_tasks
        WHERE task_type = 'truth_candidate_review' AND task_key = $1
        "#,
    )
    .bind(task_key)
    .fetch_optional(pool)
    .await
    .map_err(|e| infra_unavailable(e.to_string()))?
    .ok_or_else(|| contract_violation("truth review task not found"))?;
    let payload = row.get::<Json<Value>, _>("decision_payload").0;
    let candidate_id = payload
        .get("candidate_id")
        .and_then(Value::as_str)
        .ok_or_else(|| contract_violation("review candidate_id missing"))?;
    let section = sqlx::query(
        r#"
        SELECT s.content_md, s.content_hash, k.source_type
        FROM extracted.rule_candidates AS c
        JOIN raw.sections AS s ON s.id = c.raw_section_id
        LEFT JOIN kb.sources AS k ON k.source_key = c.source_key
        WHERE c.rule_candidate_id = $1
        "#,
    )
    .bind(candidate_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| infra_unavailable(e.to_string()))?;
    let evidence_context = section.map(|section| {
        let raw: String = section.get("content_md");
        let hash: String = section.get("content_hash");
        let start = payload.get("span_start").and_then(Value::as_u64);
        let end = payload.get("span_end").and_then(Value::as_u64);
        let excerpt = start
            .zip(end)
            .and_then(|(a, b)| reviewer_evidence_excerpt(&raw, a as usize, b as usize));
        let exact = start
            .zip(end)
            .and_then(|(a, b)| raw.get(a as usize..b as usize))
            .is_some_and(|span| {
                payload.get("evidence_quote").and_then(Value::as_str) == Some(span.trim())
            });
        json!({
            "excerpt": excerpt,
            "source_type": section.get::<Option<String>, _>("source_type"),
            "snapshot_matches": payload.get("source_snapshot_hash").and_then(Value::as_str)
                == Some(hash.as_str()),
            "quote_span_matches": exact,
        })
    });
    Ok(json!({
        "task_key": row.get::<String, _>("task_key"),
        "queue_state": row.get::<String, _>("queue_state"),
        "candidate": payload,
        "evidence_context": evidence_context,
        "audit_log": row.get::<Json<Value>, _>("audit_log_payload").0,
        "updated_at": row.get::<String, _>("updated_at"),
    }))
}

/// Request exactly one unresolved candidate. This uses the same canonical
/// reconciliation SQL as the context-wide writer, under the same advisory
/// context lock. The supplied run and tenant are server-bound by the caller;
/// no caller DTO, local GUC, or successful return constitutes admission.
/// This invoker-only adapter requires existing RLS-scoped read/write rights.
pub async fn request_truth_candidate_review_exact(
    pool: &PgPool,
    tenant_id: &str,
    run_id: &str,
    request: &TruthReviewRequestInputV1,
) -> std::result::Result<TruthReviewRequestedV1, DomainError> {
    let mut tx = pool
        .begin()
        .await
        .map_err(|e| infra_unavailable(e.to_string()))?;
    let result = request_truth_candidate_review_exact_in_tx(&mut tx, tenant_id, run_id, request)
        .await?;
    tx.commit()
        .await
        .map_err(|e| infra_unavailable(e.to_string()))?;
    Ok(result)
}

/// Caller-owned mutation boundary. Authorization and durable receipt must
/// be checked/written by the native owner in this SAME transaction.
/// An error requires rollback by the caller.
pub async fn request_truth_candidate_review_exact_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    tenant_id: &str,
    run_id: &str,
    request: &TruthReviewRequestInputV1,
) -> std::result::Result<TruthReviewRequestedV1, DomainError> {
    if !request.is_well_formed()
        || tenant_id.is_empty()
        || run_id.is_empty()
        || run_id.len() > 128
        || run_id.trim() != run_id
        || run_id.chars().any(char::is_control)
    {
        return Err(contract_violation("invalid exact truth review request"));
    }
    // Use the canonical context lock BEFORE locking candidate/task rows.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('truth-context|' || $1, 0))")
        .bind(&request.context_key)
        .execute(&mut **tx)
        .await
        .map_err(|e| infra_unavailable(e.to_string()))?;
    let candidate = sqlx::query(
        "SELECT c.source_snapshot_hash, c.evidence_quote, c.span_start,
                c.span_end, s.content_md, s.content_hash
         FROM extracted.rule_candidates c
         JOIN raw.sections s ON s.id = c.raw_section_id
         JOIN raw.pages p ON p.id = s.page_id
         WHERE c.rule_candidate_id = $1 AND c.context_key = $2
           AND c.tenant_id = $3 AND s.tenant_id = $3 AND p.tenant_id = $3
           AND c.evidence_section_id = s.id
           AND c.epistemic_status = 'needs_hitl'
         FOR SHARE OF c, s, p",
    )
    .bind(&request.candidate_id)
    .bind(&request.context_key)
    .bind(tenant_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|e| infra_unavailable(e.to_string()))?
    .ok_or_else(|| contract_violation("unresolved exact tenant candidate not found"))?;
    let source_hash: String = candidate.get("source_snapshot_hash");
    let section_hash: String = candidate.get("content_hash");
    let text: String = candidate.get("content_md");
    let quote: String = candidate.get("evidence_quote");
    let start: i32 = candidate.get("span_start");
    let end: i32 = candidate.get("span_end");
    if source_hash != request.source_snapshot_hash
        || section_hash != source_hash
        || start < 0
        || end <= start
        || quote.trim().is_empty()
        || text.get(start as usize..end as usize).map(str::trim) != Some(quote.as_str())
    {
        return Err(contract_violation("exact review source or quote changed"));
    }
    let created: i64 =
        sqlx::query_scalar("SELECT site.reconcile_truth_candidate_reviews_filtered_v1($1, $2, $3)")
            .bind(&request.context_key)
            .bind(run_id)
            .bind(&request.candidate_id)
            .fetch_one(&mut **tx)
            .await
            .map_err(|e| infra_unavailable(e.to_string()))?;
    if !(0..=1).contains(&created) {
        return Err(contract_violation("exact review created multiple tasks"));
    }
    let task_key = format!(
        "truth_candidate_review@1:{}:{}",
        request.candidate_id, request.source_snapshot_hash
    );
    let row = sqlx::query(
        "SELECT task_key, scope_signature, queue_state, decision_payload,
                encode(public.digest((decision_payload - 'review')::text, 'sha256'),
                       'hex') AS claim_digest
         FROM site.seo_hitl_tasks
         WHERE task_key = $1 AND task_type = 'truth_candidate_review'
           AND tenant_id = $2 AND scope_signature = $3
         FOR UPDATE",
    )
    .bind(&task_key)
    .bind(tenant_id)
    .bind(&request.context_key)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|e| infra_unavailable(e.to_string()))?
    .ok_or_else(|| contract_violation("exact review task missing after reconciliation"))?;
    let payload: Value = row.get::<Json<Value>, _>("decision_payload").0;
    let task = review_identity_from_row(&row, &payload)?;
    let queue_state: String = row.get("queue_state");
    let queue_state = TruthReviewQueueStateV1::from_storage_label(&queue_state)
        .ok_or_else(|| contract_violation("unknown truth review queue state"))?;
    if task.candidate_id != request.candidate_id
        || task.source_snapshot_hash != request.source_snapshot_hash
        || !queue_state.permits_vote()
    {
        return Err(contract_violation("exact review task no longer actionable"));
    }
    Ok(TruthReviewRequestedV1 {
        task,
        queue_state,
        created: created == 1,
    })
}

/// Load the exact identity from the same authoritative queue. The caller's
/// SQL identity/RLS must independently permit access to this context.
pub async fn read_truth_review_identity(
    pool: &PgPool,
    task_key: &str,
) -> std::result::Result<TruthReviewTaskIdentityV1, DomainError> {
    let row = sqlx::query(
        "SELECT task_key, scope_signature, decision_payload,
                encode(public.digest((decision_payload - 'review')::text, 'sha256'),
                       'hex') AS claim_digest
         FROM site.seo_hitl_tasks
         WHERE task_key = $1 AND task_type = 'truth_candidate_review'",
    )
    .bind(task_key)
    .fetch_optional(pool)
    .await
    .map_err(|e| infra_unavailable(e.to_string()))?
    .ok_or_else(|| contract_violation("truth review task not found"))?;
    let payload: Value = row.get::<Json<Value>, _>("decision_payload").0;
    review_identity_from_row(&row, &payload)
}

fn review_identity_from_row(
    row: &sqlx::postgres::PgRow,
    payload: &Value,
) -> std::result::Result<TruthReviewTaskIdentityV1, DomainError> {
    let field = |key: &str| {
        payload
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| contract_violation("truth review identity field missing"))
    };
    let task = TruthReviewTaskIdentityV1 {
        task_key: row.get("task_key"),
        context_key: field("context_key")?,
        candidate_id: field("candidate_id")?,
        source_snapshot_hash: field("source_snapshot_hash")?,
        claim_digest: row.get("claim_digest"),
    };
    if row.get::<String, _>("scope_signature") != task.context_key {
        return Err(contract_violation(
            "truth review context differs from task scope",
        ));
    }
    Ok(task)
}

/// Exact typed transaction entry point for a future restricted native owner.
/// The actor role is supplied by its authenticated server-side identity, NOT
/// by an untrusted request. This function does not issue authorization or
/// independently attest Temporal History; no new DB privileges are granted.
pub async fn decide_truth_candidate_review_exact(
    pool: &PgPool,
    expected: &TruthReviewTaskIdentityV1,
    actor_role: &str,
    input: &TruthReviewerDecisionInputV1,
) -> std::result::Result<TruthReviewRecordedV1, DomainError> {
    if !expected.is_well_formed() || !input.is_well_formed() {
        return Err(contract_violation(
            "invalid typed truth review identity or decision",
        ));
    }
    let mut tx = pool
        .begin()
        .await
        .map_err(|e| infra_unavailable(e.to_string()))?;
    let result =
        decide_truth_candidate_review_exact_in_tx(&mut tx, expected, actor_role, input).await?;
    tx.commit()
        .await
        .map_err(|e| infra_unavailable(e.to_string()))?;
    Ok(result)
}

/// Caller-owned exact vote mutation. The authenticated reviewer identity
/// and tenant-scoped SQL role are checked by the owner; an error requires
/// rollback. No receipt is minted here and no independent commit occurs.
pub async fn decide_truth_candidate_review_exact_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    expected: &TruthReviewTaskIdentityV1,
    actor_role: &str,
    input: &TruthReviewerDecisionInputV1,
) -> std::result::Result<TruthReviewRecordedV1, DomainError> {
    if !expected.is_well_formed() || !input.is_well_formed() {
        return Err(contract_violation(
            "invalid typed truth review identity or decision",
        ));
    }
    decide_truth_candidate_review_inner(
        tx,
        &expected.task_key,
        actor_role,
        input.decision,
        &input.reason,
        Some(expected),
    )
    .await
}

pub async fn decide_truth_candidate_review(
    pool: &PgPool,
    task_key: &str,
    actor_role: &str,
    decision: &str,
    reason: &str,
) -> std::result::Result<String, DomainError> {
    let decision = TruthHumanReviewDecisionV1::from_storage_label(decision)
        .ok_or_else(|| contract_violation("unknown truth review decision"))?;
    let mut tx = pool
        .begin()
        .await
        .map_err(|e| infra_unavailable(e.to_string()))?;
    let result =
        decide_truth_candidate_review_inner(&mut tx, task_key, actor_role, decision, reason, None)
            .await?;
    tx.commit()
        .await
        .map_err(|e| infra_unavailable(e.to_string()))?;
    Ok(result.queue_state.storage_label().to_owned())
}

// Existing application and exact native preparation share this single
// transaction and all existing current-candidate/quote/audit fences.
async fn decide_truth_candidate_review_inner(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    task_key: &str,
    actor_role: &str,
    typed_decision: TruthHumanReviewDecisionV1,
    reason: &str,
    expected: Option<&TruthReviewTaskIdentityV1>,
) -> std::result::Result<TruthReviewRecordedV1, DomainError> {
    let actor_role = actor_role.trim();
    let reason = reason.trim();
    let invalid_review = || {
        contract_violation(
            "truth review needs a task, human actor, valid decision and explicit reason",
        )
    };
    if task_key.trim().is_empty()
        || actor_role.is_empty()
        || actor_role == "seo_system"
        || reason.is_empty()
    {
        return Err(invalid_review());
    }
    let decision = typed_decision.storage_label();
    // Acquire the same context advisory lock before taking the task row
    // lock. Legacy callers read the scope without locking, then verify the
    // authoritative scope again under FOR UPDATE.
    let context: String = sqlx::query_scalar(
        "SELECT scope_signature FROM site.seo_hitl_tasks
         WHERE task_key = $1 AND task_type = 'truth_candidate_review'",
    )
    .bind(task_key)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|e| infra_unavailable(e.to_string()))?
    .ok_or_else(|| contract_violation("truth review task not found"))?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('truth-context|' || $1, 0))")
        .bind(&context)
        .execute(&mut **tx)
        .await
        .map_err(|e| infra_unavailable(e.to_string()))?;
    let row = sqlx::query(
        "SELECT task_key, scope_signature, queue_state, decision_payload,
                encode(public.digest((decision_payload - 'review')::text, 'sha256'),
                       'hex') AS claim_digest
         FROM site.seo_hitl_tasks
         WHERE task_key = $1 AND task_type = 'truth_candidate_review'
         FOR UPDATE",
    )
    .bind(task_key)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|e| infra_unavailable(e.to_string()))?
    .ok_or_else(|| contract_violation("truth review task not found"))?;
    let state: String = row.get("queue_state");
    let state = TruthReviewQueueStateV1::from_storage_label(&state)
        .ok_or_else(|| contract_violation("unknown truth review queue state"))?;
    let payload: Value = row.get::<Json<Value>, _>("decision_payload").0;
    let identity = review_identity_from_row(&row, &payload)?;
    if context != identity.context_key || expected.is_some_and(|expected| expected != &identity)
    {
        return Err(contract_violation(
            "truth review claim changed; reload exact task",
        ));
    }
    let candidate_id = identity.candidate_id.as_str();
    let snapshot = identity.source_snapshot_hash.as_str();
    // A stable source hash does not prove that the extracted proposition is
    // unchanged: parser revisions can replace the quote, scope and params.
    // Lock the current candidate and original section for this decision.
    let current = sqlx::query(
        r#"
        SELECT c.epistemic_status, c.source_snapshot_hash, c.source_key,
               c.role, c.concept_canonical_key, c.params, c.scope,
               c.evidence_quote, c.span_start, c.span_end,
               c.llm_provider, c.llm_model, c.prompt_version,
               s.content_hash, s.content_md
        FROM extracted.rule_candidates AS c
        JOIN raw.sections AS s ON s.id = c.raw_section_id
        WHERE c.rule_candidate_id = $1 AND c.context_key = $2
        FOR SHARE OF c, s
        "#,
    )
    .bind(candidate_id)
    .bind(&identity.context_key)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|e| infra_unavailable(e.to_string()))?
    .ok_or_else(|| contract_violation("review source candidate no longer exists"))?;
    let current_hash: String = current.get("source_snapshot_hash");
    let section_hash: String = current.get("content_hash");
    let section_text: String = current.get("content_md");
    let span_start: i32 = current.get("span_start");
    let span_end: i32 = current.get("span_end");
    let evidence_span = if span_start >= 0 && span_end > span_start {
        section_text.get(span_start as usize..span_end as usize)
    } else {
        None
    };
    let candidate_unchanged = current.get::<String, _>("epistemic_status") == "needs_hitl"
        && current_hash == snapshot
        && section_hash == snapshot
        && payload.get("source_url").and_then(Value::as_str)
            == Some(current.get::<String, _>("source_key").as_str())
        && payload.get("role").and_then(Value::as_str)
            == Some(current.get::<String, _>("role").as_str())
        && payload.get("concept").and_then(Value::as_str)
            == Some(current.get::<String, _>("concept_canonical_key").as_str())
        && payload.get("params") == Some(&current.get::<Json<Value>, _>("params").0)
        && payload.get("scope") == Some(&current.get::<Json<Value>, _>("scope").0)
        && payload.get("span_start").and_then(Value::as_i64) == Some(span_start as i64)
        && payload.get("span_end").and_then(Value::as_i64) == Some(span_end as i64)
        && payload.get("evidence_quote").and_then(Value::as_str)
            == Some(current.get::<String, _>("evidence_quote").as_str())
        && evidence_span.is_some_and(|span| {
            Some(span.trim()) == payload.get("evidence_quote").and_then(Value::as_str)
        })
        && payload.get("llm_provider").and_then(Value::as_str)
            == Some(current.get::<String, _>("llm_provider").as_str())
        && payload.get("llm_model").and_then(Value::as_str)
            == Some(current.get::<String, _>("llm_model").as_str())
        && payload.get("prompt_version").and_then(Value::as_str)
            == Some(current.get::<String, _>("prompt_version").as_str());
    if !candidate_unchanged {
        return Err(contract_violation(
            "reviewed candidate, original section or source claim changed; re-review required",
        ));
    }

    // An exact repeated operator command is a no-op, including after resolution.
    let previous = payload.get("review");
    if previous.is_some_and(|review| {
        review.get("actor_role").and_then(Value::as_str) == Some(actor_role)
            && review.get("decision").and_then(Value::as_str) == Some(decision)
            && review.get("reason").and_then(Value::as_str) == Some(reason)
    }) {
        return Ok(TruthReviewRecordedV1 {
            task: identity,
            decision: typed_decision,
            queue_state: state,
            recording: TruthReviewRecordingV1::AlreadyRecorded,
        });
    }
    if !state.permits_vote()
        || previous.is_some_and(|review| {
            review
                .get("decision")
                .and_then(Value::as_str)
                .and_then(TruthHumanReviewDecisionV1::from_storage_label)
                .is_some_and(TruthHumanReviewDecisionV1::is_final_vote)
        })
    {
        return Err(contract_violation(
            "truth review already decided; do not overwrite its audit",
        ));
    }
    // Remain actionable until independent Truth adjudication; no vote
    // grants VERIFIED. The domain owns the typed decision/queue mapping.
    let next_state = typed_decision.next_queue_state();
    // In particular, "approve" is NOT a verified candidate and does not
    // write to extracted.rule_candidates or verified.rule_instances.
    let recorded = json!({
        "actor_role": actor_role,
        "decision": decision,
        "reason": reason,
        "recheck_required": true,
        "auto_verification": false,
    });
    sqlx::query(
        r#"
        UPDATE site.seo_hitl_tasks
        SET queue_state = $2, current_owner_role = $3,
            decision_payload = jsonb_set(decision_payload, '{review}', $4::jsonb, true),
            audit_log_payload = audit_log_payload || jsonb_build_array(
                jsonb_build_object('event', 'truth_review_decided',
                    'actor_role', $3::text, 'decision', $5::text,
                    'reason', $6::text, 'recheck_required', true, 'at', now())),
            updated_at = now()
        WHERE task_key = $1 AND task_type = 'truth_candidate_review'
        "#,
    )
    .bind(task_key)
    .bind(next_state)
    .bind(actor_role)
    .bind(Json(recorded))
    .bind(decision)
    .bind(reason)
    .execute(&mut **tx)
    .await
    .map_err(|e| infra_unavailable(e.to_string()))?;
    Ok(TruthReviewRecordedV1 {
        task: identity,
        decision: typed_decision,
        queue_state: TruthReviewQueueStateV1::from_storage_label(next_state)
            .expect("typed human decision produces a known queue state"),
        recording: TruthReviewRecordingV1::Recorded,
    })
}

#[cfg(test)]
mod exact_truth_review_match_tests {
    use super::*;

    fn candidate() -> TruthReviewCandidateSnapshot {
        TruthReviewCandidateSnapshot {
            candidate_id: "candidate-1".to_string(),
            context_key: "ES|tourist||BY".to_string(),
            source_snapshot_hash: "section-hash".to_string(),
            source_url: "https://example.gov/fees".to_string(),
            role: "FEE_ITEM".to_string(),
            concept: "consular_fee".to_string(),
            params: json!({"amount": 35, "currency": "EUR"}),
            scope: json!({}),
            evidence_quote: "Consular fee is 35 EUR".to_string(),
            span_start: 0,
            span_end: 22,
            llm_provider: "chat_manual".to_string(),
            llm_model: "gpt-6".to_string(),
            prompt_version: "truth_prompt@1".to_string(),
        }
    }

    #[test]
    fn reject_only_on_exact_claim_and_source_not_on_approval() {
        let candidate = candidate();
        let mut review = json!({
            "candidate_id": candidate.candidate_id,
            "context_key": candidate.context_key,
            "source_snapshot_hash": candidate.source_snapshot_hash,
            "source_url": candidate.source_url,
            "role": candidate.role,
            "concept": candidate.concept,
            "params": candidate.params,
            "scope": candidate.scope,
            "evidence_quote": candidate.evidence_quote,
            "span_start": candidate.span_start,
            "span_end": candidate.span_end,
            "llm_provider": candidate.llm_provider,
            "llm_model": candidate.llm_model,
            "prompt_version": candidate.prompt_version,
            "review": {"decision": "reject"},
        });
        assert!(matches_exact_rejected_review(&candidate, &review));
        review["review"]["decision"] = json!("approve");
        assert!(!matches_exact_rejected_review(&candidate, &review));
        review["review"]["decision"] = json!("reject");
        review["evidence_quote"] = json!("changed claim");
        assert!(!matches_exact_rejected_review(&candidate, &review));
        review["evidence_quote"] = json!(candidate.evidence_quote);
        review["source_snapshot_hash"] = json!("other source snapshot");
        assert!(!matches_exact_rejected_review(&candidate, &review));
    }
}
