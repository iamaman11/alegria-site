//! Canonical typed projection Outbox wire; no database or provider client.
use primitives::hash::{blake3_hex, content_hash_v1};
use primitives::qdrant_point_id::qdrant_point_id_v1;
use prost::Message;

use contracts::generated::alegria::sync::v1::QdrantDeleteCommand;

#[derive(Debug, Clone)]
pub struct OutboxEnvelope {
    pub aggregate_type: String,
    pub aggregate_key: String,
    pub target_system: String,
    pub event_type: String,
    pub payload_type: String,
    pub schema_version: i32,
    pub idempotency_key: String,
    pub payload_bytes: Vec<u8>,
}

impl OutboxEnvelope {
    pub fn payload_bytes(&self) -> &[u8] {
        &self.payload_bytes
    }
}

pub fn encode_payload<T: Message>(value: &T) -> Vec<u8> {
    value.encode_to_vec()
}

pub fn make_idempotency_key(aggregate_key: &str, event_type: &str, payload_bytes: &[u8]) -> String {
    let payload_hash = blake3_hex(payload_bytes);
    content_hash_v1(&format!("{aggregate_key}|{event_type}|{payload_hash}"))
}

/// A repeated demotion within the same run has one effect, but a later
/// re-verification followed by another demotion must enqueue a new tombstone.
pub fn qdrant_rule_delete(
    run_id: &str,
    rule_instance_id: &str,
    collection_name: &str,
) -> OutboxEnvelope {
    let payload_bytes = encode_payload(&QdrantDeleteCommand {
        collection_name: collection_name.to_string(),
        entity_type: "rule_instance".to_string(),
        entity_key: rule_instance_id.to_string(),
        point_id: qdrant_point_id_v1(collection_name, "rule_instance", rule_instance_id),
    });
    OutboxEnvelope {
        aggregate_type: "rule_instance".to_string(),
        aggregate_key: rule_instance_id.to_string(),
        target_system: "qdrant".to_string(),
        event_type: "QdrantDeleteCommand".to_string(),
        payload_type: "alegria.outbox.qdrant_delete_command.v1".to_string(),
        schema_version: 1,
        idempotency_key: make_idempotency_key(
            &format!("{run_id}|{rule_instance_id}"),
            "QdrantDeleteCommand",
            &payload_bytes,
        ),
        payload_bytes,
    }
}
