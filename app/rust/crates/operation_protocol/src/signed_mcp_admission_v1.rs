//! Short-lived integrity proof from the OAuth-verified Cloudflare resource
//! Worker to a separately credentialed native admission operator.
//!
//! HMAC verifies *which configured ingress wrote these exact bytes*, not that
//! a real ChatGPT user signed in. The Worker must first validate the OAuth
//! Bearer token, scope and props, and the native operator must separately
//! compare the provisioned user/tenant/SQL grant and inspect private intent.
//! Neither a valid HMAC nor a UUID is a Temporal Start capability alone.

use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use uuid::Uuid;

mod native;
pub use native::{
    verify_signed_native_mcp_command_v1, NativeMcpAction, SignedNativeMcpCommandV1,
    NATIVE_MCP_MAX_PAYLOAD_BYTES, NATIVE_MCP_MAX_WIRE_BYTES,
};

pub const SIGNED_MCP_ADMISSION_REVISION_V1: u16 = 1;
pub const SIGNED_MCP_ADMISSION_TTL_SECONDS_V1: i64 = 30;
pub const SIGNED_MCP_ADMISSION_CLOCK_SKEW_SECONDS_V1: i64 = 5;
const SIGNED_MCP_ADMISSION_MAX_BYTES_V1: usize = 2048;
const START_SCOPE: &str = "site_architect.run_one";
const STATUS_SCOPE: &str = "site_architect.status_one";
const CATALOG_SCOPE: &str = "site_architect.catalog";
const PREVIEW_SCOPE: &str = "site_architect.preview_pure";
const APPROVAL_SCOPE: &str = "site_architect.approve_pure";
const EXECUTE_PURE_SCOPE: &str = "site_architect.execute_pure";
const MAX_INLINE_PREVIEW_BYTES: usize = 16_384;
const MAX_INLINE_INPUT_JSON_BYTES: usize = 8_192;

