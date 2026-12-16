//! Immutable candidate revisions, not verified knowledge. Assess against
//! authoritative stored schema, dictionary and evidence in the PG transaction.

use operation_protocol::{Operation, OperationContract};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::knowledge_editions::Edition;
use crate::knowledge_entities::{assess_dictionary, EntityDictionaryV1};
use crate::knowledge_model::{
    assess_claim, compare_distinct_assessed_claims, key_valid, ClaimAssessmentStatusV1,
    ClaimAssessmentV1, ClaimComparisonV1, ClaimEvidenceV1, EvidenceSectionV1, KnowledgeClaimV1,
    KnowledgeSchemaV1, KnowledgeScopeV1,
};
use crate::knowledge_model::{EntityRefV1, KnowledgeValueV1};
use crate::knowledge_schema_store::{
    KnowledgeSchemaFailureV1 as Failure, KnowledgeSchemaVersionV1,
};
use crate::source_policy::{PolicySourceV1, RecordedSourcePolicyV1, SourcePolicyStatusV1};

const MAX_DECISION_ROWS: u16 = 16;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KnowledgeCandidateCommitV1 {
    pub expected_revision: u64,
    pub revision: u64,
    pub dictionary_revision: u64,
    pub claim: KnowledgeClaimV1,
}

impl KnowledgeCandidateCommitV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !self.claim.scope.valid_for(tenant) {
            return Err(Failure::AdmissionDenied);
        }
        let source = &self.claim.evidence.source;
        let identity_valid = [&source.source_key, &source.snapshot_ref, &source.section_id]
            .into_iter()
            .all(|value| {
                !value.is_empty()
                    && value.len() <= 512
                    && value.trim() == value
                    && !value.chars().any(char::is_control)
            });
        if !key_valid(&self.claim.claim_key)
            || !key_valid(&self.claim.schema_key)
            || !(1..=i64::MAX as u64).contains(&self.claim.schema_revision)
            || !(1..=i64::MAX as u64).contains(&self.dictionary_revision)
            || !(1..=i64::MAX as u64).contains(&self.revision)
            || self.expected_revision.checked_add(1) != Some(self.revision)
            || !identity_valid
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }

    pub fn assess(
        &self,
        schema: Option<&KnowledgeSchemaV1>,
        dictionary: Option<&EntityDictionaryV1>,
        section: Option<&EvidenceSectionV1>,
        tenant: &str,
    ) -> Result<ClaimAssessmentV1, CandidateFindingV1> {
        let schema = schema.ok_or(CandidateFindingV1::SchemaNotFound)?;
        let dictionary = dictionary.ok_or(CandidateFindingV1::DictionaryNotFound)?;
        let section = section.ok_or(CandidateFindingV1::SourceSectionNotFound)?;
        if dictionary.scope != self.claim.scope
            || dictionary.schema_key != self.claim.schema_key
            || dictionary.schema_revision != self.claim.schema_revision
            || dictionary.revision != self.dictionary_revision
            || !assess_dictionary(dictionary, schema, tenant).is_empty()
        {
            return Err(CandidateFindingV1::DictionaryMismatch);
        }
        let contains = |identity: &EntityRefV1| {
            dictionary
                .entities
                .iter()
                .any(|entry| &entry.identity == identity)
        };
        if !contains(&self.claim.subject) {
            return Err(CandidateFindingV1::SubjectNotFound);
        }
        if let KnowledgeValueV1::Entity { value } = &self.claim.value {
            if !contains(value) {
                return Err(CandidateFindingV1::ObjectNotFound);
            }
        }
        let assessment = assess_claim(schema, &self.claim, section, tenant);
        if assessment.status == ClaimAssessmentStatusV1::Invalid {
            return Err(CandidateFindingV1::InvalidClaim { assessment });
        }
        Ok(assessment)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CandidateFindingV1 {
    SchemaNotFound,
    DictionaryNotFound,
    DictionaryMismatch,
    SourceSectionNotFound,
    SubjectNotFound,
    ObjectNotFound,
    InvalidClaim { assessment: ClaimAssessmentV1 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KnowledgeCandidateReceiptV1 {
    pub candidate: KnowledgeCandidateCommitV1,
    pub assessment: ClaimAssessmentV1,
    pub dispatch_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum KnowledgeCandidateCommitResultV1 {
    Committed {
        receipt: KnowledgeCandidateReceiptV1,
    },
    Rejected {
        finding: CandidateFindingV1,
    },
}

pub struct CommitKnowledgeCandidate;

impl Operation for CommitKnowledgeCandidate {
    type Input = KnowledgeCandidateCommitV1;
    type Output = KnowledgeCandidateCommitResultV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        crate::verified_support_contract::contract(
            "knowledge.candidate.commit",
            "postgres_store",
            &[("input", "knowledge.candidate_commit")],
            ("output", "knowledge.candidate_commit_result"),
            Some("postgres.knowledge.candidate.commit"),
        )
    }
}

// Durable candidate identity is independent of the run that created it.
// Exact reads restore the same revision even after a later correction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KnowledgeCandidateReadV1 {
    pub scope: KnowledgeScopeV1,
    pub claim_key: String,
    pub version: KnowledgeSchemaVersionV1,
}

impl KnowledgeCandidateReadV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !self.scope.valid_for(tenant) {
            return Err(Failure::AdmissionDenied);
        }
        if !key_valid(&self.claim_key)
            || matches!(self.version, KnowledgeSchemaVersionV1::Exact { revision }
                if !(1..=i64::MAX as u64).contains(&revision))
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordedKnowledgeCandidateV1 {
    pub candidate: KnowledgeCandidateCommitV1,
    pub recorded_at_utc_seconds: u64,
    pub dispatch_key: String,
}

impl RecordedKnowledgeCandidateV1 {
    pub fn validate_for(&self, request: &KnowledgeCandidateReadV1) -> Result<(), Failure> {
        let candidate = &self.candidate;
        if candidate.validate(&request.scope.tenant_id).is_err()
            || candidate.claim.scope != request.scope
            || candidate.claim.claim_key != request.claim_key
            || matches!(request.version, KnowledgeSchemaVersionV1::Exact { revision }
                if candidate.revision != revision)
            || self.recorded_at_utc_seconds == 0
            || self.dispatch_key.len() != 64
            || !self
                .dispatch_key
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(Failure::ReceiptInvalid);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum KnowledgeCandidateReadResultV1 {
    NotFound,
    Found {
        recorded: RecordedKnowledgeCandidateV1,
    },
}

pub struct ReadKnowledgeCandidate;

impl Operation for ReadKnowledgeCandidate {
    type Input = KnowledgeCandidateReadV1;
    type Output = KnowledgeCandidateReadResultV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        crate::verified_support_contract::contract(
            "knowledge.candidate.read",
            "postgres_store",
            &[("input", "knowledge.candidate_read")],
            ("output", "knowledge.candidate_read_result"),
            Some("postgres.knowledge.candidate.read"),
        )
    }
}

/// An expert's explicit assessment of one immutable candidate. No task,
/// human assignment, vote, or automatic verification is required.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExpertConclusionV1 {
    Confirm,
    Reject,
    Clarify,
    NeedsResearch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExpertEvidenceRelationV1 {
    Supports,
    Contradicts,
    Context,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExpertEvidenceV1 {
    pub evidence: ClaimEvidenceV1,
    pub relation: ExpertEvidenceRelationV1,
}

pub const MAX_EXPERT_EVIDENCE: usize = 4;
pub const MAX_EXPERT_EVIDENCE_QUOTE_BYTES: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CandidateExpertDecisionV1 {
    pub scope: KnowledgeScopeV1,
    pub claim_key: String,
    pub candidate_revision: u64,
    pub expected_decision_revision: u64,
    pub decision_revision: u64,
    pub conclusion: ExpertConclusionV1,
    pub reason: String,
    /// Supplementary citations preserve expert reasoning, not automatic
    /// independent authority. The primary evidence policy remains required.
    pub additional_evidence: Vec<ExpertEvidenceV1>,
}

impl CandidateExpertDecisionV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !self.scope.valid_for(tenant) {
            return Err(Failure::AdmissionDenied);
        }
        if !key_valid(&self.claim_key)
            || !(1..=i64::MAX as u64).contains(&self.candidate_revision)
            || !(1..=i64::MAX as u64).contains(&self.decision_revision)
            || self.expected_decision_revision.checked_add(1) != Some(self.decision_revision)
            || self.additional_evidence.len() > MAX_EXPERT_EVIDENCE
            || self
                .additional_evidence
                .iter()
                .any(|item| !item.evidence.reference_valid())
            || self
                .additional_evidence
                .iter()
                .map(|item| item.evidence.quote.len())
                .sum::<usize>()
                > MAX_EXPERT_EVIDENCE_QUOTE_BYTES
            || self
                .additional_evidence
                .iter()
                .enumerate()
                .any(|(index, item)| {
                    self.additional_evidence[..index].iter().any(|previous| {
                        previous.evidence.source == item.evidence.source
                            && previous.evidence.byte_start == item.evidence.byte_start
                            && previous.evidence.byte_end == item.evidence.byte_end
                    })
                })
            || self.reason.trim().is_empty()
            || self.reason.len() > 4096
            || self.reason.trim() != self.reason
            || self.reason.chars().any(char::is_control)
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordedCandidateExpertDecisionV1 {
    pub decision: CandidateExpertDecisionV1,
    pub recorded_by: String,
    pub recorded_at_utc_seconds: u64,
    pub dispatch_key: String,
}

impl RecordedCandidateExpertDecisionV1 {
    pub fn validate_for(
        &self,
        request: &CandidateExpertDecisionV1,
        dispatch_key: &str,
    ) -> Result<(), Failure> {
        if &self.decision != request
            || self.recorded_by.trim().is_empty()
            || self.recorded_by.len() > 256
            || self.recorded_at_utc_seconds == 0
            || self.dispatch_key != dispatch_key
            || self.dispatch_key.len() != 64
            || !self
                .dispatch_key
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(Failure::ReceiptInvalid);
        }
        Ok(())
    }
}

pub struct RecordCandidateExpertDecision;

impl Operation for RecordCandidateExpertDecision {
    type Input = CandidateExpertDecisionV1;
    type Output = RecordedCandidateExpertDecisionV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        crate::verified_support_contract::contract(
            "knowledge.expert_decision.record",
            "postgres_store",
            &[("input", "knowledge.candidate_expert_decision")],
            ("output", "knowledge.recorded_candidate_expert_decision"),
            Some("postgres.knowledge.expert_decision.record"),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExpertDecisionCursorV1 {
    pub claim_key: String,
    pub candidate_revision: u64,
    pub decision_revision: u64,
}

impl ExpertDecisionCursorV1 {
    fn valid(&self) -> bool {
        key_valid(&self.claim_key)
            && (1..=i64::MAX as u64).contains(&self.candidate_revision)
            && (1..=i64::MAX as u64).contains(&self.decision_revision)
    }

    fn from_record(record: &RecordedCandidateExpertDecisionV1) -> Self {
        Self {
            claim_key: record.decision.claim_key.clone(),
            candidate_revision: record.decision.candidate_revision,
            decision_revision: record.decision.decision_revision,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExpertDecisionViewV1 {
    History,
    CurrentUnresolved,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExpertDecisionQueryV1 {
    pub scope: KnowledgeScopeV1,
    pub claim_key: Option<String>,
    pub view: ExpertDecisionViewV1,
    pub after: Option<ExpertDecisionCursorV1>,
    #[schemars(range(min = 1, max = MAX_DECISION_ROWS))]
    pub limit: u16,
}

impl ExpertDecisionQueryV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !self.scope.valid_for(tenant) {
            return Err(Failure::AdmissionDenied);
        }
        if !(1..=MAX_DECISION_ROWS).contains(&self.limit)
            || self.claim_key.as_ref().is_some_and(|key| !key_valid(key))
            || self.after.as_ref().is_some_and(|cursor| {
                !cursor.valid()
                    || self
                        .claim_key
                        .as_ref()
                        .is_some_and(|key| key != &cursor.claim_key)
            })
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }

    pub fn page(
        &self,
        mut records: Vec<RecordedCandidateExpertDecisionV1>,
        tenant: &str,
    ) -> Result<ExpertDecisionPageV1, Failure> {
        self.validate(tenant)?;
        let limit = usize::from(self.limit);
        if records.len() > limit + 1 {
            return Err(Failure::ReceiptInvalid);
        }
        let mut previous = self.after.clone();
        for record in &records {
            let cursor = ExpertDecisionCursorV1::from_record(record);
            if record.decision.validate(tenant).is_err()
                || record.decision.scope != self.scope
                || record
                    .validate_for(&record.decision, &record.dispatch_key)
                    .is_err()
                || self
                    .claim_key
                    .as_ref()
                    .is_some_and(|key| key != &cursor.claim_key)
                || previous.as_ref().is_some_and(|key| key >= &cursor)
                || (self.view == ExpertDecisionViewV1::CurrentUnresolved
                    && !matches!(
                        record.decision.conclusion,
                        ExpertConclusionV1::Clarify | ExpertConclusionV1::NeedsResearch
                    ))
            {
                return Err(Failure::ReceiptInvalid);
            }
            previous = Some(cursor);
        }
        let next_after = if records.len() > limit {
            records.truncate(limit);
            records.last().map(ExpertDecisionCursorV1::from_record)
        } else {
            None
        };
        Ok(ExpertDecisionPageV1 {
            records,
            next_after,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExpertDecisionPageV1 {
    pub records: Vec<RecordedCandidateExpertDecisionV1>,
    pub next_after: Option<ExpertDecisionCursorV1>,
}

pub struct QueryExpertDecisions;

impl Operation for QueryExpertDecisions {
    type Input = ExpertDecisionQueryV1;
    type Output = ExpertDecisionPageV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        crate::verified_support_contract::contract(
            "knowledge.expert_decisions.query",
            "postgres_store",
            &[("input", "knowledge.expert_decision_query")],
            ("output", "knowledge.expert_decision_page"),
            Some("postgres.knowledge.expert_decisions.query"),
        )
    }
}

#[cfg(test)]
mod expert_query_tests {
    use super::*;

    fn record(revision: u64) -> RecordedCandidateExpertDecisionV1 {
        RecordedCandidateExpertDecisionV1 {
            decision: CandidateExpertDecisionV1 {
                scope: KnowledgeScopeV1 {
                    tenant_id: "tenant".into(),
                    site_key: "catalog".into(),
                    topic_key: "furniture".into(),
                },
                claim_key: "material".into(),
                candidate_revision: 1,
                expected_decision_revision: revision - 1,
                decision_revision: revision,
                conclusion: ExpertConclusionV1::NeedsResearch,
                reason: "Check material certificate".into(),
                additional_evidence: Vec::new(),
            },
            recorded_by: "installed-principal".into(),
            recorded_at_utc_seconds: 123,
            dispatch_key: "a".repeat(64),
        }
    }

    #[test]
    fn supplementary_evidence_requires_distinct_exact_spans() {
        let mut decision = record(1).decision;
        let evidence = ClaimEvidenceV1 {
            source: crate::operations::FactSourceV1 {
                source_key: "authored:certificate".into(),
                snapshot_ref: "v1".into(),
                section_id: "0".into(),
            },
            section_content_hash: "a".repeat(64),
            quote: "oak".into(),
            byte_start: 0,
            byte_end: 3,
        };
        let item = ExpertEvidenceV1 {
            evidence,
            relation: ExpertEvidenceRelationV1::Context,
        };
        decision.additional_evidence.push(item.clone());
        assert!(decision.validate("tenant").is_ok());
        decision.additional_evidence.push(item.clone());
        assert_eq!(decision.validate("tenant"), Err(Failure::InvalidInput));
        decision.additional_evidence = vec![item; MAX_EXPERT_EVIDENCE + 1];
        assert_eq!(decision.validate("tenant"), Err(Failure::InvalidInput));
        decision.additional_evidence.truncate(1);
        decision.additional_evidence[0].evidence.byte_end = 2;
        assert_eq!(decision.validate("tenant"), Err(Failure::InvalidInput));
    }

    #[test]
    fn history_page_checks_scope_order_and_cursor() {
        let first = record(1);
        let second = record(2);
        let mut query = ExpertDecisionQueryV1 {
            scope: first.decision.scope.clone(),
            claim_key: Some(first.decision.claim_key.clone()),
            view: ExpertDecisionViewV1::History,
            after: None,
            limit: 1,
        };
        let page = query
            .page(vec![first.clone(), second.clone()], "tenant")
            .unwrap();
        assert_eq!(page.records, vec![first.clone()]);
        assert_eq!(
            page.next_after,
            Some(ExpertDecisionCursorV1::from_record(&first))
        );
        assert_eq!(
            query.page(vec![second.clone(), first.clone()], "tenant"),
            Err(Failure::ReceiptInvalid)
        );
        let mut foreign = second.clone();
        foreign.decision.scope.topic_key = "another-topic".into();
        assert_eq!(
            query.page(vec![foreign], "tenant"),
            Err(Failure::ReceiptInvalid)
        );
        query.after = page.next_after;
        assert_eq!(
            query.page(vec![first], "tenant"),
            Err(Failure::ReceiptInvalid)
        );
        query.view = ExpertDecisionViewV1::CurrentUnresolved;
        let mut closed = second.clone();
        closed.decision.conclusion = ExpertConclusionV1::Confirm;
        assert_eq!(
            query.page(vec![closed], "tenant"),
            Err(Failure::ReceiptInvalid)
        );
        assert_eq!(query.page(vec![second], "tenant").unwrap().next_after, None);
    }
}

/// An independent read of current admission bases, not a permission grant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KnowledgeAdmissibilityRequestV1 {
    pub scope: KnowledgeScopeV1,
    pub claim_key: String,
    pub candidate_revision: u64,
    pub decision_revision: u64,
}

impl KnowledgeAdmissibilityRequestV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !self.scope.valid_for(tenant) {
            return Err(Failure::AdmissionDenied);
        }
        if !key_valid(&self.claim_key)
            || !(1..=i64::MAX as u64).contains(&self.candidate_revision)
            || !(1..=i64::MAX as u64).contains(&self.decision_revision)
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AdmissibilityFindingV1 {
    CandidateNotFound,
    CandidateChanged,
    SchemaChanged,
    DictionaryChanged,
    CandidateBasisInvalid { finding: CandidateFindingV1 },
    CandidateNeedsReview,
    DecisionNotFound,
    DecisionChanged,
    ExpertDidNotConfirm,
    SourcePolicyNotFound,
    SourceWithdrawn,
    SourceTrustUnassessed,
    ObservationTimeMissing,
    ObservationInFuture,
    SourceStale,
}

/// Internal, owner-resolved input to the same deterministic assessment that
/// the verified writer must repeat. Not a publicly accepted assertion of trust.
pub struct AdmissibilityBasisV1 {
    pub candidate: Option<KnowledgeCandidateCommitV1>,
    pub assessment: Option<Result<ClaimAssessmentV1, CandidateFindingV1>>,
    pub current_schema_revision: Option<u64>,
    pub current_dictionary_revision: Option<u64>,
    pub decision: Option<RecordedCandidateExpertDecisionV1>,
    pub policy: Option<RecordedSourcePolicyV1>,
    pub observed_at_utc_seconds: Option<u64>,
    pub evaluated_at_utc_seconds: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KnowledgeAdmissibilityReportV1 {
    pub request: KnowledgeAdmissibilityRequestV1,
    pub candidate_revision: Option<u64>,
    pub decision_revision: Option<u64>,
    pub policy: Option<RecordedSourcePolicyV1>,
    pub assessment: Option<ClaimAssessmentV1>,
    pub observed_at_utc_seconds: Option<u64>,
    pub evaluated_at_utc_seconds: u64,
    pub findings: Vec<AdmissibilityFindingV1>,
}

impl KnowledgeAdmissibilityReportV1 {
    /// This is basis eligibility only. The verified writer still checks
    /// competing confirmed claims and exact current versions atomically.
    pub fn basis_eligible(&self) -> bool {
        self.findings.is_empty()
    }
}

pub fn assess_admissibility(
    request: &KnowledgeAdmissibilityRequestV1,
    basis: AdmissibilityBasisV1,
    tenant: &str,
) -> Result<KnowledgeAdmissibilityReportV1, Failure> {
    use AdmissibilityFindingV1 as Finding;
    request.validate(tenant)?;
    if basis.evaluated_at_utc_seconds == 0 {
        return Err(Failure::ReceiptInvalid);
    }
    let mut findings = Vec::new();
    let mut assessment = None;
    if let Some(candidate) = &basis.candidate {
        if candidate.validate(tenant).is_err()
            || candidate.claim.scope != request.scope
            || candidate.claim.claim_key != request.claim_key
        {
            return Err(Failure::ReceiptInvalid);
        }
        if candidate.revision != request.candidate_revision {
            findings.push(Finding::CandidateChanged);
        }
        if basis.current_schema_revision != Some(candidate.claim.schema_revision) {
            findings.push(Finding::SchemaChanged);
        }
        if basis.current_dictionary_revision != Some(candidate.dictionary_revision) {
            findings.push(Finding::DictionaryChanged);
        }
        match basis.assessment.ok_or(Failure::ReceiptInvalid)? {
            Ok(value) => {
                if value.status != ClaimAssessmentStatusV1::StructurallyValid {
                    findings.push(Finding::CandidateNeedsReview);
                }
                assessment = Some(value);
            }
            Err(finding) => findings.push(Finding::CandidateBasisInvalid { finding }),
        }
        if let Some(record) = &basis.decision {
            if record.decision.validate(tenant).is_err()
                || record.decision.scope != request.scope
                || record.decision.claim_key != request.claim_key
                || record.decision.candidate_revision != candidate.revision
                || record
                    .validate_for(&record.decision, &record.dispatch_key)
                    .is_err()
            {
                return Err(Failure::ReceiptInvalid);
            }
            if record.decision.decision_revision != request.decision_revision {
                findings.push(Finding::DecisionChanged);
            }
            if record.decision.conclusion != ExpertConclusionV1::Confirm {
                findings.push(Finding::ExpertDidNotConfirm);
            }
        } else {
            findings.push(Finding::DecisionNotFound);
        }
        if let Some(policy) = &basis.policy {
            policy.validate(tenant)?;
            let source_key = &candidate.claim.evidence.source.source_key;
            let source = match source_key.strip_prefix("authored:") {
                Some(key) => PolicySourceV1::Authored { key: key.into() },
                None => PolicySourceV1::Captured {
                    key: source_key.clone(),
                },
            };
            if policy.policy.scope != request.scope || policy.policy.source != source {
                return Err(Failure::ReceiptInvalid);
            }
            if policy.policy.status != SourcePolicyStatusV1::Enabled {
                findings.push(Finding::SourceWithdrawn);
            }
            if policy.policy.authority.trust_level == 0 {
                findings.push(Finding::SourceTrustUnassessed);
            }
            if let Some(finding) = source_freshness_finding(
                basis.observed_at_utc_seconds,
                basis.evaluated_at_utc_seconds,
                policy.policy.freshness_ttl_days,
            ) {
                findings.push(finding);
            }
        } else {
            findings.push(Finding::SourcePolicyNotFound);
        }
    } else {
        if basis.decision.is_some() || basis.policy.is_some() || basis.assessment.is_some() {
            return Err(Failure::ReceiptInvalid);
        }
        findings.push(Finding::CandidateNotFound);
    }
    Ok(KnowledgeAdmissibilityReportV1 {
        request: request.clone(),
        candidate_revision: basis.candidate.as_ref().map(|candidate| candidate.revision),
        decision_revision: basis
            .decision
            .as_ref()
            .map(|record| record.decision.decision_revision),
        policy: basis.policy,
        assessment,
        observed_at_utc_seconds: basis.observed_at_utc_seconds,
        evaluated_at_utc_seconds: basis.evaluated_at_utc_seconds,
        findings,
    })
}

fn source_freshness_finding(
    observed: Option<u64>,
    evaluated: u64,
    ttl_days: u32,
) -> Option<AdmissibilityFindingV1> {
    use AdmissibilityFindingV1 as Finding;
    match observed {
        None | Some(0) => Some(Finding::ObservationTimeMissing),
        Some(time) if time > evaluated => Some(Finding::ObservationInFuture),
        Some(time) if evaluated - time >= u64::from(ttl_days) * 86_400 => {
            Some(Finding::SourceStale)
        }
        _ => None,
    }
}

#[cfg(test)]
mod admissibility_tests {
    use super::*;

    #[test]
    fn freshness_is_based_on_observation_not_recording_time() {
        use AdmissibilityFindingV1 as F;
        assert_eq!(
            source_freshness_finding(None, 100, 1),
            Some(F::ObservationTimeMissing)
        );
        assert_eq!(
            source_freshness_finding(Some(101), 100, 1),
            Some(F::ObservationInFuture)
        );
        assert_eq!(source_freshness_finding(Some(1), 86_400, 1), None);
        assert_eq!(
            source_freshness_finding(Some(1), 86_401, 1),
            Some(F::SourceStale)
        );
        assert_eq!(source_freshness_finding(Some(1), 86_401, 2), None);
    }
}

pub struct AssessKnowledgeAdmissibility;

impl Operation for AssessKnowledgeAdmissibility {
    type Input = KnowledgeAdmissibilityRequestV1;
    type Output = KnowledgeAdmissibilityReportV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        crate::verified_support_contract::contract(
            "knowledge.admissibility.assess",
            "postgres_store",
            &[("input", "knowledge.admissibility_request")],
            ("output", "knowledge.admissibility_report"),
            Some("postgres.knowledge.admissibility.assess"),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum VerifiedKnowledgeChangeV1 {
    Confirm {
        candidate_revision: u64,
        decision_revision: u64,
        source_policy_revision: u64,
    },
    Revoke,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VerifiedKnowledgeCommitV1 {
    pub scope: KnowledgeScopeV1,
    pub claim_key: String,
    pub expected_revision: u64,
    pub revision: u64,
    pub change: VerifiedKnowledgeChangeV1,
    pub reason: String,
}

impl VerifiedKnowledgeCommitV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !self.scope.valid_for(tenant) {
            return Err(Failure::AdmissionDenied);
        }
        let valid_revision = |value| (1..=i64::MAX as u64).contains(&value);
        if !key_valid(&self.claim_key)
            || !valid_revision(self.revision)
            || self.expected_revision.checked_add(1) != Some(self.revision)
            || self.reason.trim().is_empty()
            || self.reason.len() > 4096
            || self.reason.trim() != self.reason
            || self.reason.chars().any(char::is_control)
        {
            return Err(Failure::InvalidInput);
        }
        match self.change {
            VerifiedKnowledgeChangeV1::Confirm {
                candidate_revision,
                decision_revision,
                source_policy_revision,
            } if valid_revision(candidate_revision)
                && valid_revision(decision_revision)
                && valid_revision(source_policy_revision) =>
            {
                Ok(())
            }
            VerifiedKnowledgeChangeV1::Revoke if self.expected_revision > 0 => Ok(()),
            _ => Err(Failure::InvalidInput),
        }
    }

    pub fn admission_request(&self) -> Option<KnowledgeAdmissibilityRequestV1> {
        match self.change {
            VerifiedKnowledgeChangeV1::Confirm {
                candidate_revision,
                decision_revision,
                ..
            } => Some(KnowledgeAdmissibilityRequestV1 {
                scope: self.scope.clone(),
                claim_key: self.claim_key.clone(),
                candidate_revision,
                decision_revision,
            }),
            VerifiedKnowledgeChangeV1::Revoke => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VerifiedKnowledgeBasisRefV1 {
    pub schema_key: String,
    pub schema_revision: u64,
    pub dictionary_revision: u64,
    pub source: PolicySourceV1,
    pub source_policy_revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VerifiedKnowledgeReceiptV1 {
    pub commit: VerifiedKnowledgeCommitV1,
    pub basis: Option<VerifiedKnowledgeBasisRefV1>,
    pub recorded_by: String,
    pub recorded_at_utc_seconds: u64,
    pub dispatch_key: String,
}

impl VerifiedKnowledgeReceiptV1 {
    pub fn validate_for(
        &self,
        request: &VerifiedKnowledgeCommitV1,
        dispatch_key: &str,
    ) -> Result<(), Failure> {
        let basis_valid = match (&request.change, &self.basis) {
            (
                VerifiedKnowledgeChangeV1::Confirm {
                    source_policy_revision,
                    ..
                },
                Some(basis),
            ) => {
                key_valid(&basis.schema_key)
                    && basis.schema_revision > 0
                    && basis.dictionary_revision > 0
                    && basis.source_policy_revision == *source_policy_revision
            }
            (VerifiedKnowledgeChangeV1::Revoke, None) => true,
            _ => false,
        };
        if &self.commit != request
            || !basis_valid
            || self.recorded_by.trim().is_empty()
            || self.recorded_by.len() > 256
            || self.recorded_at_utc_seconds == 0
            || self.dispatch_key != dispatch_key
            || self.dispatch_key.len() != 64
            || !self
                .dispatch_key
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(Failure::ReceiptInvalid);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum VerifiedKnowledgeFindingV1 {
    SourcePolicyChanged,
    CompetingKnowledge {
        claim_key: String,
        candidate_revision: u64,
        comparison: ClaimComparisonV1,
    },
    TooManyCompetingClaims,
}

pub const MAX_VERIFIED_COMPETITORS: usize = 64;

/// Private, owner-resolved competitor identity. An edition is revision
/// metadata, not a proof of disjoint fact applicability.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifiedCompetitor {
    pub edition: Option<Edition>,
    pub candidate: KnowledgeCandidateCommitV1,
    pub schema_matches: bool,
}

/// Competing committed claims are resolved by the durable owner, not caller
/// inputs. Different schema documents require explicit reconciliation.
pub fn assess_verified_competitors(
    schema: &KnowledgeSchemaV1,
    candidate: &KnowledgeCandidateCommitV1,
    edition: Option<&Edition>,
    competitors: &[VerifiedCompetitor],
    tenant: &str,
) -> Result<Vec<VerifiedKnowledgeFindingV1>, Failure> {
    if competitors.len() > MAX_VERIFIED_COMPETITORS {
        return Ok(vec![VerifiedKnowledgeFindingV1::TooManyCompetingClaims]);
    }
    let mut findings = Vec::new();
    let mut identities = std::collections::BTreeSet::new();
    for row in competitors {
        let other = &row.candidate;
        if other.validate(tenant).is_err()
            || other.claim.scope != candidate.claim.scope
            || (other.claim.claim_key == candidate.claim.claim_key
                && row.edition.as_ref() == edition)
            || other.claim.subject != candidate.claim.subject
            || other.claim.predicate_key != candidate.claim.predicate_key
            || row.edition.as_ref().is_some_and(|e| e.validate().is_err())
            || !identities.insert((
                other.claim.claim_key.as_str(),
                row.edition.as_ref().and_then(|e| e.market.as_deref()),
                row.edition.as_ref().and_then(|e| e.language.as_deref()),
            ))
        {
            return Err(Failure::ReceiptInvalid);
        }
        let comparison = if !row.schema_matches
            || other.claim.schema_key != candidate.claim.schema_key
            || other.claim.schema_revision != candidate.claim.schema_revision
        {
            ClaimComparisonV1::NeedsReview
        } else {
            compare_distinct_assessed_claims(
                schema,
                &candidate.claim,
                ClaimAssessmentStatusV1::StructurallyValid,
                &other.claim,
                ClaimAssessmentStatusV1::StructurallyValid,
            )
        };
        if matches!(
            comparison,
            ClaimComparisonV1::SingleValueConflict
                | ClaimComparisonV1::NeedsReview
                | ClaimComparisonV1::InvalidInput
        ) {
            findings.push(VerifiedKnowledgeFindingV1::CompetingKnowledge {
                claim_key: other.claim.claim_key.clone(),
                candidate_revision: other.revision,
                comparison,
            });
        }
    }
    Ok(findings)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum VerifiedKnowledgeCommitResultV1 {
    Committed {
        receipt: VerifiedKnowledgeReceiptV1,
    },
    Held {
        report: KnowledgeAdmissibilityReportV1,
        findings: Vec<VerifiedKnowledgeFindingV1>,
    },
}

pub struct CommitVerifiedKnowledge;

impl Operation for CommitVerifiedKnowledge {
    type Input = VerifiedKnowledgeCommitV1;
    type Output = VerifiedKnowledgeCommitResultV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        crate::verified_support_contract::contract(
            "knowledge.verified.commit",
            "postgres_store",
            &[("input", "knowledge.verified_commit")],
            ("output", "knowledge.verified_commit_result"),
            Some("postgres.knowledge.verified.commit"),
        )
    }
}
