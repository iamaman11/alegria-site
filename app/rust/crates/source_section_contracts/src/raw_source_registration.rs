//! Independent raw source registration contract. A capture locator is not
//! authority; the PostgreSQL owner must corroborate it with a committed
//! capture receipt and the actual immutable archive bytes before writing.
use std::collections::{BTreeMap, BTreeSet};

use operation_protocol::{
    ArtifactSchema, EffectId, IdempotencyPolicy, Operation, OperationContract, OperationRef, PortId,
};
use serde::{Deserialize, Serialize};

pub const RAW_SOURCE_REGISTER_ID: &str = "evidence.raw_source.register";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RawSourceCaptureV1 {
    pub context_key: String,
    #[schemars(regex(pattern = "^[0-9a-f]{64}$"))]
    pub capture_dispatch_key: String,
    pub source_url: String,
    #[schemars(regex(pattern = "^[0-9a-f]{64}$"))]
    pub content_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RawSourceRecordV1 {
    pub capture: RawSourceCaptureV1,
    pub final_url: String,
    pub page_id: i64,
    pub section_ids: Vec<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RawSourceRegistrationFailureV1 {
    InvalidInput,
    InvalidEnvelope,
    HistoryUnverified,
    AdmissionDenied,
    CaptureUnavailable,
    CaptureMismatch,
    ArchiveUnavailable,
    ContentMismatch,
    UnsupportedContent,
    ResultTooLarge,
    PersistenceDenied,
    ReceiptConflict,
    OutcomeUnknown,
}

impl RawSourceRegistrationFailureV1 {
    pub const fn code(self) -> &'static str {
        match self {
            Self::InvalidInput => "raw_source.invalid_input",
            Self::InvalidEnvelope => "raw_source.invalid_envelope",
            Self::HistoryUnverified => "raw_source.history_unverified",
            Self::AdmissionDenied => "raw_source.admission_denied",
            Self::CaptureUnavailable => "raw_source.capture_unavailable",
            Self::CaptureMismatch => "raw_source.capture_mismatch",
            Self::ArchiveUnavailable => "raw_source.archive_unavailable",
            Self::ContentMismatch => "raw_source.content_mismatch",
            Self::UnsupportedContent => "raw_source.unsupported_content",
            Self::ResultTooLarge => "raw_source.result_too_large",
            Self::PersistenceDenied => "raw_source.persistence_denied",
            Self::ReceiptConflict => "raw_source.receipt_conflict",
            Self::OutcomeUnknown => "raw_source.outcome_unknown",
        }
    }
}

impl operation_protocol::owner_failure_diagnostic::PublicOwnerFailure
    for RawSourceRegistrationFailureV1
{
    fn public_code(&self) -> &'static str {
        self.code()
    }
}

impl std::fmt::Display for RawSourceRegistrationFailureV1 {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.code())
    }
}

impl std::error::Error for RawSourceRegistrationFailureV1 {}

impl operation_protocol::OwnerFailureSchema for RawSourceRegistrationFailureV1 {
    const SCHEMA_ID: &'static str = "evidence.raw_source_registration_failure";
    const SCHEMA_REVISION: u32 = 1;
}

fn bounded(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

impl RawSourceCaptureV1 {
    pub fn is_well_formed(&self) -> bool {
        bounded(&self.context_key, 512)
            && bounded(&self.source_url, 4096)
            && digest(&self.capture_dispatch_key)
            && digest(&self.content_hash)
    }
}

impl RawSourceRecordV1 {
    pub fn matches_capture(&self, expected: &RawSourceCaptureV1) -> bool {
        &self.capture == expected
            && expected.is_well_formed()
            && bounded(&self.final_url, 4096)
            && self.page_id > 0
            && self.section_ids.iter().all(|id| *id > 0)
            && self.section_ids.iter().collect::<BTreeSet<_>>().len() == self.section_ids.len()
    }
}

pub struct RegisterRawSourceV1;

impl Operation for RegisterRawSourceV1 {
    type Input = RawSourceCaptureV1;
    type Output = RawSourceRecordV1;
    type Failure = RawSourceRegistrationFailureV1;

    fn contract() -> OperationContract {
        OperationContract {
            reference: OperationRef {
                id: RAW_SOURCE_REGISTER_ID.into(),
                revision: 1,
            },
            owner: "postgres_store".into(),
            inputs: BTreeMap::from([(
                PortId::from("source"),
                ArtifactSchema {
                    id: "evidence.source_capture".into(),
                    revision: 1,
                },
            )]),
            outputs: BTreeMap::from([(
                PortId::from("record"),
                ArtifactSchema {
                    id: "evidence.source_record".into(),
                    revision: 1,
                },
            )]),
            invalidates: BTreeSet::new(),
            effects: BTreeSet::from([EffectId::from(RAW_SOURCE_REGISTER_ID)]),
            idempotency: IdempotencyPolicy::AtMostOnce,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_contract_is_independent_and_has_no_raw_html_in_its_input() {
        let contract = RegisterRawSourceV1::contract();
        assert_eq!(contract.owner.as_str(), "postgres_store");
        assert_eq!(
            contract.inputs[&PortId::from("source")].id.as_str(),
            "evidence.source_capture"
        );
        assert_eq!(
            contract.outputs[&PortId::from("record")].id.as_str(),
            "evidence.source_record"
        );
        assert_eq!(contract.effects.len(), 1);
        assert_eq!(contract.idempotency, IdempotencyPolicy::AtMostOnce);
        let mut capture = RawSourceCaptureV1 {
            context_key: "context".into(),
            capture_dispatch_key: "a".repeat(64),
            source_url: "https://example.org/fees".into(),
            content_hash: "b".repeat(64),
        };
        let mut record = RawSourceRecordV1 {
            capture: capture.clone(),
            final_url: capture.source_url.clone(),
            page_id: 1,
            section_ids: vec![2, 3],
        };
        assert!(record.matches_capture(&capture));
        record.section_ids.push(2);
        assert!(!record.matches_capture(&capture));
        record.section_ids.pop();
        capture.content_hash = "c".repeat(64);
        assert!(!record.matches_capture(&capture));
        capture.capture_dispatch_key = "../archive".into();
        assert!(!capture.is_well_formed());
    }
}