fn input_sha256_hex(input_json: &str) -> String {
    Sha256::digest(input_json.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// A separate, non-executable scope for authoring one installed pure step.
/// `input_json` is opaque to this HMAC protocol: its concrete schema belongs
/// to the native owner. The signature binds the exact UTF-8 bytes and pinned
/// operation, so a valid proof cannot be mixed with a different payload.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedInlinePurePreviewV1 {
    pub schema_revision: u16,
    pub request_id: String,
    pub issuer: String,
    pub audience: String,
    pub subject: String,
    pub scope: String,
    pub issued_at_unix_seconds: i64,
    pub expires_at_unix_seconds: i64,
    pub nonce: String,
    pub operation: crate::OperationRef,
    pub input_json: String,
    pub input_sha256_hex: String,
    pub signature_hex: String,
}

fn inline_message(value: &SignedInlinePurePreviewV1, domain: &str) -> String {
    format!(
        "{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n",
        domain,
        value.request_id,
        value.issuer,
        value.audience,
        value.subject,
        value.scope,
        value.issued_at_unix_seconds,
        value.expires_at_unix_seconds,
        value.nonce,
        value.operation.id.as_str(),
        value.operation.revision,
        value.input_sha256_hex,
    )
}

pub fn seal_inline_pure_preview_for_private_fixture_v1(
    request_id: &str,
    issuer: &str,
    audience: &str,
    subject: &str,
    issued_at_unix_seconds: i64,
    nonce: &str,
    operation: crate::OperationRef,
    input_json: &str,
    key: &[u8; 32],
) -> SignedInlinePurePreviewV1 {
    seal_inline_pure_for_private_fixture_v1(
        request_id,
        issuer,
        audience,
        subject,
        issued_at_unix_seconds,
        nonce,
        operation,
        input_json,
        key,
        PREVIEW_SCOPE,
        "site-architect-inline-preview-v1",
    )
}

pub fn seal_inline_pure_approval_for_private_fixture_v1(
    request_id: &str,
    issuer: &str,
    audience: &str,
    subject: &str,
    issued_at_unix_seconds: i64,
    nonce: &str,
    operation: crate::OperationRef,
    input_json: &str,
    key: &[u8; 32],
) -> SignedInlinePurePreviewV1 {
    seal_inline_pure_for_private_fixture_v1(
        request_id,
        issuer,
        audience,
        subject,
        issued_at_unix_seconds,
        nonce,
        operation,
        input_json,
        key,
        APPROVAL_SCOPE,
        "site-architect-inline-approval-v1",
    )
}

/// A separate executable proof; approving a SQL request and running an
/// operation are different authorities, even with identical user input.
pub fn seal_inline_pure_execution_for_private_fixture_v1(
    request_id: &str,
    issuer: &str,
    audience: &str,
    subject: &str,
    issued_at_unix_seconds: i64,
    nonce: &str,
    operation: crate::OperationRef,
    input_json: &str,
    key: &[u8; 32],
) -> SignedInlinePurePreviewV1 {
    seal_inline_pure_for_private_fixture_v1(
        request_id,
        issuer,
        audience,
        subject,
        issued_at_unix_seconds,
        nonce,
        operation,
        input_json,
        key,
        EXECUTE_PURE_SCOPE,
        "site-architect-inline-execution-v1",
    )
}

fn seal_inline_pure_for_private_fixture_v1(
    request_id: &str,
    issuer: &str,
    audience: &str,
    subject: &str,
    issued_at_unix_seconds: i64,
    nonce: &str,
    operation: crate::OperationRef,
    input_json: &str,
    key: &[u8; 32],
    scope: &str,
    domain: &str,
) -> SignedInlinePurePreviewV1 {
    let input_sha256_hex = input_sha256_hex(input_json);
    let mut record = SignedInlinePurePreviewV1 {
        schema_revision: SIGNED_MCP_ADMISSION_REVISION_V1,
        request_id: request_id.into(),
        issuer: issuer.into(),
        audience: audience.into(),
        subject: subject.into(),
        scope: scope.into(),
        issued_at_unix_seconds,
        expires_at_unix_seconds: issued_at_unix_seconds + SIGNED_MCP_ADMISSION_TTL_SECONDS_V1,
        nonce: nonce.into(),
        operation,
        input_json: input_json.into(),
        input_sha256_hex,
        signature_hex: String::new(),
    };
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("fixed 32-byte HMAC key");
    mac.update(inline_message(&record, domain).as_bytes());
    record.signature_hex = mac
        .finalize()
        .into_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    record
}

pub fn verify_signed_inline_pure_preview_v1(
    bytes: &[u8],
    key: &[u8; 32],
    expected_issuer: &str,
    expected_audience: &str,
    installed_subject: &str,
    now_unix_seconds: i64,
) -> Result<SignedInlinePurePreviewV1, SignedMcpAdmissionErrorV1> {
    verify_signed_inline_pure_v1(
        bytes,
        key,
        expected_issuer,
        expected_audience,
        installed_subject,
        now_unix_seconds,
        PREVIEW_SCOPE,
        "site-architect-inline-preview-v1",
    )
}

/// Distinct human-approval intent, **never** a Start authorization. A
/// separately credentialed SQL approver still checks the DBA policy and
/// independently issued business root before inserting an approval.
pub fn verify_signed_inline_pure_approval_v1(
    bytes: &[u8],
    key: &[u8; 32],
    expected_issuer: &str,
    expected_audience: &str,
    installed_subject: &str,
    now_unix_seconds: i64,
) -> Result<SignedInlinePurePreviewV1, SignedMcpAdmissionErrorV1> {
    verify_signed_inline_pure_v1(
        bytes,
        key,
        expected_issuer,
        expected_audience,
        installed_subject,
        now_unix_seconds,
        APPROVAL_SCOPE,
        "site-architect-inline-approval-v1",
    )
}

/// Validates the exact Access identity, installed operation and supplied bytes
/// before a separately configured one-use SQL grant may reach Temporal Start.
pub fn verify_signed_inline_pure_execution_v1(
    bytes: &[u8],
    key: &[u8; 32],
    expected_issuer: &str,
    expected_audience: &str,
    installed_subject: &str,
    now_unix_seconds: i64,
) -> Result<SignedInlinePurePreviewV1, SignedMcpAdmissionErrorV1> {
    verify_signed_inline_pure_v1(
        bytes,
        key,
        expected_issuer,
        expected_audience,
        installed_subject,
        now_unix_seconds,
        EXECUTE_PURE_SCOPE,
        "site-architect-inline-execution-v1",
    )
}

fn verify_signed_inline_pure_v1(
    bytes: &[u8],
    key: &[u8; 32],
    expected_issuer: &str,
    expected_audience: &str,
    installed_subject: &str,
    now_unix_seconds: i64,
    scope: &str,
    domain: &str,
) -> Result<SignedInlinePurePreviewV1, SignedMcpAdmissionErrorV1> {
    use SignedMcpAdmissionErrorV1::*;
    if bytes.is_empty() || bytes.len() > MAX_INLINE_PREVIEW_BYTES {
        return Err(InvalidWire);
    }
    let record: SignedInlinePurePreviewV1 =
        serde_json::from_slice(bytes).map_err(|_| InvalidWire)?;
    let canonical = serde_json::to_vec(&record).map_err(|_| InvalidWire)?;
    if canonical.as_slice() != bytes
        || record.schema_revision != SIGNED_MCP_ADMISSION_REVISION_V1
        || !canonical_uuid(&record.request_id, true)
        || !canonical_uuid(&record.nonce, true)
        || !bounded_https(&record.issuer, false)
        || !bounded_https(&record.audience, true)
        || !bounded_subject(&record.subject)
        || record.scope != scope
        || record.operation.id.as_str().is_empty()
        || record.operation.id.as_str().len() > 128
        || !record
            .operation
            .id
            .as_str()
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        || record.operation.revision == 0
        || record.input_json.is_empty()
        || record.input_json.len() > MAX_INLINE_INPUT_JSON_BYTES
        || !record.input_json.starts_with('{')
        || !record.input_json.ends_with('}')
    {
        return Err(InvalidWire);
    }
    if record.issuer != expected_issuer
        || record.audience != expected_audience
        || record.subject != installed_subject
    {
        return Err(Mismatch);
    }
    if record.issued_at_unix_seconds <= 0
        || record
            .expires_at_unix_seconds
            .checked_sub(record.issued_at_unix_seconds)
            != Some(SIGNED_MCP_ADMISSION_TTL_SECONDS_V1)
        || now_unix_seconds
            < record
                .issued_at_unix_seconds
                .saturating_sub(SIGNED_MCP_ADMISSION_CLOCK_SKEW_SECONDS_V1)
        || now_unix_seconds >= record.expires_at_unix_seconds
    {
        return Err(NotActive);
    }
    let expected_hash = input_sha256_hex(&record.input_json);
    if record.input_sha256_hex != expected_hash {
        return Err(InvalidSignature);
    }
    let signature = hex_bytes(&record.signature_hex).ok_or(InvalidSignature)?;
    if signature.len() != 32 {
        return Err(InvalidSignature);
    }
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("fixed 32-byte HMAC key");
    mac.update(inline_message(&record, domain).as_bytes());
    mac.verify_slice(&signature).map_err(|_| InvalidSignature)?;
    Ok(record)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedOneStepAdmissionV1 {
    pub schema_revision: u16,
    pub request_id: String,
    pub issuer: String,
    pub audience: String,
    pub subject: String,
    pub scope: String,
    pub issued_at_unix_seconds: i64,
    pub expires_at_unix_seconds: i64,
    pub nonce: String,
    pub signature_hex: String,
}

/// JSON reply emitted by the private ingress. Non-OK HTTP replies may use
/// additional codes; the public Worker admits only the three success-path pairs.
#[derive(Serialize)]
pub struct IngressReplyV1<'a> {
    schema_revision: u16,
    request_id: &'a str,
    status: &'static str,
    code: &'static str,
}

pub enum IngressDispositionV1 {
    UntrustedRequest,
    OperatorBusy,
    AdmissionDenied,
    RequestReserved,
    OutcomeUnknown,
}

impl IngressReplyV1<'_> {
    pub fn new(request_id: &str, disposition: IngressDispositionV1) -> IngressReplyV1<'_> {
        use IngressDispositionV1::*;
        let (status, code) = match disposition {
            UntrustedRequest => ("launch_blocked", "untrusted_admission_request"),
            OperatorBusy => ("launch_blocked", "private_operator_busy"),
            AdmissionDenied => ("launch_blocked", "signed_remote_admission_not_verified"),
            RequestReserved => ("request_reserved", "one_use_reserved_execution_unverified"),
            OutcomeUnknown => (
                "start_outcome_unknown",
                "operator_start_outcome_unconfirmed",
            ),
        };
        IngressReplyV1 {
            schema_revision: SIGNED_MCP_ADMISSION_REVISION_V1,
            request_id,
            status,
            code,
        }
    }
}

