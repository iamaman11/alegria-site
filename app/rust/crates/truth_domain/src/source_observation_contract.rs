//! Typed PostgreSQL source observation, not a pure transformation or a
//! certified knowledge write. The owner checks actual Temporal History and
//! the existing independent business root before reading source bytes.
use std::collections::{BTreeMap, BTreeSet};

use operation_protocol::{
    ArtifactSchema, EffectId, IdempotencyPolicy, Operation, OperationContract, OperationRef, PortId,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::operations::{FactFreshnessV1, FactSourcePolicyV1, FactSourceV1};

pub const OPERATION_ID: &str = "pg.truth_source.observe";
pub const OWNER_ID: &str = "postgres_store";
pub const INPUT_PORT: &str = "lookup";
pub const OUTPUT_PORT: &str = "observation";
pub const HTML_PORT: &str = "html_snapshot";
pub use source_section_contracts::{DocumentSectionTypeV1, HtmlSnapshotV1};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TruthSourceLookupV1 {
    pub context_key: String,
    pub section_id: i64,
}

/// Observed bytes and policy at one DB statement, not semantic entailment.
/// The public wire DTO is NEVER a trusted authority when supplied externally.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TruthSourceObservationV1 {
    pub context_key: String,
    pub source: FactSourceV1,
    pub section_text: String,
    pub section_hash: String,
    pub section_order: usize,
    pub heading_path: String,
    pub heading_level: usize,
    pub section_type: DocumentSectionTypeV1,
    pub confirmation_id: String,
    pub policy_hash: String,
    pub policy: FactSourcePolicyV1,
    pub freshness: FactFreshnessV1,
}

/// Two separately typed ports from one consistent PostgreSQL observation.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TruthSourceObservationPortsV1 {
    pub observation: TruthSourceObservationV1,
    pub html_snapshot: HtmlSnapshotV1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TruthSourceReadFailureV1 {
    InvalidRequest,
    ReaderDenied,
    BusinessRunDenied,
    SourceUnavailable,
    SnapshotHashMismatch,
    PolicyNotConfirmed,
    InvalidPolicy,
    AssertionMismatch,
    HistoryUnverified,
    ReaderNotInstalled,
    ResultTooLarge,
    Database,
}

impl operation_protocol::OwnerFailureSchema for TruthSourceReadFailureV1 {
    const SCHEMA_ID: &'static str = "truth.source_read_failure";
    const SCHEMA_REVISION: u32 = 1;
}

impl TruthSourceReadFailureV1 {
    pub fn code(self) -> &'static str {
        match self {
            Self::InvalidRequest => "truth_source.invalid_request",
            Self::ReaderDenied => "truth_source.reader_denied",
            Self::BusinessRunDenied => "truth_source.business_run_denied",
            Self::SourceUnavailable => "truth_source.source_unavailable",
            Self::SnapshotHashMismatch => "truth_source.snapshot_hash_mismatch",
            Self::PolicyNotConfirmed => "truth_source.policy_not_confirmed",
            Self::InvalidPolicy => "truth_source.invalid_policy",
            Self::AssertionMismatch => "truth_source.assertion_mismatch",
            Self::HistoryUnverified => "truth_source.history_unverified",
            Self::ReaderNotInstalled => "truth_source.reader_not_installed",
            Self::ResultTooLarge => "truth_source.result_too_large",
            Self::Database => "truth_source.database",
        }
    }
}

impl std::fmt::Display for TruthSourceReadFailureV1 {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.code())
    }
}

impl std::error::Error for TruthSourceReadFailureV1 {}

pub struct ObserveTruthSourceV1;

impl Operation for ObserveTruthSourceV1 {
    type Input = TruthSourceLookupV1;
    type Output = TruthSourceObservationPortsV1;
    type Failure = TruthSourceReadFailureV1;

    fn contract() -> OperationContract {
        OperationContract {
            reference: OperationRef {
                id: OPERATION_ID.into(),
                revision: 1,
            },
            owner: OWNER_ID.into(),
            inputs: BTreeMap::from([(
                PortId::from(INPUT_PORT),
                ArtifactSchema {
                    id: "truth.source_lookup".into(),
                    revision: 1,
                },
            )]),
            outputs: BTreeMap::from([
                (
                    PortId::from(OUTPUT_PORT),
                    ArtifactSchema {
                        id: "truth.pg_source_observation".into(),
                        revision: 1,
                    },
                ),
                (
                    PortId::from(HTML_PORT),
                    source_section_contracts::html_snapshot_schema(),
                ),
            ]),
            invalidates: BTreeSet::new(),
            effects: BTreeSet::from([EffectId(OPERATION_ID.into())]),
            // External read has no mutation; retry is still disabled by the
            // Activity adapter to avoid silently observing a different instant.
            idempotency: IdempotencyPolicy::Idempotent,
        }
    }
}
