//! Bounded, request-scoped transport authentication for the private pure MCP
//! operator. This proof authenticates an already verified MCP caller; it is
//! never a business approval, one-use SQL grant or user-selectable owner route.

use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::decode_unique_schema_json;

// Leave room for complete 256 KiB UTF-8 documents plus JSON metadata and
// normal escaping. The actual serialized DAG and installed policy bounds
// are still authoritative; this is not an unlimited document upload API.
pub const NATIVE_MCP_MAX_PAYLOAD_BYTES: usize = 384 * 1024;
// Canonical JSON embedded as a JSON string can double in size. Reserve
// space for the signed identity and envelope; no arbitrary 6x escaping.
pub const NATIVE_MCP_MAX_WIRE_BYTES: usize = 2 * NATIVE_MCP_MAX_PAYLOAD_BYTES + 16 * 1024;
// The execution receipt can use the full DAG result budget plus metadata.
pub const NATIVE_MCP_MAX_REPLY_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeMcpAction {
    ListOperations,
    GetOperation,
    Validate,
    Execute,
    ExecuteDag,
    GetRun,
    CancelRun,
    Diagnostics,
    CompareRuns,
}

impl NativeMcpAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ListOperations => "list_operations",
            Self::GetOperation => "get_operation",
            Self::Validate => "validate",
            Self::Execute => "execute",
            Self::ExecuteDag => "execute_dag",
            Self::GetRun => "get_run",
            Self::CancelRun => "cancel_run",
            Self::Diagnostics => "diagnostics",
            Self::CompareRuns => "compare_runs",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedNativeMcpCommandV1 {
    pub schema_revision: u16,
    pub request_id: String,
    pub issuer: String,
    pub resource: String,
    pub subject: String,
    pub action: NativeMcpAction,
    pub issued_at_unix_seconds: i64,
    pub expires_at_unix_seconds: i64,
    pub nonce: String,
    pub payload_json: String,
    pub payload_sha256_hex: String,
    pub signature_hex: String,
}

/// Correlation IDs include server-assigned Temporal Run IDs. UUID version
/// is not an authorization property. Keep canonical RFC UUIDv4/v7 identity
/// without rewriting the server ID; transport nonces remain random v4.
pub fn valid_run_correlation(value: &str) -> bool {
    Uuid::parse_str(value).is_ok_and(|id| {
        matches!(id.get_version_num(), 4 | 7)
            && id.get_variant() == uuid::Variant::RFC4122
            && id.to_string() == value
    })
}

fn canonical_message(command: &SignedNativeMcpCommandV1) -> String {
    format!(
        "site-architect-native-mcp-v1\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n",
        command.request_id,
        command.issuer,
        command.resource,
        command.subject,
        command.action.as_str(),
        command.issued_at_unix_seconds,
        command.expires_at_unix_seconds,
        command.nonce,
        command.payload_sha256_hex,
    )
}

