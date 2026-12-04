//! PostgreSQL-owned deletion intent for verified Truth projections.
//! Registry deletion and revisioned Outbox insertion share the caller's
//! transaction. Never call Qdrant here.
use primitives::errors::DomainError;
use sqlx::{Postgres, Transaction};

use crate::sqlx_outbox_adapter::{
    insert_verified_rule_outbox_in_tx, lock_and_ensure_verified_rules_writable_in_tx,
    OutboxEnvelope,
};

const COLLECTION: &str = "verified_rules_4";

fn stage_error(stage: &str, run_id: &str, error: impl std::fmt::Display) -> DomainError {
    DomainError::InfraUnavailable {
        message: format!("knowledge.project_verified_rules stage={stage} run_id={run_id}: {error}"),
    }
}

/// Stage a complete Truth projection tombstone in the caller's SQL transaction.
/// A failure inserting the event rolls back the registry deletion (and any
/// earlier canonical Truth mutations), without touching external Qdrant.
pub async fn stage_rule_point_deletes_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    run_id: &str,
    rule_ids: &[String],
) -> Result<(), DomainError> {
    if rule_ids.is_empty() {
        return Ok(());
    }
    let ids = rule_ids
        .iter()
        .filter(|id| !id.trim().is_empty())
        .cloned()
        .collect::<std::collections::BTreeSet<_>>();
    if ids.is_empty() {
        return Ok(());
    }
    let ordered_ids = ids.iter().cloned().collect::<Vec<_>>();
    lock_and_ensure_verified_rules_writable_in_tx(tx, &ordered_ids)
        .await
        .map_err(|err| stage_error("verified_rule_uncertainty_fence", run_id, err))?;
    let events = ids
        .iter()
        .map(|rule_id| {
            let event = projection_contracts::projection_outbox::qdrant_rule_delete(
                run_id, rule_id, COLLECTION,
            );
            OutboxEnvelope {
                run_id: run_id.to_string(),
                aggregate_type: event.aggregate_type,
                aggregate_key: event.aggregate_key,
                target_system: event.target_system,
                event_type: event.event_type,
                payload_type: event.payload_type,
                schema_version: event.schema_version,
                idempotency_key: event.idempotency_key,
                payload_bytes: event.payload_bytes,
            }
        })
        .collect::<Vec<_>>();
    sqlx::query(
        "DELETE FROM kb.qdrant_points
         WHERE collection_name = $1
           AND entity_type = 'rule_instance'
           AND entity_key = ANY($2)",
    )
    .bind(COLLECTION)
    .bind(&ordered_ids)
    .execute(&mut **tx)
    .await
    .map_err(|err| stage_error("delete_registry", run_id, err))?;
    for event in &events {
        insert_verified_rule_outbox_in_tx(tx, event)
            .await
            .map_err(|err| stage_error("revisioned_tombstone", run_id, err))?;
    }
    Ok(())
}
