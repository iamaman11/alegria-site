//! Shared SQL persistence helpers and stable Outbox wire identities.
use std::collections::{BTreeMap, HashMap};

use contracts::generated::alegria::sync::v1::{QdrantUpsertCommand, SeoGraphProjectionPayload};
use primitives::errors::DomainError;
use primitives::qdrant_point_id::qdrant_point_id_v1;
use prost::Message;
use serde_json::{json, Value};

use crate::runtime_outbox_write::{outbox_emit_many, outbox_emit_many_in_tx};
use crate::sqlx_outbox_adapter::OutboxEnvelope;
use sqlx::PgPool;

pub fn blank_as_none(value: &str) -> Option<&str> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

pub fn non_empty(value: &str, label: &str) -> Result<(), DomainError> {
    if value.trim().is_empty() {
        return Err(DomainError::ValidationFailure {
            message: format!("SEO persistence requires {label}"),
        });
    }
    Ok(())
}

pub fn encode_payload<T: Message>(value: &T) -> Vec<u8> {
    value.encode_to_vec()
}

pub fn make_idempotency_key(aggregate_key: &str, event_type: &str, payload_bytes: &[u8]) -> String {
    let payload_hash = primitives::hash::blake3_hex(payload_bytes);
    primitives::hash::content_hash_v1(&format!("{aggregate_key}|{event_type}|{payload_hash}"))
}

pub fn seo_graph_projection_event(
    artifact_type: &str,
    artifact_key: &str,
    scope_signature: &str,
) -> OutboxEnvelope {
    let payload_bytes = encode_payload(&SeoGraphProjectionPayload {
        artifact_type: artifact_type.to_string(),
        artifact_key: artifact_key.to_string(),
        scope_signature: scope_signature.to_string(),
    });
    OutboxEnvelope {
        run_id: String::new(),
        aggregate_type: artifact_type.to_string(),
        aggregate_key: artifact_key.to_string(),
        target_system: "neo4j".to_string(),
        event_type: "SeoGraphProjectionUpserted".to_string(),
        payload_type: "alegria.outbox.seo_graph_projection.v1".to_string(),
        schema_version: 1,
        idempotency_key: make_idempotency_key(
            artifact_key,
            "SeoGraphProjectionUpserted",
            &payload_bytes,
        ),
        payload_bytes,
    }
}

/// A projection is idempotent for the same source content but must be
/// re-emitted when the canonical record changes while its identity stays put.
/// The existing worker still reads and materializes the canonical SQL record.
pub fn seo_graph_projection_event_with_revision(
    artifact_type: &str,
    artifact_key: &str,
    scope_signature: &str,
    source_revision: &str,
) -> OutboxEnvelope {
    let mut event = seo_graph_projection_event(artifact_type, artifact_key, scope_signature);
    event.idempotency_key = primitives::hash::content_hash_v1(&format!(
        "{}|source_revision@1|{}",
        event.idempotency_key,
        primitives::hash::blake3_hex(source_revision.as_bytes())
    ));
    event
}

fn fingerprint_vector(text: &str) -> Vec<f32> {
    let digest = primitives::hash::blake3_hex(text.as_bytes());
    let mut vector = Vec::with_capacity(16);
    for chunk in digest.as_bytes().chunks(2).take(16) {
        let Ok(hex) = std::str::from_utf8(chunk) else {
            continue;
        };
        let value = u8::from_str_radix(hex, 16).unwrap_or(0);
        vector.push((value as f32 / 127.5) - 1.0);
    }
    if vector.is_empty() {
        vector.push(0.0);
    }
    vector
}