pub fn verify_signed_native_mcp_command_v1(
    raw: &[u8],
    key: &[u8; 32],
    expected_issuer: &str,
    expected_resource: &str,
    expected_subject: &str,
    now: i64,
) -> Result<SignedNativeMcpCommandV1, &'static str> {
    if raw.is_empty() || raw.len() > NATIVE_MCP_MAX_WIRE_BYTES {
        return Err("invalid_wire_size");
    }
    // The HMAC signs canonical field values. Reject an ambiguous outer JSON
    // envelope before typed deserialization (including duplicate nested keys),
    // even if a last-wins parser would produce an otherwise valid command.
    decode_unique_schema_json(raw).map_err(|_| "invalid_wire")?;
    let command: SignedNativeMcpCommandV1 =
        serde_json::from_slice(raw).map_err(|_| "invalid_wire")?;
    if command.schema_revision != 1
        || command.issuer != expected_issuer
        || command.resource != expected_resource
        || command.subject != expected_subject
        || expected_issuer.len() > 512
        || expected_resource.len() > 512
        || expected_subject.len() > 256
        || command.subject.is_empty()
        || !command
            .subject
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
        || command.issuer.bytes().any(|b| b.is_ascii_control())
        || command.resource.bytes().any(|b| b.is_ascii_control())
        || !command.issuer.starts_with("https://")
        || !command.resource.starts_with("https://")
        || !command.resource.ends_with("/mcp")
        || command.payload_json.len() > NATIVE_MCP_MAX_PAYLOAD_BYTES
        || !valid_run_correlation(&command.request_id)
        || Uuid::parse_str(&command.nonce)
            .ok()
            .is_none_or(|id| id.get_version_num() != 4 || id.to_string() != command.nonce)
        || command.issued_at_unix_seconds > now.saturating_add(5)
        || command.expires_at_unix_seconds < now.saturating_sub(5)
        || command
            .expires_at_unix_seconds
            .checked_sub(command.issued_at_unix_seconds)
            != Some(30)
    {
        return Err("untrusted_command");
    }
    let digest = Sha256::digest(command.payload_json.as_bytes());
    let expected_hash = hex::decode(&command.payload_sha256_hex).map_err(|_| "invalid_hash")?;
    if command.payload_sha256_hex.len() != 64 || expected_hash.as_slice() != digest.as_slice() {
        return Err("payload_hash_mismatch");
    }
    let signature = hex::decode(&command.signature_hex).map_err(|_| "invalid_signature")?;
    if command.signature_hex.len() != 64 {
        return Err("invalid_signature");
    }
    let mut mac =
        <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(key).map_err(|_| "invalid_key")?;
    mac.update(canonical_message(&command).as_bytes());
    mac.verify_slice(&signature)
        .map_err(|_| "signature_mismatch")?;
    Ok(command)
}

#[cfg(test)]
mod tests {
    #[test]
    fn run_correlation_accepts_canonical_random_and_time_ordered_uuid() {
        for value in [
            "550e8400-e29b-41d4-a716-446655440000",
            "019b76da-8000-7abc-9123-0123456789ab",
        ] {
            assert!(super::valid_run_correlation(value));
        }
        for value in [
            "00000000-0000-0000-0000-000000000000",
            "550E8400-E29B-41D4-A716-446655440000",
            "550e8400-e29b-11d4-a716-446655440000",
            "019b76da-8000-7abc-0123-0123456789ab",
        ] {
            assert!(!super::valid_run_correlation(value));
        }
    }

    use super::*;

    fn signed_command(payload_json: String) -> SignedNativeMcpCommandV1 {
        let key = [0xabu8; 32];
        let mut command = SignedNativeMcpCommandV1 {
            schema_revision: 1,
            request_id: Uuid::new_v4().to_string(),
            issuer: "https://auth.example.test".into(),
            resource: "https://mcp.example.test/mcp".into(),
            subject: "signed_subject".into(),
            action: NativeMcpAction::Execute,
            issued_at_unix_seconds: 1000,
            expires_at_unix_seconds: 1030,
            nonce: Uuid::new_v4().to_string(),
            payload_sha256_hex: hex::encode(Sha256::digest(payload_json.as_bytes())),
            payload_json,
            signature_hex: String::new(),
        };
        let mut mac = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(&key).unwrap();
        mac.update(canonical_message(&command).as_bytes());
        command.signature_hex = hex::encode(mac.finalize().into_bytes());
        command
    }

    #[test]
    fn canonical_double_encoded_json_with_many_escapes_remains_within_wire_budget() {
        let key = [0xabu8; 32];
        // Exercise the new bound with canonical escaped and multibyte
        // text, including a complete 256 KiB UTF-8 document.
        for raw_text in [
            "\\".repeat(180_000),
            "\n".repeat(180_000),
            "\u{0001}".repeat(64_000),
            "Ж".repeat(128 * 1024),
        ] {
            let payload = serde_json::json!({"input": {"raw_text": raw_text}}).to_string();
            assert!(payload.len() <= NATIVE_MCP_MAX_PAYLOAD_BYTES);
            let command = signed_command(payload);
            let wire = serde_json::to_vec(&command).unwrap();
            assert!(wire.len() > 70_000, "exercise the historical rejected size");
            assert!(wire.len() <= NATIVE_MCP_MAX_WIRE_BYTES);
            assert!(verify_signed_native_mcp_command_v1(
                &wire,
                &key,
                "https://auth.example.test",
                "https://mcp.example.test/mcp",
                "signed_subject",
                1002,
            )
            .is_ok());
        }
    }