/// Only exact verified values are visible to a native caller; no tenant,
/// principal, role, policy or grant can be self-asserted by the envelope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedSignedOneStepAdmissionV1 {
    pub request_id: String,
    pub issuer: String,
    pub audience: String,
    pub subject: String,
    pub nonce: String,
}

#[derive(Debug, Error)]
pub enum SignedMcpAdmissionErrorV1 {
    #[error("signed MCP admission malformed or not canonical")]
    InvalidWire,
    #[error("signed MCP admission differs from configured issuer, audience, subject or request")]
    Mismatch,
    #[error("signed MCP admission expired or not yet valid")]
    NotActive,
    #[error("signed MCP admission signature not verified")]
    InvalidSignature,
}

fn hex_bytes(value: &str) -> Option<Vec<u8>> {
    if value.len() % 2 != 0
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return None;
    }
    value
        .as_bytes()
        .chunks_exact(2)
        .map(|part| {
            let hex = std::str::from_utf8(part).ok()?;
            u8::from_str_radix(hex, 16).ok()
        })
        .collect()
}

/// For private operator-owned key files only. Never take key material from MCP.
pub fn decode_admission_signing_key_v1(
    value: &[u8],
) -> Result<[u8; 32], SignedMcpAdmissionErrorV1> {
    let raw = std::str::from_utf8(value).map_err(|_| SignedMcpAdmissionErrorV1::InvalidWire)?;
    let bytes = hex_bytes(raw).ok_or(SignedMcpAdmissionErrorV1::InvalidWire)?;
    bytes
        .try_into()
        .map_err(|_| SignedMcpAdmissionErrorV1::InvalidWire)
}

