//! Canonical transactional Outbox enqueue; no provider transport.
use crate::sqlx_error::classify_sqlx;
use crate::sqlx_outbox_adapter::OutboxEnvelope;
use contracts::generated::alegria::sync::v1::SeoCmsEventPayload;
use primitives::errors::DomainError;
use prost::Message;
use sqlx::PgPool;

/// Canonical CMS event envelope used by both publication paths and the
/// existing transactional Outbox writer. No provider effect is performed.
pub fn cms_event_outbox(event: &SeoCmsEventPayload, run_id: &str) -> OutboxEnvelope {
    OutboxEnvelope {
        run_id: run_id.to_string(),
        aggregate_type: "cms_page".to_string(),
        aggregate_key: event.page_node_key.clone(),
        target_system: "cms".to_string(),
        event_type: event.event_type.clone(),
        payload_type: "alegria.outbox.seo_cms_event.v1".to_string(),
        schema_version: 1,
        // Event identity is durable; protobuf map serialization order is not.
        idempotency_key: primitives::hash::content_hash_v1(&format!(
            "{}|{}",
            event.event_key, event.event_type
        )),
        payload_bytes: event.encode_to_vec(),
    }
}

pub async fn outbox_emit_many(
    pool: &PgPool,
    events: &[OutboxEnvelope],
) -> std::result::Result<i64, DomainError> {
    if events.is_empty() {
        return Ok(0);
    }
    if events
        .iter()
        .any(|event| event.target_system == "qdrant" && event.aggregate_type == "rule_instance")
    {
        return Err(DomainError::ContractViolation {
            message: "verified-rule Qdrant Outbox events require atomic Truth staging".into(),
        });
    }
    let mut tx = pool.begin().await.map_err(classify_sqlx)?;
    let emitted = outbox_emit_many_in_tx(&mut tx, events).await?;
    tx.commit().await.map_err(classify_sqlx)?;
    Ok(emitted)
}

// The same canonical outbox writer also supports the publishing transaction:
// a CMS "published" row may never commit without its corresponding event.
pub async fn outbox_emit_many_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    events: &[OutboxEnvelope],
) -> std::result::Result<i64, DomainError> {
    // Even generic emitters must not bypass the canonical per-point Truth
    // barrier. All verified-rule projection intents participate in the same
    // advisory lock and fail closed while an earlier Qdrant RPC is uncertain.
    let verified_rule_ids = events
        .iter()
        .filter(|event| event.target_system == "qdrant" && event.aggregate_type == "rule_instance")
        .map(|event| event.aggregate_key.clone())
        .collect::<Vec<_>>();
    crate::sqlx_outbox_adapter::lock_and_ensure_verified_rules_writable_in_tx(
        tx,
        &verified_rule_ids,
    )
    .await
    .map_err(|err| DomainError::InfraUnavailable {
        message: format!("verified-rule Outbox enqueue blocked by uncertainty fence: {err}"),
    })?;
    let mut emitted: i64 = 0;
    for event in events {
        if event.target_system == "qdrant" && event.aggregate_type == "rule_instance" {
            // PostgreSQL alone owns the monotonically increasing per-rule
            // revision. The owner allocates it with the corresponding Outbox
            // insert in this SAME canonical Truth transaction, under the
            // uncertainty fence. An exact replay returns zero without
            // consuming a new revision. Generic inserts must never write an
            // unversioned verified-rule Qdrant intent.
            emitted += crate::sqlx_outbox_adapter::insert_verified_rule_outbox_in_tx(tx, event)
                .await
                .map_err(|err| DomainError::InfraUnavailable {
                    message: format!("verified-rule revisioned Outbox enqueue rejected: {err}"),
                })?;
            continue;
        }
        let payload_hash = primitives::hash::blake3_hex(event.payload_bytes());

        let res = sqlx::query(
            "INSERT INTO system.sync_outbox \
             (run_id, aggregate_type, aggregate_key, target_system, event_type, payload_type, schema_version, idempotency_key, payload_bytes, payload_hash, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, clock_timestamp()) \
             ON CONFLICT (aggregate_key, event_type, idempotency_key) WHERE idempotency_key <> '' DO NOTHING",
        )
        .bind(&event.run_id)
        .bind(&event.aggregate_type)
        .bind(&event.aggregate_key)
        .bind(&event.target_system)
        .bind(&event.event_type)
        .bind(&event.payload_type)
        .bind(event.schema_version)
        .bind(&event.idempotency_key)
        .bind(event.payload_bytes())
        .bind(&payload_hash)
        .execute(&mut **tx)
        .await
        .map_err(classify_sqlx)?;
        emitted += res.rows_affected() as i64;
    }
    Ok(emitted)
}
