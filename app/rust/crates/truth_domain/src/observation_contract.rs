//! Authoritative, bounded observation of already recorded knowledge.
//! It does not adjudicate candidates or confer publishing admissibility.
use operation_protocol::{
    owner_failure_diagnostic::PublicOwnerFailure, Operation, OperationContract,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::fmt;

pub const MAX_OBSERVATION_ROWS: u16 = 50;

fn identity(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 512
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ObservationScopeV1 {
    pub tenant_id: String,
    pub context_key: String,
}

impl ObservationScopeV1 {
    pub fn valid_for(&self, tenant: &str) -> bool {
        identity(&self.tenant_id)
            && self.tenant_id.len() <= 128
            && self.tenant_id == tenant
            && identity(&self.context_key)
    }
}

/// Keyset pagination, not a cursor into a permanently frozen database.
/// Each independent execution reports its own observation time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ObservationPageV1 {
    pub after: Option<String>,
    #[schemars(range(min = 1, max = MAX_OBSERVATION_ROWS))]
    pub limit: u16,
}

impl ObservationPageV1 {
    pub fn valid(&self) -> bool {
        (1..=MAX_OBSERVATION_ROWS).contains(&self.limit)
            && self.after.as_deref().is_none_or(identity)
    }

    pub fn valid_result<'a>(
        &self,
        ids: impl Iterator<Item = &'a str>,
        next_after: Option<&str>,
    ) -> bool {
        let mut previous = self.after.as_deref();
        let mut count = 0usize;
        for id in ids {
            if !identity(id) || previous.is_some_and(|last| last >= id) {
                return false;
            }
            previous = Some(id);
            count += 1;
        }
        self.valid()
            && count <= usize::from(self.limit)
            && next_after
                .is_none_or(|next| count == usize::from(self.limit) && Some(next) == previous)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ObservationFailureV1 {
    InvalidInput,
    WireInvalid,
    ReadDenied,
    NotFound,
    GovernancePending,
    DatabaseUnavailable,
    EvidenceInvalid,
    ResultTooLarge,
    OwnerNotInstalled,
}

impl ObservationFailureV1 {
    pub fn retryable(self) -> bool {
        matches!(self, Self::GovernancePending | Self::DatabaseUnavailable)
    }
}

impl PublicOwnerFailure for ObservationFailureV1 {
    fn public_code(&self) -> &'static str {
        match self {
            Self::InvalidInput => "observation.invalid_input",
            Self::WireInvalid => "observation.wire_invalid",
            Self::ReadDenied => "observation.read_denied",
            Self::NotFound => "observation.not_found",
            Self::GovernancePending => "observation.governance_pending",
            Self::DatabaseUnavailable => "observation.database_unavailable",
            Self::EvidenceInvalid => "observation.evidence_invalid",
            Self::ResultTooLarge => "observation.result_too_large",
            Self::OwnerNotInstalled => "observation.owner_not_installed",
        }
    }
}

impl fmt::Display for ObservationFailureV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.public_code())
    }
}