fn canonical_uuid(value: &str, v4_only: bool) -> bool {
    Uuid::parse_str(value).ok().is_some_and(|uuid| {
        !uuid.is_nil() && uuid.to_string() == value && (!v4_only || uuid.get_version_num() == 4)
    })
}

fn bounded_https(value: &str, expect_mcp: bool) -> bool {
    value.len() <= 512
        && value.is_ascii()
        && value.starts_with("https://")
        && value.bytes().all(|b| b.is_ascii_graphic())
        && !value.contains('@')
        && !value.contains('?')
        && !value.contains('#')
        && (!expect_mcp || value.ends_with("/mcp"))
}

fn bounded_subject(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b':' | b'-'))
}

fn canonical_message(value: &SignedOneStepAdmissionV1) -> String {
    format!(
        "site-architect-admission-v1\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n",
        value.request_id,
        value.issuer,
        value.audience,
        value.subject,
        value.scope,
        value.issued_at_unix_seconds,
        value.expires_at_unix_seconds,
        value.nonce,
    )
}

fn sign(value: &SignedOneStepAdmissionV1, key: &[u8; 32]) -> [u8; 32] {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("fixed 32-byte HMAC key");
    mac.update(canonical_message(value).as_bytes());
    let digest = mac.finalize().into_bytes();
    let mut result = [0u8; 32];
    result.copy_from_slice(&digest);
    result
}

/// Fixture helper: possession of a test key does not authenticate a user.
/// Production admissions must be signed only by the separately verified OAuth
/// resource Worker after its exact-scope check.
pub fn seal_one_step_admission_for_private_fixture_v1(
    request_id: &str,
    issuer: &str,
    audience: &str,
    subject: &str,
    issued_at_unix_seconds: i64,
    nonce: &str,
    key: &[u8; 32],
) -> SignedOneStepAdmissionV1 {
    seal_for_private_fixture_with_scope_v1(
        request_id,
        issuer,
        audience,
        subject,
        issued_at_unix_seconds,
        nonce,
        key,
        START_SCOPE,
    )
}

/// Fixture for the separately scoped read-only request status. An intercepted
/// status proof can never authorize a Temporal Start (or vice versa).
pub fn seal_one_step_status_for_private_fixture_v1(
    request_id: &str,
    issuer: &str,
    audience: &str,
    subject: &str,
    issued_at_unix_seconds: i64,
    nonce: &str,
    key: &[u8; 32],
) -> SignedOneStepAdmissionV1 {
    seal_for_private_fixture_with_scope_v1(
        request_id,
        issuer,
        audience,
        subject,
        issued_at_unix_seconds,
        nonce,
        key,
        STATUS_SCOPE,
    )
}

/// Read-only catalog discovery has a third, non-Start HMAC scope. The UUID
/// is a correlation nonce only, never a run/grant locator.
pub fn seal_one_step_catalog_for_private_fixture_v1(
    request_id: &str,
    issuer: &str,
    audience: &str,
    subject: &str,
    issued_at_unix_seconds: i64,
    nonce: &str,
    key: &[u8; 32],
) -> SignedOneStepAdmissionV1 {
    seal_for_private_fixture_with_scope_v1(
        request_id,
        issuer,
        audience,
        subject,
        issued_at_unix_seconds,
        nonce,
        key,
        CATALOG_SCOPE,
    )
}

fn seal_for_private_fixture_with_scope_v1(
    request_id: &str,
    issuer: &str,
    audience: &str,
    subject: &str,
    issued_at_unix_seconds: i64,
    nonce: &str,
    key: &[u8; 32],
    scope: &str,
) -> SignedOneStepAdmissionV1 {
    let mut record = SignedOneStepAdmissionV1 {
        schema_revision: SIGNED_MCP_ADMISSION_REVISION_V1,
        request_id: request_id.into(),
        issuer: issuer.into(),
        audience: audience.into(),
        subject: subject.into(),
        scope: scope.into(),
        issued_at_unix_seconds,
        expires_at_unix_seconds: issued_at_unix_seconds + SIGNED_MCP_ADMISSION_TTL_SECONDS_V1,
        nonce: nonce.into(),
        signature_hex: String::new(),
    };
    record.signature_hex = sign(&record, key)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    record
}