    #[test]
    fn signed_payload_over_limit_is_rejected_even_with_valid_hmac() {
        let payload = format!(
            "{{\"input\":{{\"raw_text\":\"{}\"}}}}",
            "x".repeat(NATIVE_MCP_MAX_PAYLOAD_BYTES)
        );
        let wire = serde_json::to_vec(&signed_command(payload)).unwrap();
        assert!(wire.len() <= NATIVE_MCP_MAX_WIRE_BYTES);
        assert_eq!(
            verify_signed_native_mcp_command_v1(
                &wire,
                &[0xab; 32],
                "https://auth.example.test",
                "https://mcp.example.test/mcp",
                "signed_subject",
                1002,
            )
            .unwrap_err(),
            "untrusted_command"
        );
    }

    #[test]
    fn excessive_outer_wire_is_rejected_even_when_decoded_payload_is_valid() {
        let key = [0xabu8; 32];
        let command = signed_command(r#"{"input":{"raw_text":"safe"}}"#.into());
        let mut wire = serde_json::to_vec(&command).unwrap();
        let padding = NATIVE_MCP_MAX_WIRE_BYTES + 1 - wire.len();
        wire.extend(std::iter::repeat_n(b' ', padding));
        assert_eq!(wire.len(), NATIVE_MCP_MAX_WIRE_BYTES + 1);
        assert!(matches!(
            verify_signed_native_mcp_command_v1(
                &wire,
                &key,
                "https://auth.example.test",
                "https://mcp.example.test/mcp",
                "signed_subject",
                1002,
            ),
            Err("invalid_wire_size")
        ));
    }

    #[test]
    fn signed_mcp_proof_rejects_duplicate_outer_keys_before_hmac_validation() {
        let key = [0xabu8; 32];
        let command = signed_command(r#"{"input":{"raw_text":"safe"}}"#.into());
        let canonical_wire = serde_json::to_vec(&command).unwrap();
        assert_eq!(canonical_wire.first(), Some(&b'{'));
        let mut ambiguous_wire = br#"{"schema_revision":1,"#.to_vec();
        ambiguous_wire.extend_from_slice(&canonical_wire[1..]);
        assert!(matches!(
            verify_signed_native_mcp_command_v1(
                &ambiguous_wire,
                &key,
                "https://auth.example.test",
                "https://mcp.example.test/mcp",
                "signed_subject",
                1002,
            ),
            Err("invalid_wire")
        ));
    }

    #[test]
    fn signed_mcp_proof_rejects_mutated_payload_and_cross_action_replay() {
        let key = [0xabu8; 32];
        let mut command = SignedNativeMcpCommandV1 {
            schema_revision: 1,
            request_id: Uuid::new_v4().to_string(),
            issuer: "https://auth.example.test".into(),
            resource: "https://mcp.example.test/mcp".into(),
            subject: "signed_subject".into(),
            action: NativeMcpAction::ExecuteDag,
            issued_at_unix_seconds: 1000,
            expires_at_unix_seconds: 1030,
            nonce: Uuid::new_v4().to_string(),
            payload_json: "{\"steps\":[]}".into(),
            payload_sha256_hex: hex::encode(Sha256::digest(b"{\"steps\":[]}")),
            signature_hex: String::new(),
        };
        let mut mac = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(&key).unwrap();
        mac.update(canonical_message(&command).as_bytes());
        command.signature_hex = hex::encode(mac.finalize().into_bytes());
        let verify = |value: &SignedNativeMcpCommandV1, now| {
            verify_signed_native_mcp_command_v1(
                &serde_json::to_vec(value).unwrap(),
                &key,
                "https://auth.example.test",
                "https://mcp.example.test/mcp",
                "signed_subject",
                now,
            )
        };
        assert!(verify(&command, 1002).is_ok());
        let mut changed = command.clone();
        changed.action = NativeMcpAction::CancelRun;
        assert!(verify(&changed, 1002).is_err());
        let mut changed = command.clone();
        changed.payload_json = "{\"steps\":[1]}".into();
        assert!(verify(&changed, 1002).is_err());
        assert!(verify(&command, 1040).is_err());
    }
}