impl std::error::Error for ObservationFailureV1 {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceKindV1 {
    Candidate,
    Rule,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CandidateStatusV1 {
    Candidate,
    Structured,
    NeedsHitl,
    Rejected,
    Verified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RecordedRuleStatusV1 {
    Pending,
    Verified,
    Disputed,
    Deprecated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RecordedAdmissibilityV1 {
    Admissible,
    NotAdmissible,
    NeedsHitl,
    AdmissibleWithWarning,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RecordedFreshnessV1 {
    Fresh,
    Watch,
    Stale,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum EvidenceStateV1 {
    Candidate {
        status: CandidateStatusV1,
    },
    Rule {
        status: RecordedRuleStatusV1,
        publish_admissibility: RecordedAdmissibilityV1,
        freshness: RecordedFreshnessV1,
    },
}

impl EvidenceStateV1 {
    pub fn kind(&self) -> EvidenceKindV1 {
        match self {
            Self::Candidate { .. } => EvidenceKindV1::Candidate,
            Self::Rule { .. } => EvidenceKindV1::Rule,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KnowledgeEvidenceQueryV1 {
    pub scope: ObservationScopeV1,
    pub kind: EvidenceKindV1,
    pub page: ObservationPageV1,
}

impl KnowledgeEvidenceQueryV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), ObservationFailureV1> {
        if self.scope.valid_for(tenant) && self.page.valid() {
            Ok(())
        } else {
            Err(ObservationFailureV1::InvalidInput)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordedEvidenceSourceV1 {
    pub section_id: i64,
    pub page_id: i64,
    pub url: String,
    pub quote: String,
    pub recorded_snapshot_hash: Option<String>,
    pub observed_at: Option<String>,
    pub span_start: Option<i32>,
    pub span_end: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KnowledgeEvidenceRowV1 {
    pub record_id: String,
    pub concept_key: String,
    pub role: String,
    pub state: EvidenceStateV1,
    pub source_key: Option<String>,
    /// Current curator policy confirmation, not a new factual verification.
    pub source_policy_confirmed: bool,
    pub evidence: Option<RecordedEvidenceSourceV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KnowledgeEvidencePageV1 {
    pub request: KnowledgeEvidenceQueryV1,
    pub observed_at: String,
    pub rows: Vec<KnowledgeEvidenceRowV1>,
    pub next_after: Option<String>,
}

impl KnowledgeEvidencePageV1 {
    pub fn validate_for(
        &self,
        request: &KnowledgeEvidenceQueryV1,
    ) -> Result<(), ObservationFailureV1> {
        request.validate(&request.scope.tenant_id)?;
        if &self.request != request
            || self.observed_at.is_empty()
            || !request.page.valid_result(
                self.rows.iter().map(|row| row.record_id.as_str()),
                self.next_after.as_deref(),
            )
            || self.rows.iter().any(|row| {
                row.state.kind() != request.kind
                    || !identity(&row.concept_key)
                    || row.role.is_empty()
                    || (row.source_policy_confirmed && row.source_key.is_none())
                    || (request.kind == EvidenceKindV1::Candidate && row.evidence.is_none())
                    || row.evidence.as_ref().is_some_and(|source| {
                        source.section_id <= 0
                            || source.page_id <= 0
                            || source.url.is_empty()
                            || match (source.span_start, source.span_end) {
                                (Some(start), Some(end)) => start < 0 || end <= start,
                                (None, None) => false,
                                _ => true,
                            }
                    })
            })
        {
            return Err(ObservationFailureV1::EvidenceInvalid);
        }
        Ok(())
    }
}

pub struct QueryKnowledgeEvidence;

impl Operation for QueryKnowledgeEvidence {
    type Input = KnowledgeEvidenceQueryV1;
    type Output = KnowledgeEvidencePageV1;
    type Failure = ObservationFailureV1;

    fn contract() -> OperationContract {
        crate::verified_support_contract::contract(
            "knowledge.evidence.query",
            "postgres_truth",
            &[("input", "knowledge.evidence.query_request")],
            ("output", "knowledge.evidence.page"),
            Some("postgres.knowledge_evidence.read"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_order_bound_and_cursor() {
        let page = ObservationPageV1 {
            after: Some("a".into()),
            limit: 2,
        };
        assert!(page.valid_result(["b", "c"].into_iter(), Some("c")));
        assert!(page.valid_result(["b"].into_iter(), None));
        assert!(page.valid_result(std::iter::empty(), None));
        assert!(!page.valid_result(["a", "b"].into_iter(), Some("b")));
        assert!(!page.valid_result(["c", "b"].into_iter(), Some("b")));
        assert!(!page.valid_result(["b"].into_iter(), Some("b")));
        assert!(!page.valid_result(["b", "c", "d"].into_iter(), None));
        assert!(!ObservationPageV1 {
            after: None,
            limit: 51,
        }
        .valid());
    }

    #[test]
    fn independent_evidence_scope_and_ports() {
        let query = KnowledgeEvidenceQueryV1 {
            scope: ObservationScopeV1 {
                tenant_id: "tenant".into(),
                context_key: "context".into(),
            },
            kind: EvidenceKindV1::Candidate,
            page: ObservationPageV1 {
                after: None,
                limit: 10,
            },
        };
        assert!(query.validate("tenant").is_ok());
        assert_eq!(
            query.validate("foreign"),
            Err(ObservationFailureV1::InvalidInput)
        );
        let contract = QueryKnowledgeEvidence::contract();
        assert_eq!(contract.owner.0, "postgres_truth");
        assert_eq!(contract.inputs.len(), 1);
        assert_eq!(contract.outputs.len(), 1);
        assert_eq!(contract.effects.len(), 1);
    }
}