pub fn seo_qdrant_projection_event(
    run_id: &str,
    collection_name: &str,
    artifact_type: &str,
    artifact_key: &str,
    scope_signature: &str,
    embedding_text: &str,
    mut metadata: HashMap<String, String>,
) -> OutboxEnvelope {
    metadata.insert("artifact_type".to_string(), artifact_type.to_string());
    metadata.insert("artifact_key".to_string(), artifact_key.to_string());
    metadata.insert("scope_signature".to_string(), scope_signature.to_string());
    // A current-run readback must not be satisfied by last run's Qdrant points.
    metadata.insert("run_id".to_string(), run_id.to_string());
    metadata.insert("retrieval_text".to_string(), embedding_text.to_string());
    metadata.insert(
        "embedding_model".to_string(),
        "deterministic-fingerprint".to_string(),
    );
    metadata.insert(
        "embedding_version".to_string(),
        "seo_projection_bootstrap@1".to_string(),
    );

    // Prost serializes map fields in HashMap iteration order. A retry of the
    // very same logical projection can therefore have different payload
    // bytes. Derive the one authoritative Outbox identity from sorted,
    // semantically complete inputs, while keeping the wire payload intact.
    // Including run_id and all metadata allows a new run/revision to project
    // again, instead of making one point immutable forever.
    let stable_identity = json!({
        "projection_contract": "qdrant_upsert_command@1",
        "collection_name": collection_name,
        "artifact_type": artifact_type,
        "artifact_key": artifact_key,
        "scope_signature": scope_signature,
        "metadata": metadata.iter().collect::<BTreeMap<_, _>>(),
    });
    let idempotency_key = primitives::hash::content_hash_v1(&stable_identity.to_string());
    let vector = fingerprint_vector(embedding_text);
    let payload_bytes = encode_payload(&QdrantUpsertCommand {
        event_id: String::new(),
        collection_name: collection_name.to_string(),
        entity_type: artifact_type.to_string(),
        entity_key: artifact_key.to_string(),
        point_id: qdrant_point_id_v1(collection_name, artifact_type, artifact_key),
        vector,
        payload: None,
        distance: "cosine".to_string(),
        vector_size: 16,
        metadata,
    });
    OutboxEnvelope {
        run_id: String::new(),
        aggregate_type: artifact_type.to_string(),
        aggregate_key: artifact_key.to_string(),
        target_system: "qdrant".to_string(),
        event_type: "QdrantUpsertCommand".to_string(),
        payload_type: "alegria.outbox.qdrant_upsert_command.v1".to_string(),
        schema_version: 1,
        idempotency_key,
        payload_bytes,
    }
}

pub async fn emit_projection_events_for_run(
    pool: &PgPool,
    run_id: &str,
    events: Vec<OutboxEnvelope>,
) -> Result<(), DomainError> {
    let events = stamped_projection_events(run_id, events);
    let _ = outbox_emit_many(pool, &events).await?;
    Ok(())
}

fn stamped_projection_events(run_id: &str, events: Vec<OutboxEnvelope>) -> Vec<OutboxEnvelope> {
    events
        .into_iter()
        .map(|mut event| {
            if event.run_id.trim().is_empty() {
                event.run_id = run_id.to_string();
            }
            event
        })
        .collect()
}

pub async fn emit_projection_events_for_run_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    run_id: &str,
    events: Vec<OutboxEnvelope>,
) -> Result<(), DomainError> {
    let events = stamped_projection_events(run_id, events);
    let _ = outbox_emit_many_in_tx(tx, &events).await?;
    Ok(())
}

pub fn graph_reason_payload(
    reason_code: &str,
    topic_keys: &[String],
    triple_refs: &[String],
    support_refs: &[String],
    graph_confidence: f64,
) -> Value {
    json!({
        "reason_code": reason_code,
        "topic_keys": topic_keys,
        "triple_refs": triple_refs,
        "support_refs": support_refs,
        "graph_confidence": graph_confidence,
        "source": "graph_planning_context",
    })
}

#[cfg(test)]
mod qdrant_projection_identity_tests {
    use super::*;

    fn command_with_body(
        run: &str,
        body: &str,
        metadata: HashMap<String, String>,
    ) -> OutboxEnvelope {
        seo_qdrant_projection_event(
            run,
            "editorial_topics_4",
            "page_draft",
            "draft-1",
            "scope-1",
            body,
            metadata,
        )
    }

    fn command(run: &str, metadata: HashMap<String, String>) -> OutboxEnvelope {
        command_with_body(run, "same editorial body", metadata)
    }

    #[test]
    fn retry_has_one_identity_regardless_of_map_insertion_order() {
        let a = command(
            "run-1",
            HashMap::from([
                ("qa_verdict".to_string(), "pass".to_string()),
                ("truth_snapshot_ref".to_string(), "truth-1".to_string()),
            ]),
        );
        let b = command(
            "run-1",
            HashMap::from([
                ("truth_snapshot_ref".to_string(), "truth-1".to_string()),
                ("qa_verdict".to_string(), "pass".to_string()),
            ]),
        );
        assert_eq!(a.idempotency_key, b.idempotency_key);
    }

    #[test]
    fn new_run_or_changed_content_has_distinct_identity() {
        let fields = HashMap::from([
            ("qa_verdict".to_string(), "pass".to_string()),
            ("truth_snapshot_ref".to_string(), "truth-1".to_string()),
        ]);
        let original = command("run-1", fields.clone());
        assert_ne!(
            original.idempotency_key,
            command("run-2", fields.clone()).idempotency_key
        );
        let mut revised = fields;
        revised.insert("truth_snapshot_ref".to_string(), "truth-2".to_string());
        assert_ne!(
            original.idempotency_key,
            command("run-1", revised).idempotency_key
        );
        assert_ne!(
            original.idempotency_key,
            command_with_body(
                "run-1",
                "corrected editorial body",
                HashMap::from([
                    ("qa_verdict".to_string(), "pass".to_string()),
                    ("truth_snapshot_ref".to_string(), "truth-1".to_string()),
                ]),
            )
            .idempotency_key
        );
    }
}
