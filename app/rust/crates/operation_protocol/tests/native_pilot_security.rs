//! Negative authentication tests for the pinned, single-subject native pilot.
//!
//! These tests deliberately do not model general multi-user authorization.
//! The private ingress currently pins exactly one subject; accepting a second
//! subject requires an independently checked subject-to-run authorization
//! registry before exposing read, comparison, or cancellation operations.

use hmac::{Hmac, Mac};
use operation_protocol::{
    verify_signed_native_mcp_command_v1, NativeMcpAction, SignedNativeMcpCommandV1,
};
use sha2::{Digest, Sha256};
use uuid::Uuid;

const KEY: [u8; 32] = [0x5a; 32];
const ISSUER: &str = "https://identity.example.test";
const RESOURCE: &str = "https://native.example.test/mcp";
const PINNED_SUBJECT: &str = "11111111-2222-4333-8444-555555555555";
const OTHER_SUBJECT: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";

fn signed(action: NativeMcpAction, subject: &str, request_id: &str, payload: &str) -> Vec<u8> {
    let payload_hash = hex::encode(Sha256::digest(payload.as_bytes()));
    let mut command = SignedNativeMcpCommandV1 {
        schema_revision: 1,
        request_id: request_id.into(),
        issuer: ISSUER.into(),
        resource: RESOURCE.into(),
        subject: subject.into(),
        action,
        issued_at_unix_seconds: 1_000,
        expires_at_unix_seconds: 1_030,
        nonce: Uuid::new_v4().to_string(),
        payload_json: payload.into(),
        payload_sha256_hex: payload_hash,
        signature_hex: String::new(),
    };
    let canonical = format!(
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
    );
    let mut mac = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(&KEY).unwrap();
    mac.update(canonical.as_bytes());
    command.signature_hex = hex::encode(mac.finalize().into_bytes());
    serde_json::to_vec(&command).unwrap()
}

#[test]
fn valid_hmac_from_another_subject_cannot_read_or_cancel_a_known_run() {
    let leaked_run_id = Uuid::new_v4().to_string();
    for (action, payload) in [
        (NativeMcpAction::GetRun, "{}".to_owned()),
        (NativeMcpAction::CancelRun, "{}".to_owned()),
        (
            NativeMcpAction::CompareRuns,
            format!(
                "{{\"first_request_id\":\"{leaked_run_id}\",\"second_request_id\":\"{}\"}}",
                Uuid::new_v4()
            ),
        ),
    ] {
        let other_user_command = signed(action, OTHER_SUBJECT, &leaked_run_id, &payload);
        assert!(verify_signed_native_mcp_command_v1(
            &other_user_command,
            &KEY,
            ISSUER,
            RESOURCE,
            PINNED_SUBJECT,
            1_015,
        )
        .is_err());
    }
}

#[test]
fn pinned_subject_succeeds_but_the_same_nonce_is_not_consumed() {
    let command = signed(
        NativeMcpAction::Execute,
        PINNED_SUBJECT,
        &Uuid::new_v4().to_string(),
        "{}",
    );
    // This verifies the actual HMAC/subject/TTL rule of the 2026 pilot.
    // The stateless signature verifier is NOT a nonce ledger: both calls
    // succeed. The real Execute layer separately rejects duplicate Temporal
    // Workflow IDs; do not broaden enrollment or claim anti-replay here.
    for _ in 0..2 {
        assert!(verify_signed_native_mcp_command_v1(
            &command,
            &KEY,
            ISSUER,
            RESOURCE,
            PINNED_SUBJECT,
            1_015,
        )
        .is_ok());
    }
    assert!(verify_signed_native_mcp_command_v1(
        &command,
        &KEY,
        ISSUER,
        RESOURCE,
        PINNED_SUBJECT,
        1_040,
    )
    .is_err());
}
