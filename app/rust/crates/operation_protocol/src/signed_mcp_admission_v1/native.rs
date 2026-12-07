//! Bounded, request-scoped transport authentication for the private pure MCP
//! operator. This proof authenticates an already verified MCP caller; it is
//! never a business approval, one-use SQL grant or user-selectable owner route.

use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use super::{
    bounded_https, bounded_subject, canonical_uuid, hex_bytes, input_sha256_hex,
    SIGNED_MCP_ADMISSION_CLOCK_SKEW_SECONDS_V1, SIGNED_MCP_ADMISSION_TTL_SECONDS_V1,
};

use crate::decode_unique_schema_json;

// The signed command embeds up to 64 KiB of canonical payload JSON as a JSON
// string. Backslashes and quotes may therefore occupy twice as many bytes
// in the outer HTTP envelope. Reserve bounded space for pinned identity,
// signatures and field names, without accepting unbounded request bodies.
// This cap covers the canonical Worker serializer, not arbitrary 6x \u escapes.
pub const NATIVE_MCP_MAX_WIRE_BYTES: usize = 144 * 1024;
pub const NATIVE_MCP_MAX_PAYLOAD_BYTES: usize = 65_536;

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
        || !bounded_https(&command.issuer, false)
        || !bounded_https(&command.resource, true)
        || !bounded_subject(&command.subject)
        || command.payload_json.len() > NATIVE_MCP_MAX_PAYLOAD_BYTES
        || !canonical_uuid(&command.request_id, true)
        || !canonical_uuid(&command.nonce, true)
        || command.issued_at_unix_seconds
            > now.saturating_add(SIGNED_MCP_ADMISSION_CLOCK_SKEW_SECONDS_V1)
        || command.expires_at_unix_seconds
            < now.saturating_sub(SIGNED_MCP_ADMISSION_CLOCK_SKEW_SECONDS_V1)
        || command
            .expires_at_unix_seconds
            .checked_sub(command.issued_at_unix_seconds)
            != Some(SIGNED_MCP_ADMISSION_TTL_SECONDS_V1)
    {
        return Err("untrusted_command");
    }
    if command.payload_sha256_hex != input_sha256_hex(&command.payload_json) {
        return Err("payload_hash_mismatch");
    }
    let signature = hex_bytes(&command.signature_hex).ok_or("invalid_signature")?;
    if command.signature_hex.len() != 64 {
        return Err("invalid_signature");
    }
    let mut mac =
        <Hmac<Sha256> as KeyInit>::new_from_slice(key).map_err(|_| "invalid_key")?;
    mac.update(canonical_message(&command).as_bytes());
    mac.verify_slice(&signature)
        .map_err(|_| "signature_mismatch")?;
    Ok(command)
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn hex_encode(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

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
            payload_sha256_hex: input_sha256_hex(&payload_json),
            payload_json,
            signature_hex: String::new(),
        };
        let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(&key).unwrap();
        mac.update(canonical_message(&command).as_bytes());
        command.signature_hex = hex_encode(&mac.finalize().into_bytes());
        command
    }

    #[test]
    fn canonical_double_encoded_json_with_many_escapes_remains_within_wire_budget() {
        let key = [0xabu8; 32];
        // All are valid owner JSON objects within the 64 KiB payload cap.
        // A 70,000-byte *outer* limit previously rejected these before HMAC.
        for raw_text in [
            "\\".repeat(32_000),
            "\n".repeat(32_000),
            "\u{0001}".repeat(10_000),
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
            payload_sha256_hex: input_sha256_hex("{\"steps\":[]}").to_owned(),
            signature_hex: String::new(),
        };
        let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(&key).unwrap();
        mac.update(canonical_message(&command).as_bytes());
        command.signature_hex = hex_encode(&mac.finalize().into_bytes());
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