pub fn verify_signed_one_step_admission_v1(
    bytes: &[u8],
    key: &[u8; 32],
    expected_issuer: &str,
    expected_audience: &str,
    installed_subject: &str,
    expected_request_id: &str,
    now_unix_seconds: i64,
) -> Result<VerifiedSignedOneStepAdmissionV1, SignedMcpAdmissionErrorV1> {
    verify_signed_scope_v1(
        bytes,
        key,
        expected_issuer,
        expected_audience,
        installed_subject,
        expected_request_id,
        now_unix_seconds,
        START_SCOPE,
    )
}

/// Read-only authorization bound to the very same configured OAuth principal,
/// but deliberately domain-separated from the one-use Start permission.
pub fn verify_signed_one_step_status_v1(
    bytes: &[u8],
    key: &[u8; 32],
    expected_issuer: &str,
    expected_audience: &str,
    installed_subject: &str,
    expected_request_id: &str,
    now_unix_seconds: i64,
) -> Result<VerifiedSignedOneStepAdmissionV1, SignedMcpAdmissionErrorV1> {
    verify_signed_scope_v1(
        bytes,
        key,
        expected_issuer,
        expected_audience,
        installed_subject,
        expected_request_id,
        now_unix_seconds,
        STATUS_SCOPE,
    )
}

pub fn verify_signed_one_step_catalog_v1(
    bytes: &[u8],
    key: &[u8; 32],
    expected_issuer: &str,
    expected_audience: &str,
    installed_subject: &str,
    expected_request_id: &str,
    now_unix_seconds: i64,
) -> Result<VerifiedSignedOneStepAdmissionV1, SignedMcpAdmissionErrorV1> {
    verify_signed_scope_v1(
        bytes,
        key,
        expected_issuer,
        expected_audience,
        installed_subject,
        expected_request_id,
        now_unix_seconds,
        CATALOG_SCOPE,
    )
}

