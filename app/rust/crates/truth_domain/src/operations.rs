//! Strict, independently composable **pure** Truth decisions (TR-01/02/03/04b/05/06).
//!
//! Existing permissive V1 DTOs remain untouched for historical replay. This
//! owner-issued v1 boundary rejects unknown fields at every nesting level;
//! source access, PostgreSQL Truth writes, HITL and Temporal admission are
//! explicitly outside these deterministic operations.

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;

use operation_protocol::{
    ArtifactSchema, Operation, OperationContract, OperationId, OperationOwnerId, OperationRef,
    TypedPort,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::truth_candidates::{validate_truth_candidate, TruthCandidateRuntime, TruthParamValue};
use crate::{completeness, contradictions};

pub const TRUTH_PURE_OWNER: &str = "truth_domain";

/// Strict owner boundary. A future adapter may check these DTOs as single
/// Temporal DAG nodes; registration here alone grants no execution capability.
pub trait PureTruthOperation: Operation<Failure = Infallible> {
    fn evaluate(input: &Self::Input) -> Self::Output;
}

fn pure_contract(id: &str, input_type: &str, output_type: &str) -> OperationContract {
    OperationContract::pure_single_port(
        OperationRef {
            id: OperationId::from(id),
            revision: 1,
        },
        OperationOwnerId::from(TRUTH_PURE_OWNER),
        ArtifactSchema {
            id: input_type.into(),
            revision: 1,
        },
        ArtifactSchema {
            id: output_type.into(),
            revision: 1,
        },
    )
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompletenessInputV1 {
    pub section_id: String,
    pub raw_text: String,
    pub source_numeric_tokens: Vec<String>,
    pub extracted_numeric_tokens: Vec<String>,
    pub extracted_rule_keys: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MissingElementV1 {
    pub loss_type: String,
    pub raw_fragment: String,
    pub reason: String,
    pub action: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompletenessOutputV1 {
    pub completeness_score: f32,
    pub missing_elements: Vec<MissingElementV1>,
    pub needs_hitl: bool,
    pub hitl_reason: Option<String>,
}

/// TR-02: completeness is a pure *assessment*, not a Truth revision update.
pub struct JudgeCompletenessV1;

impl Operation for JudgeCompletenessV1 {
    type Input = CompletenessInputV1;
    type Output = CompletenessOutputV1;
    type Failure = Infallible;

    fn contract() -> OperationContract {
        pure_contract(
            "truth.judge_completeness",
            "truth.completeness_input",
            "truth.completeness_output",
        )
    }
}

impl PureTruthOperation for JudgeCompletenessV1 {
    fn evaluate(input: &Self::Input) -> Self::Output {
        let assessed = completeness::execute(&completeness::CompletenessJudgeInput {
            section_id: input.section_id.clone(),
            raw_text: input.raw_text.clone(),
            source_numeric_tokens: input.source_numeric_tokens.clone(),
            extracted_numeric_tokens: input.extracted_numeric_tokens.clone(),
            extracted_rule_keys: input.extracted_rule_keys.clone(),
        });
        CompletenessOutputV1 {
            completeness_score: assessed.completeness_score,
            missing_elements: assessed
                .missing_elements
                .into_iter()
                .map(|missing| MissingElementV1 {
                    loss_type: missing.loss_type,
                    raw_fragment: missing.raw_fragment,
                    reason: missing.reason,
                    action: missing.action,
                })
                .collect(),
            needs_hitl: assessed.needs_hitl,
            hitl_reason: assessed.hitl_reason,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FactAssertionV1 {
    pub subject_key: String,
    pub predicate_key: String,
    pub value_normalized: String,
    pub source_key: Option<String>,
    pub confidence: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContradictionInputV1 {
    pub run_id: String,
    pub facts: Vec<FactAssertionV1>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConflictCaseV1 {
    pub subject_key: String,
    pub predicate_key: String,
    pub value_left: String,
    pub value_right: String,
    pub source_left: Option<String>,
    pub source_right: Option<String>,
    pub confidence_left: f32,
    pub confidence_right: f32,
    pub severity: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContradictionOutputV1 {
    pub is_blocked: bool,
    pub conflict_count: usize,
    pub conflicts: Vec<ConflictCaseV1>,
    pub needs_hitl: bool,
    pub hitl_reason: Option<String>,
    pub decision: String,
}

/// TR-03: read-only contradiction classification, no publish veto write.
pub struct DetectContradictionsV1;

impl Operation for DetectContradictionsV1 {
    type Input = ContradictionInputV1;
    type Output = ContradictionOutputV1;
    type Failure = Infallible;

    fn contract() -> OperationContract {
        pure_contract(
            "truth.detect_contradictions",
            "truth.contradiction_input",
            "truth.contradiction_output",
        )
    }
}

impl PureTruthOperation for DetectContradictionsV1 {
    fn evaluate(input: &Self::Input) -> Self::Output {
        let assessed = contradictions::execute(&contradictions::ContradictionGateInput {
            run_id: input.run_id.clone(),
            facts: input
                .facts
                .iter()
                .map(|fact| contradictions::FactAssertion {
                    subject_key: fact.subject_key.clone(),
                    predicate_key: fact.predicate_key.clone(),
                    value_normalized: fact.value_normalized.clone(),
                    source_key: fact.source_key.clone(),
                    confidence: fact.confidence,
                })
                .collect(),
        });
        ContradictionOutputV1 {
            is_blocked: assessed.is_blocked,
            conflict_count: assessed.conflict_count,
            conflicts: assessed
                .conflicts
                .into_iter()
                .map(|case| ConflictCaseV1 {
                    subject_key: case.subject_key,
                    predicate_key: case.predicate_key,
                    value_left: case.value_left,
                    value_right: case.value_right,
                    source_left: case.source_left,
                    source_right: case.source_right,
                    confidence_left: case.confidence_left,
                    confidence_right: case.confidence_right,
                    severity: case.severity,
                    reason: case.reason,
                })
                .collect(),
            needs_hitl: assessed.needs_hitl,
            hitl_reason: assessed.hitl_reason,
            decision: assessed.decision,
        }
    }
}

/// TR-05 checks a candidate against caller-supplied text, not source authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CandidateRoleV1 {
    DocumentRequired,
    EligibilityRule,
    FeeItem,
    TimelineItem,
    WhereToApply,
    AppointmentRule,
    FormRequired,
    Step,
}

impl CandidateRoleV1 {
    fn as_str(self) -> &'static str {
        match self {
            Self::DocumentRequired => "DOCUMENT_REQUIRED",
            Self::EligibilityRule => "ELIGIBILITY_RULE",
            Self::FeeItem => "FEE_ITEM",
            Self::TimelineItem => "TIMELINE_ITEM",
            Self::WhereToApply => "WHERE_TO_APPLY",
            Self::AppointmentRule => "APPOINTMENT_RULE",
            Self::FormRequired => "FORM_REQUIRED",
            Self::Step => "STEP",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TruthCandidateV1 {
    pub rule_candidate_id: String,
    pub context_key: String,
    pub role: CandidateRoleV1,
    pub concept_canonical_key: String,
    pub raw_mention: String,
    pub params: BTreeMap<String, TruthParamValue>,
    pub scope: BTreeMap<String, TruthParamValue>,
    pub unresolved_applicability: bool,
    pub severity: String,
    pub derivation_type: String,
    pub confidence: f64,
    pub evidence_section_id: i64,
    pub evidence_quote: String,
    pub span_start: usize,
    pub span_end: usize,
    pub source_key: String,
    pub source_tier: String,
    pub source_snapshot_hash: String,
    pub is_numeric: bool,
    pub is_range: bool,
    pub is_incomplete: bool,
    pub uncertainty_flags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CandidateValidationInputV1 {
    pub candidate: TruthCandidateV1,
    pub raw_text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CandidateValidationStatusV1 {
    Structured,
    NeedsHitl,
    Rejected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CandidateEvidenceBasisV1 {
    CallerSupplied,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CandidateIssueSeverityV1 {
    Error,
    Warning,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CandidateValidationIssueV1 {
    pub code: String,
    pub severity: CandidateIssueSeverityV1,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CandidateValidationOutputV1 {
    pub rule_candidate_id: String,
    pub status: CandidateValidationStatusV1,
    pub evidence_basis: CandidateEvidenceBasisV1,
    pub issues: Vec<CandidateValidationIssueV1>,
}

pub struct ValidateTruthCandidateV1;

impl Operation for ValidateTruthCandidateV1 {
    type Input = CandidateValidationInputV1;
    type Output = CandidateValidationOutputV1;
    type Failure = Infallible;

    fn contract() -> OperationContract {
        pure_contract(
            "truth.candidate.validate",
            "truth.candidate_validation_input",
            "truth.candidate_validation_output",
        )
    }
}

impl PureTruthOperation for ValidateTruthCandidateV1 {
    fn evaluate(input: &Self::Input) -> Self::Output {
        let c = &input.candidate;
        let runtime = TruthCandidateRuntime {
            rule_candidate_id: c.rule_candidate_id.clone(),
            context_key: c.context_key.clone(),
            role: c.role.as_str().to_owned(),
            concept_canonical_key: c.concept_canonical_key.clone(),
            raw_mention: c.raw_mention.clone(),
            params: TruthParamValue::Object(c.params.clone()),
            scope: TruthParamValue::Object(c.scope.clone()),
            unresolved_applicability: c.unresolved_applicability,
            severity: c.severity.clone(),
            derivation_type: c.derivation_type.clone(),
            confidence: c.confidence,
            evidence_section_id: c.evidence_section_id,
            evidence_quote: c.evidence_quote.clone(),
            span_start: c.span_start,
            span_end: c.span_end,
            source_key: c.source_key.clone(),
            source_tier: c.source_tier.clone(),
            source_snapshot_hash: c.source_snapshot_hash.clone(),
            is_numeric: c.is_numeric,
            is_range: c.is_range,
            is_incomplete: c.is_incomplete,
            uncertainty_flags: c.uncertainty_flags.clone(),
        };
        let result = validate_truth_candidate(&runtime, &input.raw_text);
        let mut status = match result.epistemic_status.as_str() {
            "structured" => CandidateValidationStatusV1::Structured,
            "needs_hitl" => CandidateValidationStatusV1::NeedsHitl,
            _ => CandidateValidationStatusV1::Rejected,
        };
        let mut issues: Vec<_> = result
            .issues
            .into_iter()
            .map(|issue| CandidateValidationIssueV1 {
                code: issue.code,
                severity: if issue.severity == "warning" {
                    CandidateIssueSeverityV1::Warning
                } else {
                    CandidateIssueSeverityV1::Error
                },
                message: issue.message,
            })
            .collect();
        if c.rule_candidate_id.trim().is_empty()
            || c.source_key.trim().is_empty()
            || c.context_key.trim().is_empty()
            || !runtime.params.decimals_are_finite()
            || !runtime.scope.decimals_are_finite()
        {
            status = CandidateValidationStatusV1::Rejected;
            issues.push(CandidateValidationIssueV1 {
                code: "invalid_candidate_identity_or_numeric_value".into(),
                severity: CandidateIssueSeverityV1::Error,
                message: "candidate requires explicit identity and finite typed parameters".into(),
            });
        }
        CandidateValidationOutputV1 {
            rule_candidate_id: c.rule_candidate_id.clone(),
            status,
            evidence_basis: CandidateEvidenceBasisV1::CallerSupplied,
            issues,
        }
    }
}

/// TR-01 converts already extracted semantic proposals into candidate triples.
/// Neither an exact quote nor a supplied snapshot reference attests authority.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum FactApplicabilityV1 {
    Global,
    Scoped {
        dimensions: BTreeMap<String, String>,
    },
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FactSourceV1 {
    pub source_key: String,
    pub snapshot_ref: String,
    pub section_id: String,
}

pub const MAX_SOURCE_KEY_BYTES: usize = 4096;
pub const MAX_SOURCE_FRAGMENT_KEY_BYTES: usize = 512;

pub(crate) fn source_key_valid(value: &str) -> bool {
    source_identity_component_valid(value, MAX_SOURCE_KEY_BYTES)
}

pub(crate) fn source_identity_component_valid(value: &str, limit: usize) -> bool {
    !value.is_empty()
        && value.len() <= limit
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

impl FactSourceV1 {
    pub fn reference_valid(&self) -> bool {
        source_key_valid(&self.source_key)
            && source_identity_component_valid(&self.snapshot_ref, MAX_SOURCE_FRAGMENT_KEY_BYTES)
            && source_identity_component_valid(&self.section_id, MAX_SOURCE_FRAGMENT_KEY_BYTES)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExtractedFactV1 {
    pub candidate_id: String,
    pub subject_key: String,
    pub predicate_key: String,
    pub object: TruthParamValue,
    pub applicability: FactApplicabilityV1,
    pub evidence_quote: String,
    pub span_start: usize,
    pub span_end: usize,
    pub uncertainty_flags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BuildFactAssertionsInputV1 {
    pub source: FactSourceV1,
    pub raw_text: String,
    pub facts: Vec<ExtractedFactV1>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FactBuildRejectionV1 {
    InvalidSourceIdentity,
    InvalidFactIdentity,
    DuplicateCandidateId,
    InvalidObject,
    InvalidApplicability,
    InvalidEvidenceSpan,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RejectedFactV1 {
    pub candidate_id: String,
    pub reason: FactBuildRejectionV1,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BuildFactAssertionsOutputV1 {
    pub source: FactSourceV1,
    pub raw_text: String,
    pub source_identity_present: bool,
    pub evidence_basis: CandidateEvidenceBasisV1,
    /// Exact-evidence candidates only; not verified facts or semantic entailment.
    pub assertions: Vec<ExtractedFactV1>,
    pub rejected: Vec<RejectedFactV1>,
}

pub struct BuildFactAssertionsV1;

impl Operation for BuildFactAssertionsV1 {
    type Input = BuildFactAssertionsInputV1;
    type Output = BuildFactAssertionsOutputV1;
    type Failure = Infallible;

    fn contract() -> OperationContract {
        pure_contract(
            "truth.triples.build",
            "truth.extraction_evidence",
            "truth.assertion_set",
        )
    }
}

impl PureTruthOperation for BuildFactAssertionsV1 {
    fn evaluate(input: &Self::Input) -> Self::Output {
        let source_identity_present = fact_source_identity_present(&input.source);
        let mut by_id = BTreeMap::<&str, Vec<&ExtractedFactV1>>::new();
        for fact in &input.facts {
            by_id.entry(&fact.candidate_id).or_default().push(fact);
        }
        let mut assertions = Vec::new();
        let mut rejected = Vec::new();
        // Ordered by candidate identity; duplicated IDs are never arbitrarily
        // resolved by input order. Unknown applicability is retained, not globalized.
        for (candidate_id, facts) in by_id {
            let fact = facts[0];
            let reason = if !source_identity_present {
                Some(FactBuildRejectionV1::InvalidSourceIdentity)
            } else if facts.len() != 1 {
                Some(FactBuildRejectionV1::DuplicateCandidateId)
            } else {
                fact_rejection(&input.source, &input.raw_text, fact)
            };
            if let Some(reason) = reason {
                rejected.push(RejectedFactV1 {
                    candidate_id: candidate_id.to_owned(),
                    reason,
                });
            } else {
                assertions.push(fact.clone());
            }
        }
        BuildFactAssertionsOutputV1 {
            source: input.source.clone(),
            raw_text: input.raw_text.clone(),
            source_identity_present,
            evidence_basis: CandidateEvidenceBasisV1::CallerSupplied,
            assertions,
            rejected,
        }
    }
}

fn nonblank(value: &str) -> bool {
    !value.trim().is_empty()
}

fn fact_source_identity_present(source: &FactSourceV1) -> bool {
    nonblank(&source.source_key) && nonblank(&source.snapshot_ref) && nonblank(&source.section_id)
}

fn fact_rejection(
    source: &FactSourceV1,
    raw_text: &str,
    fact: &ExtractedFactV1,
) -> Option<FactBuildRejectionV1> {
    let invalid_scope = match &fact.applicability {
        FactApplicabilityV1::Scoped { dimensions } => {
            dimensions.is_empty()
                || dimensions
                    .iter()
                    .any(|(key, value)| !nonblank(key) || !nonblank(value))
        }
        _ => false,
    };
    let invalid_object = !fact.object.decimals_are_finite()
        || match &fact.object {
            TruthParamValue::Null => true,
            TruthParamValue::Text(value) => !nonblank(value),
            TruthParamValue::List(values) => values.is_empty(),
            TruthParamValue::Object(values) => values.is_empty(),
            _ => false,
        };
    if !fact_source_identity_present(source) {
        Some(FactBuildRejectionV1::InvalidSourceIdentity)
    } else if !nonblank(&fact.candidate_id)
        || !nonblank(&fact.subject_key)
        || !nonblank(&fact.predicate_key)
    {
        Some(FactBuildRejectionV1::InvalidFactIdentity)
    } else if invalid_object {
        Some(FactBuildRejectionV1::InvalidObject)
    } else if invalid_scope {
        Some(FactBuildRejectionV1::InvalidApplicability)
    } else if !nonblank(&fact.evidence_quote)
        || raw_text.get(fact.span_start..fact.span_end) != Some(fact.evidence_quote.as_str())
    {
        Some(FactBuildRejectionV1::InvalidEvidenceSpan)
    } else {
        None
    }
}

/// TR-04b handles a pair of explicit candidate assertions, not a trusted
/// registry-backed adjudication. Recheck the evidence rather than trusting
/// a caller-supplied "validated" or "verified" flag.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FactConflictCandidateV1 {
    pub source: FactSourceV1,
    pub raw_text: String,
    pub fact: ExtractedFactV1,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResolveFactConflictInputV1 {
    pub left: FactConflictCandidateV1,
    pub right: FactConflictCandidateV1,
    /// Caller-supplied policy: dimensions whose distinct values are mutually
    /// exclusive. Different labels alone do not prove disjoint applicability.
    pub single_value_dimensions: BTreeSet<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FactConflictDispositionV1 {
    InvalidInput,
    DifferentIdentity,
    SameTypedValue,
    DistinctApplicabilityUnderSuppliedPolicy,
    NeedsReview,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FactConflictReasonV1 {
    InvalidCandidate,
    InvalidScopePolicy,
    InconsistentSectionEvidence,
    DifferentSubjectOrPredicate,
    DuplicateCandidateIdentity,
    UncertainEvidenceOrApplicability,
    MutuallyExclusiveDimension,
    ExactTypedValueMatch,
    DifferentValues,
    ScopeDisjointnessNotEstablished,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResolveFactConflictOutputV1 {
    pub left_candidate_id: String,
    pub right_candidate_id: String,
    pub left_source: FactSourceV1,
    pub right_source: FactSourceV1,
    pub evidence_basis: CandidateEvidenceBasisV1,
    pub disposition: FactConflictDispositionV1,
    pub reason: FactConflictReasonV1,
    pub left_rejection: Option<FactBuildRejectionV1>,
    pub right_rejection: Option<FactBuildRejectionV1>,
    pub exclusive_dimension: Option<String>,
}

pub struct ResolveFactConflictV1;

impl Operation for ResolveFactConflictV1 {
    type Input = ResolveFactConflictInputV1;
    type Output = ResolveFactConflictOutputV1;
    type Failure = Infallible;

    fn contract() -> OperationContract {
        pure_contract(
            "truth.conflicts.resolve",
            "truth.conflict_resolution_input",
            "truth.conflict_resolution",
        )
    }
}

impl PureTruthOperation for ResolveFactConflictV1 {
    fn evaluate(input: &Self::Input) -> Self::Output {
        use FactConflictDispositionV1 as Disposition;
        use FactConflictReasonV1 as Reason;

        let left = &input.left;
        let right = &input.right;
        let left_rejection = fact_rejection(&left.source, &left.raw_text, &left.fact);
        let right_rejection = fact_rejection(&right.source, &right.raw_text, &right.fact);
        let a = &left.fact;
        let b = &right.fact;
        let mut exclusive_dimension = None;
        let (disposition, reason) = if left_rejection.is_some() || right_rejection.is_some() {
            (Disposition::InvalidInput, Reason::InvalidCandidate)
        } else if input
            .single_value_dimensions
            .iter()
            .any(|dimension| !nonblank(dimension))
        {
            (Disposition::InvalidInput, Reason::InvalidScopePolicy)
        } else if left.source == right.source && left.raw_text != right.raw_text {
            (
                Disposition::InvalidInput,
                Reason::InconsistentSectionEvidence,
            )
        } else if left.source == right.source && a.candidate_id == b.candidate_id {
            (Disposition::NeedsReview, Reason::DuplicateCandidateIdentity)
        } else if a.subject_key != b.subject_key || a.predicate_key != b.predicate_key {
            (
                Disposition::DifferentIdentity,
                Reason::DifferentSubjectOrPredicate,
            )
        } else if !a.uncertainty_flags.is_empty()
            || !b.uncertainty_flags.is_empty()
            || matches!(&a.applicability, FactApplicabilityV1::Unknown)
            || matches!(&b.applicability, FactApplicabilityV1::Unknown)
        {
            (
                Disposition::NeedsReview,
                Reason::UncertainEvidenceOrApplicability,
            )
        } else {
            if let (
                FactApplicabilityV1::Scoped { dimensions: a },
                FactApplicabilityV1::Scoped { dimensions: b },
            ) = (&a.applicability, &b.applicability)
            {
                exclusive_dimension = input
                    .single_value_dimensions
                    .iter()
                    .find(|key| match (a.get(*key), b.get(*key)) {
                        (Some(a), Some(b)) => a != b,
                        _ => false,
                    })
                    .cloned();
            }
            if exclusive_dimension.is_some() {
                (
                    Disposition::DistinctApplicabilityUnderSuppliedPolicy,
                    Reason::MutuallyExclusiveDimension,
                )
            } else if a.object.exact_conflict_signature() == b.object.exact_conflict_signature() {
                // Equality is not independent corroboration or source authority.
                (Disposition::SameTypedValue, Reason::ExactTypedValueMatch)
            } else if a.applicability == b.applicability
                || matches!(&a.applicability, FactApplicabilityV1::Global)
                || matches!(&b.applicability, FactApplicabilityV1::Global)
            {
                (Disposition::NeedsReview, Reason::DifferentValues)
            } else {
                (
                    Disposition::NeedsReview,
                    Reason::ScopeDisjointnessNotEstablished,
                )
            }
        };
        ResolveFactConflictOutputV1 {
            left_candidate_id: a.candidate_id.clone(),
            right_candidate_id: b.candidate_id.clone(),
            left_source: left.source.clone(),
            right_source: right.source.clone(),
            evidence_basis: CandidateEvidenceBasisV1::CallerSupplied,
            disposition,
            reason,
            left_rejection,
            right_rejection,
            exclusive_dimension,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FactAuthorityClassV1 {
    PrimaryAuthority,
    DelegatedAuthority,
    OfficialPublisher,
    Editorial,
    Agency,
    Forum,
    Unknown,
}

impl FactAuthorityClassV1 {
    fn as_str(self) -> &'static str {
        match self {
            Self::PrimaryAuthority => "primary_authority",
            Self::DelegatedAuthority => "delegated_authority",
            Self::OfficialPublisher => "official_publisher",
            Self::Editorial => "editorial",
            Self::Agency => "agency",
            Self::Forum => "forum",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FactSourcePolicyV1 {
    pub authority_class: FactAuthorityClassV1,
    pub trust_level: u8,
    pub independence_group_key: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FactFreshnessV1 {
    Fresh,
    Stale,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FactCompletenessV1 {
    Complete,
    Incomplete,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FactAdjudicationCandidateV1 {
    pub candidate: FactConflictCandidateV1,
    pub freshness: FactFreshnessV1,
    pub completeness: FactCompletenessV1,
}

/// One semantic identity with a single explicit applicability. The policy
/// snapshot and freshness/completeness claims remain caller-supplied.
/// No caller may ask for an authoritative single-source override.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AdjudicateFactsInputV1 {
    pub candidates: Vec<FactAdjudicationCandidateV1>,
    pub source_policy: BTreeMap<String, FactSourcePolicyV1>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FactAdjudicationStatusV1 {
    ConditionalSupport,
    NeedsReview,
    Rejected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FactAdjudicationIssueV1 {
    NoCandidates,
    DuplicateCandidateIdentity,
    InvalidEvidence,
    InconsistentSectionEvidence,
    MixedIdentityOrApplicability,
    InvalidSourcePolicy,
    RejectedAssertionSet,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FactAdjudicationDecisionV1 {
    pub candidate_id: String,
    pub status: FactAdjudicationStatusV1,
    pub rejection: Option<FactBuildRejectionV1>,
    pub policy_reason: Option<String>,
}

/// A policy preview is not a trusted adjudication receipt. The output
/// intentionally has a different artifact type from a future PG write input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AdjudicateFactsOutputV1 {
    pub status: FactAdjudicationStatusV1,
    pub evidence_basis: CandidateEvidenceBasisV1,
    pub group_issue: Option<FactAdjudicationIssueV1>,
    pub contradiction_count: usize,
    pub decisions: Vec<FactAdjudicationDecisionV1>,
}

/// Source policy and additional evidence remain external and explicitly
/// conditional. They cannot grant authority or replace the produced set.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FactAdjudicationContextV1 {
    pub assertion_freshness: FactFreshnessV1,
    pub assertion_completeness: FactCompletenessV1,
    pub additional_candidates: Vec<FactAdjudicationCandidateV1>,
    pub source_policy: BTreeMap<String, FactSourcePolicyV1>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AdjudicateFactsPortsV1 {
    pub assertions: BuildFactAssertionsOutputV1,
    pub context: FactAdjudicationContextV1,
}

/// Keep the assertion set and the externally supplied policy context distinct.
///
/// ```compile_fail,E0308
/// use operation_protocol::TypedPort;
/// use truth_domain::operations::{AdjudicateFactsV1, BuildFactAssertionsOutputV1};
/// let _: TypedPort<BuildFactAssertionsOutputV1> = AdjudicateFactsV1::CONTEXT;
/// ```
pub struct AdjudicateFactsV1;

impl AdjudicateFactsV1 {
    pub const ASSERTIONS: TypedPort<BuildFactAssertionsOutputV1> =
        TypedPort::new("assertions", "truth.assertion_set", 1);
    pub const CONTEXT: TypedPort<FactAdjudicationContextV1> =
        TypedPort::new("context", "truth.adjudication_context", 1);
    pub const OUTPUT: TypedPort<<Self as Operation>::Output> =
        TypedPort::new("output", "truth.adjudication_preview", 1);
}

impl Operation for AdjudicateFactsV1 {
    type Input = AdjudicateFactsPortsV1;
    type Output = AdjudicateFactsOutputV1;
    type Failure = Infallible;

    fn contract() -> OperationContract {
        OperationContract {
            reference: OperationRef {
                id: "truth.adjudicate".into(),
                revision: 1,
            },
            owner: TRUTH_PURE_OWNER.into(),
            inputs: BTreeMap::from([Self::ASSERTIONS.declaration(), Self::CONTEXT.declaration()]),
            outputs: BTreeMap::from([Self::OUTPUT.declaration()]),
            invalidates: BTreeSet::new(),
            effects: BTreeSet::new(),
            idempotency: operation_protocol::IdempotencyPolicy::Pure,
        }
    }
}

impl PureTruthOperation for AdjudicateFactsV1 {
    fn evaluate(input: &Self::Input) -> Self::Output {
        let assertions = &input.assertions;
        let context = &input.context;
        let mut candidates = assertions
            .assertions
            .iter()
            .map(|fact| FactAdjudicationCandidateV1 {
                candidate: FactConflictCandidateV1 {
                    source: assertions.source.clone(),
                    raw_text: assertions.raw_text.clone(),
                    fact: fact.clone(),
                },
                freshness: context.assertion_freshness,
                completeness: context.assertion_completeness,
            })
            .collect::<Vec<_>>();
        candidates.extend(context.additional_candidates.iter().cloned());
        let mut result = evaluate_adjudication(&AdjudicateFactsInputV1 {
            candidates,
            source_policy: context.source_policy.clone(),
        });
        // Never allow omitted/rejected primary evidence to disappear when
        // corroborating inputs happen to support another claim.
        if !assertions.source_identity_present
            || !fact_source_identity_present(&assertions.source)
            || assertions.assertions.is_empty()
            || !assertions.rejected.is_empty()
        {
            result.status = FactAdjudicationStatusV1::Rejected;
            result.group_issue = Some(FactAdjudicationIssueV1::RejectedAssertionSet);
            for decision in &mut result.decisions {
                decision.status = FactAdjudicationStatusV1::Rejected;
                decision.policy_reason = None;
            }
            result
                .decisions
                .extend(
                    assertions
                        .rejected
                        .iter()
                        .map(|fact| FactAdjudicationDecisionV1 {
                            candidate_id: fact.candidate_id.clone(),
                            status: FactAdjudicationStatusV1::Rejected,
                            rejection: Some(fact.reason),
                            policy_reason: None,
                        }),
                );
            result.decisions.sort_by_key(|decision| {
                (
                    decision.candidate_id.clone(),
                    decision.rejection.map(|reason| reason as u8),
                )
            });
        }
        result
    }
}

fn evaluate_adjudication(input: &AdjudicateFactsInputV1) -> AdjudicateFactsOutputV1 {
    use crate::truth_candidates::TruthStructuredCandidate;
    use crate::truth_governance::{
        adjudicate_truth_candidates_with_governance, SourceGovernanceRecord,
    };
    use FactAdjudicationIssueV1 as Issue;
    use FactAdjudicationStatusV1 as Status;

    let mut candidates: Vec<_> = input.candidates.iter().collect();
    candidates.sort_by(|a, b| {
        a.candidate
            .fact
            .candidate_id
            .cmp(&b.candidate.fact.candidate_id)
    });
    let mut sections = BTreeMap::new();
    let mut ids = BTreeSet::new();
    let mut duplicate = false;
    let mut inconsistent = false;
    let mut invalid_evidence = false;
    let mut rejections = Vec::new();
    for entry in &candidates {
        let candidate = &entry.candidate;
        duplicate |= !ids.insert(candidate.fact.candidate_id.as_str());
        let identity = (
            candidate.source.source_key.as_str(),
            candidate.source.snapshot_ref.as_str(),
            candidate.source.section_id.as_str(),
        );
        if let Some(text) = sections.insert(identity, candidate.raw_text.as_str()) {
            inconsistent |= text != candidate.raw_text;
        }
        let rejection = fact_rejection(&candidate.source, &candidate.raw_text, &candidate.fact);
        invalid_evidence |= rejection.is_some();
        rejections.push(rejection);
    }
    let mixed_identity = candidates.first().is_some_and(|first| {
        let first = &first.candidate.fact;
        candidates.iter().any(|entry| {
            let fact = &entry.candidate.fact;
            fact.subject_key != first.subject_key
                || fact.predicate_key != first.predicate_key
                || fact.applicability != first.applicability
        })
    });
    let invalid_policy = input.source_policy.iter().any(|(key, policy)| {
        !nonblank(key)
            || policy.trust_level > 5
            || policy
                .independence_group_key
                .as_deref()
                .is_some_and(|group| !nonblank(group))
    });
    let group_issue = if candidates.is_empty() {
        Some(Issue::NoCandidates)
    } else if duplicate {
        Some(Issue::DuplicateCandidateIdentity)
    } else if inconsistent {
        Some(Issue::InconsistentSectionEvidence)
    } else if invalid_evidence {
        Some(Issue::InvalidEvidence)
    } else if mixed_identity {
        Some(Issue::MixedIdentityOrApplicability)
    } else if invalid_policy {
        Some(Issue::InvalidSourcePolicy)
    } else {
        None
    };
    if let Some(issue) = group_issue {
        let status = match issue {
            Issue::MixedIdentityOrApplicability => Status::NeedsReview,
            _ => Status::Rejected,
        };
        let mut decisions = candidates
            .iter()
            .zip(rejections)
            .map(|(entry, rejection)| FactAdjudicationDecisionV1 {
                candidate_id: entry.candidate.fact.candidate_id.clone(),
                status,
                rejection,
                policy_reason: None,
            })
            .collect::<Vec<_>>();
        // Duplicate IDs are rejected as a group; order must not select a
        // different rejection for otherwise equal identities.
        decisions.sort_by_key(|decision| {
            (
                decision.candidate_id.clone(),
                decision.rejection.map(|reason| reason as u8),
            )
        });
        return AdjudicateFactsOutputV1 {
            status,
            evidence_basis: CandidateEvidenceBasisV1::CallerSupplied,
            group_issue: Some(issue),
            contradiction_count: 0,
            decisions,
        };
    }

    let registry = input
        .source_policy
        .iter()
        .map(|(key, policy)| {
            (
                key.clone(),
                SourceGovernanceRecord {
                    authority_class: policy.authority_class.as_str().to_string(),
                    trust_level: i64::from(policy.trust_level),
                    independence_group_key: policy
                        .independence_group_key
                        .clone()
                        .unwrap_or_default(),
                    // A preview never accepts an override grant from its caller.
                    ..SourceGovernanceRecord::default()
                },
            )
        })
        .collect::<BTreeMap<_, _>>();
    // Adapt only the fields used by the existing deterministic policy.
    // No made-up confidence, provider tier or verified source status.
    let structured = candidates
        .iter()
        .map(|entry| {
            let candidate = &entry.candidate;
            let fact = &candidate.fact;
            let unresolved = !fact.uncertainty_flags.is_empty()
                || matches!(&fact.applicability, FactApplicabilityV1::Unknown);
            TruthStructuredCandidate {
                rule_candidate_id: fact.candidate_id.clone(),
                role: fact.subject_key.clone(),
                concept_canonical_key: fact.predicate_key.clone(),
                params: fact.object.clone(),
                source_key: candidate.source.source_key.clone(),
                evidence_quote: fact.evidence_quote.clone(),
                freshness_class: match entry.freshness {
                    FactFreshnessV1::Fresh => "fresh",
                    FactFreshnessV1::Stale => "stale",
                    FactFreshnessV1::Unknown => "unknown",
                }
                .to_string(),
                completeness_class: match entry.completeness {
                    FactCompletenessV1::Complete => "complete",
                    FactCompletenessV1::Incomplete => "incomplete",
                    FactCompletenessV1::Unknown => "unknown",
                }
                .to_string(),
                epistemic_status: if unresolved {
                    "needs_hitl"
                } else {
                    "structured"
                }
                .to_string(),
                ..TruthStructuredCandidate::default()
            }
        })
        .collect::<Vec<_>>();
    let result = adjudicate_truth_candidates_with_governance(&structured, &registry);
    let conditional_status = |status: &str| match status {
        "verified" => Status::ConditionalSupport,
        "needs_hitl" => Status::NeedsReview,
        _ => Status::Rejected,
    };
    let mut decisions = result
        .decisions
        .into_iter()
        .map(|decision| FactAdjudicationDecisionV1 {
            candidate_id: decision.rule_candidate_id,
            status: conditional_status(&decision.decision),
            rejection: None,
            policy_reason: Some(decision.adjudication_reason),
        })
        .collect::<Vec<_>>();
    decisions.sort_by(|a, b| a.candidate_id.cmp(&b.candidate_id));
    AdjudicateFactsOutputV1 {
        status: conditional_status(&result.overall_status),
        evidence_basis: CandidateEvidenceBasisV1::CallerSupplied,
        group_issue: None,
        contradiction_count: result.contradiction_count,
        decisions,
    }
}

#[cfg(test)]
#[path = "operations_json.rs"]
mod tests;
