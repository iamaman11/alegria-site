//! Concrete Voyage/Qdrant/PostgreSQL/Outbox effects for the Knowledge
//! projection of globally verified Truth. SQL metadata and delivery intent
//! must commit atomically; Qdrant stays a rebuildable projection.

use async_trait::async_trait;
use primitives::{errors::DomainError, qdrant_point_id::qdrant_point_id_v1};
use seo_ports::{
    knowledge::{VerifiedRuleEmbeddingBatch, VerifiedRuleUpsertBatch},
    VerifiedRuleEmbeddingPort,
};
use sqlx::{Postgres, Transaction};

use super::{
    sqlx_outbox_adapter, sqlx_runtime_outbox_adapter, sqlx_seo_adapter,
    voyage_api_adapter::{
        VoyageClient, VoyageEmbeddingOptions, VoyageInputType, VoyageOutputDtype,
    },
};

const COLLECTION: &str = "verified_rules_4";

pub struct VerifiedRuleEmbeddingAdapter;

fn env_flag(name: &str) -> bool {
    std::env::var(name).ok().is_some_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

fn stage_error(stage: &str, run_id: &str, error: impl std::fmt::Display) -> DomainError {
    DomainError::InfraUnavailable {
        message: format!("knowledge.project_verified_rules stage={stage} run_id={run_id}: {error}"),
    }
}

async fn lock_projection_keys_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    run_id: &str,
    rule_ids: &[String],
) -> Result<(), DomainError> {
    // The PG owner checks the committed uncertainty marker under the SAME
    // per-rule advisory locks used by delivery. A previous provider request
    // may still arrive after its sender timed out; mutating newer Truth while
    // that outcome is unknown would make a late Qdrant write authoritative.
    postgres_store::sqlx_outbox_adapter::lock_and_ensure_verified_rules_writable_in_tx(tx, rule_ids)
        .await
        .map_err(|err| stage_error("verified_rule_uncertainty_fence", run_id, err))
}

/// Stage the canonical PostgreSQL tombstone in the caller's transaction.
pub async fn stage_rule_point_deletes_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    run_id: &str,
    _context_key: &str,
    rule_ids: &[String],
) -> Result<(), DomainError> {
    postgres_store::verified_truth_projection::stage_rule_point_deletes_in_tx(tx, run_id, rule_ids)
        .await
}

/// Called after Voyage embeddings have been prepared, but while the same
/// canonical Truth transaction is still open. Outbox and registry are written
/// together; the external Qdrant write remains asynchronous after commit.
pub async fn stage_rule_upserts_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    change: &VerifiedRuleUpsertBatch,
    embeddings: VerifiedRuleEmbeddingBatch,
) -> Result<(), DomainError> {
    let ids = change
        .upserts
        .iter()
        .map(|candidate| candidate.rule_instance_id.clone())
        .collect::<Vec<_>>();
    lock_projection_keys_in_tx(tx, &change.run_id, &ids).await?;
    let mut events = Vec::with_capacity(change.upserts.len());
    for (candidate, vector) in change.upserts.iter().zip(embeddings.vectors) {
        let event = seo_steps::outbox_builder::qdrant_rule_upsert(
            &change.run_id,
            &candidate.rule_instance_id,
            &change.context_key,
            &candidate.role_type,
            &candidate.concept_key,
            &candidate.role_type,
            &candidate.source_key,
            COLLECTION,
            vector.iter().map(|value| *value as f64).collect(),
        );
        events.push(sqlx_outbox_adapter::OutboxEnvelope {
            run_id: change.run_id.clone(),
            aggregate_type: event.aggregate_type,
            aggregate_key: event.aggregate_key,
            target_system: event.target_system,
            event_type: event.event_type,
            payload_type: event.payload_type,
            schema_version: event.schema_version,
            idempotency_key: event.idempotency_key,
            payload_bytes: event.payload_bytes,
        });
        let point_id = qdrant_point_id_v1(COLLECTION, "rule_instance", &candidate.rule_instance_id);
        sqlx_seo_adapter::upsert_qdrant_rule_point_in_tx(
            tx,
            &point_id,
            &candidate.rule_instance_id,
            COLLECTION,
            &embeddings.model,
            "verified_rules_4@1",
        )
        .await?;
    }
    sqlx_runtime_outbox_adapter::outbox_emit_many_in_tx(tx, &events).await?;
    Ok(())
}

#[async_trait]
impl VerifiedRuleEmbeddingPort for VerifiedRuleEmbeddingAdapter {
    fn retrieval_required(&self) -> bool {
        env_flag("RETRIEVAL_CAPABILITY_REQUIRED")
    }

    async fn embed_rule_texts(
        &self,
        run_id: &str,
        texts: &[String],
    ) -> Result<Option<VerifiedRuleEmbeddingBatch>, DomainError> {
        let key = match std::env::var("VOYAGE_API_KEY") {
            Ok(value) => value,
            Err(_) => return Ok(None),
        };
        let model = std::env::var("VOYAGE_MODEL").unwrap_or_else(|_| "voyage-4-large".to_string());
        let voyage = VoyageClient::new(key, model.clone());
        let vectors = voyage
            .embed_all_with_settings(
                texts,
                &VoyageEmbeddingOptions {
                    input_type: Some(VoyageInputType::Document),
                    output_dimension: Some(1024),
                    output_dtype: Some(VoyageOutputDtype::Float),
                    truncation: Some(false),
                },
            )
            .await
            .map_err(|err| stage_error("embed", run_id, err))?;
        Ok(Some(VerifiedRuleEmbeddingBatch { model, vectors }))
    }
}