fn verify_signed_scope_v1(
    bytes: &[u8],
    key: &[u8; 32],
    expected_issuer: &str,
    expected_audience: &str,
    installed_subject: &str,
    expected_request_id: &str,
    now_unix_seconds: i64,
    expected_scope: &str,
) -> Result<VerifiedSignedOneStepAdmissionV1, SignedMcpAdmissionErrorV1> {
    if bytes.is_empty() || bytes.len() > SIGNED_MCP_ADMISSION_MAX_BYTES_V1 {
        return Err(SignedMcpAdmissionErrorV1::InvalidWire);
    }
    let record: SignedOneStepAdmissionV1 =
        serde_json::from_slice(bytes).map_err(|_| SignedMcpAdmissionErrorV1::InvalidWire)?;
    let canonical =
        serde_json::to_vec(&record).map_err(|_| SignedMcpAdmissionErrorV1::InvalidWire)?;
    if canonical.as_slice() != bytes
        || record.schema_revision != SIGNED_MCP_ADMISSION_REVISION_V1
        || !canonical_uuid(&record.request_id, false)
        || !canonical_uuid(&record.nonce, true)
        || !bounded_https(&record.issuer, false)
        || !bounded_https(&record.audience, true)
        || !bounded_subject(&record.subject)
        || record.scope != expected_scope
    {
        return Err(SignedMcpAdmissionErrorV1::InvalidWire);
    }
    if record.issuer != expected_issuer
        || record.audience != expected_audience
        || record.subject != installed_subject
        || record.request_id != expected_request_id
    {
        return Err(SignedMcpAdmissionErrorV1::Mismatch);
    }
    if record.issued_at_unix_seconds <= 0
        || record
            .expires_at_unix_seconds
            .checked_sub(record.issued_at_unix_seconds)
            != Some(SIGNED_MCP_ADMISSION_TTL_SECONDS_V1)
        || now_unix_seconds
            < record
                .issued_at_unix_seconds
                .saturating_sub(SIGNED_MCP_ADMISSION_CLOCK_SKEW_SECONDS_V1)
        || now_unix_seconds >= record.expires_at_unix_seconds
    {
        return Err(SignedMcpAdmissionErrorV1::NotActive);
    }
    let bytes =
        hex_bytes(&record.signature_hex).ok_or(SignedMcpAdmissionErrorV1::InvalidSignature)?;
    if bytes.len() != 32 {
        return Err(SignedMcpAdmissionErrorV1::InvalidSignature);
    }
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("fixed 32-byte HMAC key");
    mac.update(canonical_message(&record).as_bytes());
    mac.verify_slice(&bytes)
        .map_err(|_| SignedMcpAdmissionErrorV1::InvalidSignature)?;
    Ok(VerifiedSignedOneStepAdmissionV1 {
        request_id: record.request_id,
        issuer: record.issuer,
        audience: record.audience,
        subject: record.subject,
        nonce: record.nonce,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> (SignedOneStepAdmissionV1, [u8; 32]) {
        let key = [0xab; 32];
        let record = seal_one_step_admission_for_private_fixture_v1(
            "d54eb078-c5e9-49ba-bc6e-c3a91fa778ca",
            "https://auth.example.org",
            "https://mcp.example.org/mcp",
            "verified-human-123",
            1_900_000_000,
            "c62d0fe6-49a4-4b15-9ced-1dc3e0c6300d",
            &key,
        );
        (record, key)
    }

    fn verify(
        record: &SignedOneStepAdmissionV1,
        key: &[u8; 32],
        now: i64,
    ) -> Result<VerifiedSignedOneStepAdmissionV1, SignedMcpAdmissionErrorV1> {
        verify_signed_one_step_admission_v1(
            &serde_json::to_vec(record).unwrap(),
            key,
            "https://auth.example.org",
            "https://mcp.example.org/mcp",
            "verified-human-123",
            "d54eb078-c5e9-49ba-bc6e-c3a91fa778ca",
            now,
        )
    }

    #[test]
    fn valid_signed_exact_scope_and_timing() {
        let (record, key) = sample();
        // Independent Node Web Crypto HMAC-SHA256 fixture: proves a shared
        // Worker/native byte contract, not merely self-consistent Rust crypto.
        assert_eq!(
            record.signature_hex,
            "c02cd955c775580df128b99f73873c1443b19575b8f4e552f5b53e4d1d70eaea"
        );
        assert_eq!(
            verify(&record, &key, 1_900_000_015).unwrap().request_id,
            record.request_id
        );
        assert!(matches!(
            verify(&record, &key, 1_900_000_030),
            Err(SignedMcpAdmissionErrorV1::NotActive)
        ));
        assert!(matches!(
            verify(&record, &key, 1_899_999_994),
            Err(SignedMcpAdmissionErrorV1::NotActive)
        ));
    }

    #[test]
    fn tampered_subject_scope_uuid_signature_and_key_refused() {
        let (record, key) = sample();
        let mut changed = record.clone();
        changed.subject = "forged-user".into();
        assert!(verify(&changed, &key, 1_900_000_015).is_err());
        let mut changed = record.clone();
        changed.scope = "site_architect.run_one other".into();
        assert!(verify(&changed, &key, 1_900_000_015).is_err());
        let mut changed = record.clone();
        changed.nonce = "00000000-0000-0000-0000-000000000000".into();
        assert!(verify(&changed, &key, 1_900_000_015).is_err());
        let mut changed = record.clone();
        changed.signature_hex = "00".repeat(32);
        assert!(verify(&changed, &key, 1_900_000_015).is_err());
        assert!(verify(&record, &[0xcd; 32], 1_900_000_015).is_err());
        assert!(decode_admission_signing_key_v1(b"abc").is_err());
        assert_eq!(
            decode_admission_signing_key_v1("ab".repeat(32).as_bytes()).unwrap(),
            key
        );
    }

    #[test]
    fn noncanonical_json_and_extra_fields_refused() {
        let (record, key) = sample();
        let json = serde_json::to_vec(&record).unwrap();
        let mut spaced = json.clone();
        spaced.push(b'\n');
        assert!(verify_signed_one_step_admission_v1(
            &spaced,
            &key,
            &record.issuer,
            &record.audience,
            &record.subject,
            &record.request_id,
            1_900_000_015
        )
        .is_err());
        let mut value: serde_json::Value = serde_json::from_slice(&json).unwrap();
        value["tenant_id"] = serde_json::json!("forged");
        assert!(verify_signed_one_step_admission_v1(
            &serde_json::to_vec(&value).unwrap(),
            &key,
            &record.issuer,
            &record.audience,
            &record.subject,
            &record.request_id,
            1_900_000_015
        )
        .is_err());
    }

    #[test]
    fn status_proof_cannot_start_and_start_proof_cannot_read_status() {
        let (start, key) = sample();
        let status = seal_one_step_status_for_private_fixture_v1(
            &start.request_id,
            &start.issuer,
            &start.audience,
            &start.subject,
            1_900_000_000,
            &start.nonce,
            &key,
        );
        let verify_status = |record: &SignedOneStepAdmissionV1| {
            verify_signed_one_step_status_v1(
                &serde_json::to_vec(record).unwrap(),
                &key,
                &start.issuer,
                &start.audience,
                &start.subject,
                &start.request_id,
                1_900_000_015,
            )
        };
        // An independent Node Web Crypto fixture keeps the read-only scope
        // interoperable without accepting Start's already-pinned digest.
        assert_eq!(
            status.signature_hex,
            "0a7dd2247a12dca0e691e9c1588cc4643e55fb4e91a121b0b8947d84543c6efc"
        );
        assert_eq!(verify_status(&status).unwrap().request_id, start.request_id);
        assert!(verify_status(&start).is_err());
        assert!(verify(&status, &key, 1_900_000_015).is_err());
        assert_ne!(start.signature_hex, status.signature_hex);
        let mut forged = start.clone();
        forged.scope = STATUS_SCOPE.into();
        assert!(verify_status(&forged).is_err());
        let mut forged = status.clone();
        forged.scope = START_SCOPE.into();
        assert!(verify(&forged, &key, 1_900_000_015).is_err());
    }

    #[test]
    fn catalog_proof_cannot_be_replayed_as_start_or_status() {
        let (start, key) = sample();
        let catalog = seal_one_step_catalog_for_private_fixture_v1(
            &start.request_id,
            &start.issuer,
            &start.audience,
            &start.subject,
            1_900_000_000,
            &start.nonce,
            &key,
        );
        assert_eq!(
            catalog.signature_hex,
            "f3a6f36be9a917f5c656df916084b69e65cac3c457448bdeede79c7375f15275"
        );
        let bytes = serde_json::to_vec(&catalog).unwrap();
        assert!(verify_signed_one_step_catalog_v1(
            &bytes,
            &key,
            &start.issuer,
            &start.audience,
            &start.subject,
            &start.request_id,
            1_900_000_015,
        )
        .is_ok());
        assert!(verify_signed_one_step_admission_v1(
            &bytes,
            &key,
            &start.issuer,
            &start.audience,
            &start.subject,
            &start.request_id,
            1_900_000_015,
        )
        .is_err());
        assert!(verify_signed_one_step_status_v1(
            &bytes,
            &key,
            &start.issuer,
            &start.audience,
            &start.subject,
            &start.request_id,
            1_900_000_015,
        )
        .is_err());
    }

    #[test]
    fn preview_is_bound_to_exact_user_operation_input_and_non_start_scope() {
        let (start, key) = sample();
        let preview = seal_inline_pure_preview_for_private_fixture_v1(
            &start.request_id,
            &start.issuer,
            &start.audience,
            &start.subject,
            1_900_000_000,
            &start.nonce,
            crate::OperationRef {
                id: crate::OperationId("semantic.entity_spans".into()),
                revision: 1,
            },
            r#"{"section_id":"s1","raw_text":"one EUR"}"#,
            &key,
        );
        // Independently calculated with Node crypto HMAC-SHA256.
        assert_eq!(
            preview.input_sha256_hex,
            "decc8916ad67b76e378340471e2a805249436aadad851c443840a62fb6aa886d"
        );
        assert_eq!(
            preview.signature_hex,
            "c88aec2203bae18c31439ef4688a4bfcacdce3c79abd0d01f39be03562dce171"
        );
        let verified = |value: &SignedInlinePurePreviewV1| {
            verify_signed_inline_pure_preview_v1(
                &serde_json::to_vec(value).unwrap(),
                &key,
                &start.issuer,
                &start.audience,
                &start.subject,
                1_900_000_015,
            )
        };
        assert!(verified(&preview).is_ok());
        let mut tampered = preview.clone();
        tampered.input_json.push(' ');
        assert!(verified(&tampered).is_err());
        let mut tampered = preview.clone();
        tampered.operation.revision = 2;
        assert!(verified(&tampered).is_err());
        let mut tampered = preview.clone();
        tampered.subject = "forged-user".into();
        assert!(verified(&tampered).is_err());
        let mut tampered = preview.clone();
        tampered.scope = START_SCOPE.into();
        assert!(verified(&tampered).is_err());
        let mut tampered = preview.clone();
        tampered.input_sha256_hex = "00".repeat(32);
        assert!(verified(&tampered).is_err());
        assert!(verify_signed_one_step_admission_v1(
            &serde_json::to_vec(&preview).unwrap(),
            &key,
            &start.issuer,
            &start.audience,
            &start.subject,
            &start.request_id,
            1_900_000_015,
        )
        .is_err());
        assert!(verified(&preview).is_ok());
        assert!(verify_signed_inline_pure_preview_v1(
            &serde_json::to_vec(&preview).unwrap(),
            &key,
            &start.issuer,
            &start.audience,
            &start.subject,
            1_900_000_030,
        )
        .is_err());
    }

    #[test]
    fn approval_has_its_own_signature_domain_and_cannot_replay_preview_or_start() {
        let (start, key) = sample();
        let operation = crate::OperationRef {
            id: crate::OperationId("semantic.entity_spans".into()),
            revision: 1,
        };
        let approval = seal_inline_pure_approval_for_private_fixture_v1(
            &start.request_id,
            &start.issuer,
            &start.audience,
            &start.subject,
            1_900_000_000,
            &start.nonce,
            operation.clone(),
            r#"{"section_id":"s1","raw_text":"one EUR"}"#,
            &key,
        );
        let verify_approval = |value: &SignedInlinePurePreviewV1| {
            verify_signed_inline_pure_approval_v1(
                &serde_json::to_vec(value).unwrap(),
                &key,
                &start.issuer,
                &start.audience,
                &start.subject,
                1_900_000_015,
            )
        };
        assert!(verify_approval(&approval).is_ok());
        assert!(verify_signed_inline_pure_preview_v1(
            &serde_json::to_vec(&approval).unwrap(),
            &key,
            &start.issuer,
            &start.audience,
            &start.subject,
            1_900_000_015,
        )
        .is_err());
        let mut tampered = approval.clone();
        tampered.scope = PREVIEW_SCOPE.into();
        assert!(verify_approval(&tampered).is_err());
        let mut tampered = approval.clone();
        tampered.input_json.push(' ');
        assert!(verify_approval(&tampered).is_err());
        let mut tampered = approval.clone();
        tampered.operation.revision = 2;
        assert!(verify_approval(&tampered).is_err());
        let mut tampered = approval.clone();
        tampered.subject = "forged-user".into();
        assert!(verify_approval(&tampered).is_err());
        let preview = seal_inline_pure_preview_for_private_fixture_v1(
            &start.request_id,
            &start.issuer,
            &start.audience,
            &start.subject,
            1_900_000_000,
            &start.nonce,
            operation,
            r#"{"section_id":"s1","raw_text":"one EUR"}"#,
            &key,
        );
        assert!(verify_approval(&preview).is_err());
        assert!(verify_signed_one_step_admission_v1(
            &serde_json::to_vec(&approval).unwrap(),
            &key,
            &start.issuer,
            &start.audience,
            &start.subject,
            &start.request_id,
            1_900_000_015,
        )
        .is_err());
    }

    #[test]
    fn executable_pure_proof_is_bound_to_exact_input_and_never_approves_itself() {
        let (start, key) = sample();
        let operation = crate::OperationRef {
            id: crate::OperationId("semantic.entity_spans".into()),
            revision: 1,
        };
        let input = r#"{"section_id":"s1","raw_text":"one EUR"}"#;
        let execution = seal_inline_pure_execution_for_private_fixture_v1(
            &start.request_id,
            &start.issuer,
            &start.audience,
            &start.subject,
            1_900_000_000,
            &start.nonce,
            operation.clone(),
            input,
            &key,
        );
        let verify = |proof: &SignedInlinePurePreviewV1| {
            verify_signed_inline_pure_execution_v1(
                &serde_json::to_vec(proof).unwrap(),
                &key,
                &start.issuer,
                &start.audience,
                &start.subject,
                1_900_000_015,
            )
        };
        assert!(verify(&execution).is_ok());
        let approval = seal_inline_pure_approval_for_private_fixture_v1(
            &start.request_id,
            &start.issuer,
            &start.audience,
            &start.subject,
            1_900_000_000,
            &start.nonce,
            operation.clone(),
            input,
            &key,
        );
        let preview = seal_inline_pure_preview_for_private_fixture_v1(
            &start.request_id,
            &start.issuer,
            &start.audience,
            &start.subject,
            1_900_000_000,
            &start.nonce,
            operation,
            input,
            &key,
        );
        assert!(verify(&approval).is_err());
        assert!(verify(&preview).is_err());
        assert!(verify_signed_inline_pure_approval_v1(
            &serde_json::to_vec(&execution).unwrap(),
            &key,
            &start.issuer,
            &start.audience,
            &start.subject,
            1_900_000_015,
        )
        .is_err());
        assert!(verify_signed_one_step_admission_v1(
            &serde_json::to_vec(&execution).unwrap(),
            &key,
            &start.issuer,
            &start.audience,
            &start.subject,
            &start.request_id,
            1_900_000_015,
        )
        .is_err());
        let mut tampered = execution.clone();
        tampered.input_json.push(' ');
        assert!(verify(&tampered).is_err());
        let mut tampered = execution.clone();
        tampered.operation.revision = 2;
        assert!(verify(&tampered).is_err());
        let mut tampered = execution.clone();
        tampered.subject = "forged-user".into();
        assert!(verify(&tampered).is_err());
        assert!(verify_signed_inline_pure_execution_v1(
            &serde_json::to_vec(&execution).unwrap(),
            &key,
            &start.issuer,
            &start.audience,
            &start.subject,
            1_900_000_030,
        )
        .is_err());
    }
}
