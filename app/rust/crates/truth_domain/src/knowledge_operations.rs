//! Independent, strictly typed assessments of authored knowledge.
//! No operation here writes knowledge, authenticates sources or proves entailment.

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;

use operation_protocol::{ArtifactSchema, Operation, OperationContract, OperationRef};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::knowledge_model::{
    applicability_issue, assess_claim, assess_schema, compare_assessed_claims, entity_valid,
    key_valid, CalendarDateV1, CardinalityV1, ClaimAssessmentStatusV1, ClaimAssessmentV1,
    ClaimComparisonV1, ClaimValidityV1, EntityRefV1, EvidenceSectionV1, KnowledgeClaimV1,
    KnowledgeSchemaV1, SchemaAssessmentV1,
};
use crate::operations::{FactApplicabilityV1, PureTruthOperation, TRUTH_PURE_OWNER};

/// Bound the quadratic pair report: at most 2,016 pairs, with bounded claim
/// identifiers. The existing DAG byte budgets also apply independently.
/// Oversized batches are refused, not truncated or reported conflict-free.
pub const MAX_COMPARABLE_CLAIMS: usize = 64;

fn contract(id: &str, input: &str, output: &str) -> OperationContract {
    OperationContract::pure_single_port(
        OperationRef {
            id: id.into(),
            revision: 1,
        },
        TRUTH_PURE_OWNER.into(),
        ArtifactSchema {
            id: input.into(),
            revision: 1,
        },
        ArtifactSchema {
            id: output.into(),
            revision: 1,
        },
    )
}

pub struct ValidateKnowledgeSchema;

impl Operation for ValidateKnowledgeSchema {
    type Input = KnowledgeSchemaV1;
    type Output = SchemaAssessmentV1;
    type Failure = Infallible;

    fn contract() -> OperationContract {
        contract(
            "knowledge.schema.validate",
            "knowledge.schema",
            "knowledge.schema_assessment",
        )
    }
}

impl PureTruthOperation for ValidateKnowledgeSchema {
    fn evaluate(input: &Self::Input) -> Self::Output {
        assess_schema(input, &input.scope.tenant_id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClaimWithEvidenceV1 {
    pub claim: KnowledgeClaimV1,
    pub section: EvidenceSectionV1,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KnowledgeClaimSetV1 {
    pub schema: KnowledgeSchemaV1,
    pub claims: Vec<ClaimWithEvidenceV1>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ClaimSetIssueV1 {
    Empty,
    TooManyClaims,
    InvalidSchema,
    DuplicateClaimIdentity,
    InconsistentSourceSection,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClaimSetAssessmentV1 {
    pub batch_issues: Vec<ClaimSetIssueV1>,
    pub assessments: Vec<ClaimAssessmentV1>,
}

pub struct ValidateKnowledgeClaims;

impl Operation for ValidateKnowledgeClaims {
    type Input = KnowledgeClaimSetV1;
    type Output = ClaimSetAssessmentV1;
    type Failure = Infallible;

    fn contract() -> OperationContract {
        contract(
            "knowledge.claims.validate",
            "knowledge.claim_set",
            "knowledge.claim_assessment",
        )
    }
}

fn assess_set(input: &KnowledgeClaimSetV1) -> ClaimSetAssessmentV1 {
    assess_claims(&input.schema, &input.claims)
}

fn assess_claims(
    schema: &KnowledgeSchemaV1,
    claims: &[ClaimWithEvidenceV1],
) -> ClaimSetAssessmentV1 {
    let mut batch_issues = Vec::new();
    if claims.is_empty() {
        batch_issues.push(ClaimSetIssueV1::Empty);
    }
    if claims.len() > MAX_COMPARABLE_CLAIMS {
        batch_issues.push(ClaimSetIssueV1::TooManyClaims);
    }
    let tenant = schema.scope.tenant_id.as_str();
    if !assess_schema(schema, tenant).is_valid() {
        batch_issues.push(ClaimSetIssueV1::InvalidSchema);
    }
    if !batch_issues.is_empty() {
        return ClaimSetAssessmentV1 {
            batch_issues,
            assessments: Vec::new(),
        };
    }

    let mut ids = BTreeSet::new();
    let mut sections = BTreeMap::new();
    let mut duplicate = false;
    let mut inconsistent = false;
    for item in claims {
        duplicate |= !ids.insert(item.claim.claim_key.as_str());
        let source = &item.section.source;
        let key = (
            source.source_key.as_str(),
            source.snapshot_ref.as_str(),
            source.section_id.as_str(),
        );
        if let Some(previous) = sections.insert(key, item.section.text.as_str()) {
            inconsistent |= previous != item.section.text.as_str();
        }
    }
    if duplicate {
        batch_issues.push(ClaimSetIssueV1::DuplicateClaimIdentity);
    }
    if inconsistent {
        batch_issues.push(ClaimSetIssueV1::InconsistentSourceSection);
    }
    let mut assessments = claims
        .iter()
        .map(|item| assess_claim(schema, &item.claim, &item.section, tenant))
        .collect::<Vec<_>>();
    assessments.sort_by(|a, b| a.claim_key.cmp(&b.claim_key));
    ClaimSetAssessmentV1 {
        batch_issues,
        assessments,
    }
}

impl PureTruthOperation for ValidateKnowledgeClaims {
    fn evaluate(input: &Self::Input) -> Self::Output {
        assess_set(input)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KnowledgeConflictPairV1 {
    pub left_claim_key: String,
    pub right_claim_key: String,
    pub comparison: ClaimComparisonV1,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KnowledgeConflictReportV1 {
    pub assessment: ClaimSetAssessmentV1,
    /// False if the batch was invalid or any claim was structurally invalid.
    /// A complete comparison is still conditional on the supplied evidence.
    pub comparison_complete: bool,
    pub pairs: Vec<KnowledgeConflictPairV1>,
}

pub struct ClassifyKnowledgeConflicts;

impl Operation for ClassifyKnowledgeConflicts {
    type Input = KnowledgeClaimSetV1;
    type Output = KnowledgeConflictReportV1;
    type Failure = Infallible;

    fn contract() -> OperationContract {
        contract(
            "knowledge.conflicts.classify",
            "knowledge.claim_set",
            "knowledge.conflict_report",
        )
    }
}

impl PureTruthOperation for ClassifyKnowledgeConflicts {
    fn evaluate(input: &Self::Input) -> Self::Output {
        let assessment = assess_set(input);
        if !assessment.batch_issues.is_empty()
            || assessment
                .assessments
                .iter()
                .any(|item| item.status == ClaimAssessmentStatusV1::Invalid)
        {
            return KnowledgeConflictReportV1 {
                assessment,
                comparison_complete: false,
                pairs: Vec::new(),
            };
        }
        let statuses = assessment
            .assessments
            .iter()
            .map(|item| (item.claim_key.as_str(), item.status))
            .collect::<BTreeMap<_, _>>();
        let mut ordered = input.claims.iter().collect::<Vec<_>>();
        ordered.sort_by(|a, b| a.claim.claim_key.cmp(&b.claim.claim_key));
        let mut pairs = Vec::new();
        for (index, left) in ordered.iter().enumerate() {
            for right in &ordered[index + 1..] {
                if left.claim.subject != right.claim.subject
                    || left.claim.predicate_key != right.claim.predicate_key
                {
                    continue;
                }
                pairs.push(KnowledgeConflictPairV1 {
                    left_claim_key: left.claim.claim_key.clone(),
                    right_claim_key: right.claim.claim_key.clone(),
                    comparison: compare_assessed_claims(
                        &input.schema,
                        &left.claim,
                        statuses[left.claim.claim_key.as_str()],
                        &right.claim,
                        statuses[right.claim.claim_key.as_str()],
                    ),
                });
            }
        }
        KnowledgeConflictReportV1 {
            assessment,
            comparison_complete: true,
            pairs,
        }
    }
}

/// An authored expectation, not a claim that the subject is actually
/// applicable or that a source is authoritative.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CoverageExpectationV1 {
    Required,
    NotApplicable { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CoverageRequirementV1 {
    pub requirement_key: String,
    pub subject: EntityRefV1,
    pub predicate_key: String,
    pub applicability: FactApplicabilityV1,
    pub expectation: CoverageExpectationV1,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KnowledgeCoverageInputV1 {
    pub schema: KnowledgeSchemaV1,
    pub claims: Vec<ClaimWithEvidenceV1>,
    pub as_of: CalendarDateV1,
    pub requirements: Vec<CoverageRequirementV1>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CoverageIssueV1 {
    InvalidDate,
    InvalidRequirementCount,
    InvalidRequirement,
    DuplicateRequirementIdentity,
    InvalidClaimSet,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CoverageStatusV1 {
    Missing,
    NeedsReview,
    Conflicting,
    CoveredBySuppliedClaims,
    DeclaredNotApplicable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CoverageFindingV1 {
    pub requirement: CoverageRequirementV1,
    pub status: CoverageStatusV1,
    pub matching_claim_keys: Vec<String>,
    pub uncertain_claim_keys: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KnowledgeCoverageReportV1 {
    pub as_of: CalendarDateV1,
    pub claim_assessment: ClaimSetAssessmentV1,
    pub issues: Vec<CoverageIssueV1>,
    /// Complete only for the explicit supplied requirements and claims.
    /// No finding authenticates a source or establishes verified truth.
    pub evaluation_complete: bool,
    pub findings: Vec<CoverageFindingV1>,
}

pub struct AssessKnowledgeCoverage;

impl Operation for AssessKnowledgeCoverage {
    type Input = KnowledgeCoverageInputV1;
    type Output = KnowledgeCoverageReportV1;
    type Failure = Infallible;

    fn contract() -> OperationContract {
        contract(
            "knowledge.coverage.assess",
            "knowledge.coverage_input",
            "knowledge.coverage_report",
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CoverageMatch {
    Yes,
    No,
    Uncertain,
}

fn applicability_match(
    actual: &FactApplicabilityV1,
    expected: &FactApplicabilityV1,
) -> CoverageMatch {
    use CoverageMatch as Match;
    use FactApplicabilityV1 as Scope;
    match (actual, expected) {
        (Scope::Unknown, _) | (_, Scope::Unknown) => Match::Uncertain,
        (Scope::Global, _) => Match::Yes,
        (Scope::Scoped { .. }, Scope::Global) => Match::Uncertain,
        (Scope::Scoped { dimensions: a }, Scope::Scoped { dimensions: b }) => {
            if a.iter()
                .any(|(key, value)| b.get(key).is_some_and(|other| other != value))
            {
                Match::No
            } else if a == b {
                Match::Yes
            } else {
                // Partial dimensions do not prove a broader assertion.
                Match::Uncertain
            }
        }
    }
}

fn validity_match(validity: &ClaimValidityV1, as_of: CalendarDateV1) -> CoverageMatch {
    match validity {
        ClaimValidityV1::Timeless => CoverageMatch::Yes,
        ClaimValidityV1::Unknown => CoverageMatch::Uncertain,
        ClaimValidityV1::Interval { interval } => {
            if interval.start <= as_of && as_of < interval.end_exclusive {
                CoverageMatch::Yes
            } else {
                CoverageMatch::No
            }
        }
    }
}

impl PureTruthOperation for AssessKnowledgeCoverage {
    fn evaluate(input: &Self::Input) -> Self::Output {
        let mut assessment = assess_claims(&input.schema, &input.claims);
        // An empty observation set is valid for finding missing knowledge.
        assessment
            .batch_issues
            .retain(|issue| *issue != ClaimSetIssueV1::Empty);
        let mut issues = Vec::new();
        if !input.as_of.is_valid() {
            issues.push(CoverageIssueV1::InvalidDate);
        }
        if input.requirements.is_empty() || input.requirements.len() > MAX_COMPARABLE_CLAIMS {
            issues.push(CoverageIssueV1::InvalidRequirementCount);
        }
        if !assessment.batch_issues.is_empty()
            || assessment
                .assessments
                .iter()
                .any(|claim| claim.status == ClaimAssessmentStatusV1::Invalid)
        {
            issues.push(CoverageIssueV1::InvalidClaimSet);
        }
        let mut keys = BTreeSet::new();
        for requirement in input.requirements.iter().take(MAX_COMPARABLE_CLAIMS) {
            let valid = key_valid(&requirement.requirement_key)
                && entity_valid(&requirement.subject)
                && input.schema.predicates.iter().any(|predicate| {
                    predicate.key == requirement.predicate_key
                        && predicate.subject_type == requirement.subject.entity_type
                        && applicability_issue(&requirement.applicability, predicate, &input.schema)
                            .is_none()
                })
                && match &requirement.expectation {
                    CoverageExpectationV1::Required => true,
                    CoverageExpectationV1::NotApplicable { reason } => {
                        !reason.trim().is_empty()
                            && reason.len() <= 512
                            && !reason.chars().any(char::is_control)
                    }
                };
            if !valid && !issues.contains(&CoverageIssueV1::InvalidRequirement) {
                issues.push(CoverageIssueV1::InvalidRequirement);
            }
            if !keys.insert(&requirement.requirement_key)
                && !issues.contains(&CoverageIssueV1::DuplicateRequirementIdentity)
            {
                issues.push(CoverageIssueV1::DuplicateRequirementIdentity);
            }
        }
        let mut report = KnowledgeCoverageReportV1 {
            as_of: input.as_of,
            claim_assessment: assessment,
            evaluation_complete: issues.is_empty(),
            issues,
            findings: Vec::new(),
        };
        if !report.evaluation_complete {
            return report;
        }
        for requirement in &input.requirements {
            let mut matching = Vec::new();
            let mut uncertain = Vec::new();
            for item in &input.claims {
                let claim = &item.claim;
                if claim.subject != requirement.subject
                    || claim.predicate_key != requirement.predicate_key
                {
                    continue;
                }
                let applicability =
                    applicability_match(&claim.applicability, &requirement.applicability);
                let validity = validity_match(&claim.validity, input.as_of);
                if applicability == CoverageMatch::No || validity == CoverageMatch::No {
                    continue;
                }
                if applicability == CoverageMatch::Yes && validity == CoverageMatch::Yes {
                    matching.push(claim);
                } else {
                    uncertain.push(claim.claim_key.clone());
                }
            }
            let single = input.schema.predicates.iter().any(|predicate| {
                predicate.key == requirement.predicate_key
                    && predicate.cardinality == CardinalityV1::Single
            });
            let conflict = single
                && matching
                    .first()
                    .is_some_and(|first| matching.iter().any(|claim| claim.value != first.value));
            let status = if conflict {
                CoverageStatusV1::Conflicting
            } else if !uncertain.is_empty() {
                CoverageStatusV1::NeedsReview
            } else {
                match (&requirement.expectation, matching.is_empty()) {
                    (CoverageExpectationV1::Required, true) => CoverageStatusV1::Missing,
                    (CoverageExpectationV1::Required, false) => {
                        CoverageStatusV1::CoveredBySuppliedClaims
                    }
                    (CoverageExpectationV1::NotApplicable { .. }, true) => {
                        CoverageStatusV1::DeclaredNotApplicable
                    }
                    (CoverageExpectationV1::NotApplicable { .. }, false) => {
                        CoverageStatusV1::NeedsReview
                    }
                }
            };
            let mut matching_claim_keys = matching
                .iter()
                .map(|claim| claim.claim_key.clone())
                .collect::<Vec<_>>();
            matching_claim_keys.sort();
            uncertain.sort();
            report.findings.push(CoverageFindingV1 {
                requirement: requirement.clone(),
                status,
                matching_claim_keys,
                uncertain_claim_keys: uncertain,
            });
        }
        report.findings.sort_by(|a, b| {
            a.requirement
                .requirement_key
                .cmp(&b.requirement.requirement_key)
        });
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::knowledge_model::{
        CardinalityV1, ClaimEvidenceV1, ClaimValidityV1, DecimalV1, EntityRefV1, KnowledgeScopeV1,
        KnowledgeValueTypeV1, KnowledgeValueV1, PredicateSpecV1, UnitSpecV1,
    };
    use crate::operations::{FactApplicabilityV1, FactSourceV1};

    fn sample() -> KnowledgeClaimSetV1 {
        let scope = KnowledgeScopeV1 {
            tenant_id: "tenant-a".into(),
            site_key: "furniture".into(),
            topic_key: "dimensions".into(),
        };
        let schema = KnowledgeSchemaV1 {
            scope: scope.clone(),
            schema_key: "products".into(),
            revision: 1,
            entity_types: vec!["table".into()],
            units: vec![UnitSpecV1 {
                key: "mm".into(),
                dimension_key: "length".into(),
            }],
            applicability_dimensions: Vec::new(),
            predicates: vec![PredicateSpecV1 {
                key: "width".into(),
                subject_type: "table".into(),
                value_type: KnowledgeValueTypeV1::Quantity {
                    unit_key: "mm".into(),
                },
                cardinality: CardinalityV1::Single,
                applicability_dimensions: Vec::new(),
                global_allowed: true,
            }],
        };
        let claims = [("a", 1600), ("b", 1800)]
            .into_iter()
            .map(|(key, coefficient)| {
                let text = format!("Table width is {coefficient} mm.");
                let source = FactSourceV1 {
                    source_key: "manufacturer".into(),
                    snapshot_ref: format!("snapshot-{key}"),
                    section_id: "dimensions".into(),
                };
                ClaimWithEvidenceV1 {
                    claim: KnowledgeClaimV1 {
                        claim_key: key.into(),
                        scope: scope.clone(),
                        schema_key: "products".into(),
                        schema_revision: 1,
                        subject: EntityRefV1 {
                            entity_key: "table-a".into(),
                            entity_type: "table".into(),
                        },
                        predicate_key: "width".into(),
                        value: KnowledgeValueV1::Quantity {
                            value: DecimalV1 {
                                coefficient,
                                scale: 0,
                            },
                            unit_key: "mm".into(),
                        },
                        applicability: FactApplicabilityV1::Global,
                        validity: ClaimValidityV1::Timeless,
                        evidence: ClaimEvidenceV1 {
                            source: source.clone(),
                            section_content_hash: operation_protocol::owner_content_hash(
                                text.as_bytes(),
                            ),
                            quote: text.clone(),
                            byte_start: 0,
                            byte_end: text.len(),
                        },
                    },
                    section: EvidenceSectionV1 {
                        scope: scope.clone(),
                        source,
                        text,
                    },
                }
            })
            .collect();
        KnowledgeClaimSetV1 { schema, claims }
    }

    fn coverage_sample() -> KnowledgeCoverageInputV1 {
        let sample = sample();
        KnowledgeCoverageInputV1 {
            schema: sample.schema,
            requirements: vec![CoverageRequirementV1 {
                requirement_key: "width".into(),
                subject: sample.claims[0].claim.subject.clone(),
                predicate_key: "width".into(),
                applicability: FactApplicabilityV1::Global,
                expectation: CoverageExpectationV1::Required,
            }],
            claims: sample.claims,
            as_of: CalendarDateV1 {
                year: 2026,
                month: 12,
                day: 8,
            },
        }
    }

    #[test]
    fn coverage_distinguishes_conflict_support_missing_and_explicit_nonapplicability() {
        let mut input = coverage_sample();
        let report = AssessKnowledgeCoverage::evaluate(&input);
        assert!(report.evaluation_complete);
        assert_eq!(report.findings[0].status, CoverageStatusV1::Conflicting);
        input.claims.reverse();
        assert_eq!(report, AssessKnowledgeCoverage::evaluate(&input));
        input.claims.pop();
        assert_eq!(
            AssessKnowledgeCoverage::evaluate(&input).findings[0].status,
            CoverageStatusV1::CoveredBySuppliedClaims
        );
        input.requirements[0].expectation = CoverageExpectationV1::NotApplicable {
            reason: "Width is outside this review".into(),
        };
        assert_eq!(
            AssessKnowledgeCoverage::evaluate(&input).findings[0].status,
            CoverageStatusV1::NeedsReview
        );
        input.claims.clear();
        assert_eq!(
            AssessKnowledgeCoverage::evaluate(&input).findings[0].status,
            CoverageStatusV1::DeclaredNotApplicable
        );
        input.requirements[0].expectation = CoverageExpectationV1::Required;
        assert_eq!(
            AssessKnowledgeCoverage::evaluate(&input).findings[0].status,
            CoverageStatusV1::Missing
        );
    }

    #[test]
    fn coverage_respects_declared_dimensions_and_never_guesses_scope() {
        let mut input = coverage_sample();
        input.claims.truncate(1);
        input.schema.applicability_dimensions.push(
            crate::knowledge_model::ApplicabilityDimensionV1 {
                key: "market".into(),
                values: vec!["pl".into(), "de".into()],
            },
        );
        input.schema.predicates[0].applicability_dimensions = vec!["market".into()];
        let scope = |market: &str| FactApplicabilityV1::Scoped {
            dimensions: BTreeMap::from([("market".into(), market.into())]),
        };
        input.requirements[0].applicability = scope("pl");
        input.claims[0].claim.applicability = scope("de");
        assert_eq!(
            AssessKnowledgeCoverage::evaluate(&input).findings[0].status,
            CoverageStatusV1::Missing
        );
        input.claims[0].claim.applicability = scope("pl");
        assert_eq!(
            AssessKnowledgeCoverage::evaluate(&input).findings[0].status,
            CoverageStatusV1::CoveredBySuppliedClaims
        );
        input.requirements[0].applicability = FactApplicabilityV1::Global;
        assert_eq!(
            AssessKnowledgeCoverage::evaluate(&input).findings[0].status,
            CoverageStatusV1::NeedsReview
        );
        input.requirements[0].applicability = FactApplicabilityV1::Unknown;
        let report = AssessKnowledgeCoverage::evaluate(&input);
        assert!(!report.evaluation_complete);
        assert!(report.issues.contains(&CoverageIssueV1::InvalidRequirement));
    }

    #[test]
    fn coverage_never_turns_unknown_or_invalid_evidence_into_missing() {
        let mut input = coverage_sample();
        input.claims.truncate(1);
        input.claims[0].claim.validity = ClaimValidityV1::Unknown;
        assert_eq!(
            AssessKnowledgeCoverage::evaluate(&input).findings[0].status,
            CoverageStatusV1::NeedsReview
        );
        input.claims[0].claim.validity = ClaimValidityV1::Interval {
            interval: crate::knowledge_model::CalendarIntervalV1 {
                start: CalendarDateV1 {
                    year: 2026,
                    month: 1,
                    day: 1,
                },
                end_exclusive: input.as_of,
            },
        };
        assert_eq!(
            AssessKnowledgeCoverage::evaluate(&input).findings[0].status,
            CoverageStatusV1::Missing
        );
        input.claims[0].claim.evidence.quote = "forged".into();
        let invalid = AssessKnowledgeCoverage::evaluate(&input);
        assert!(!invalid.evaluation_complete);
        assert!(invalid.findings.is_empty());
        assert!(invalid.issues.contains(&CoverageIssueV1::InvalidClaimSet));
        input.claims.clear();
        input.requirements.push(input.requirements[0].clone());
        assert!(AssessKnowledgeCoverage::evaluate(&input)
            .issues
            .contains(&CoverageIssueV1::DuplicateRequirementIdentity));
    }

    #[test]
    fn separate_complete_reports_do_not_rule_out_a_cross_batch_conflict() {
        let mut input = sample();
        let other = input.claims.pop().unwrap();
        for n in 1..64 {
            let mut unrelated = input.claims[0].clone();
            unrelated.claim.claim_key = format!("other-{n}");
            unrelated.claim.subject.entity_key = format!("model-{n}");
            input.claims.push(unrelated);
        }
        input.claims.push(other);
        for _ in 0..2 {
            for claims in input.claims.chunks(64) {
                let local = ClassifyKnowledgeConflicts::evaluate(&KnowledgeClaimSetV1 {
                    schema: input.schema.clone(),
                    claims: claims.to_vec(),
                });
                assert!(local.comparison_complete);
                assert!(local.pairs.is_empty());
            }
            // Only a comparison covering both ends can certify this set.
            let expected = ClassifyKnowledgeConflicts::evaluate(&KnowledgeClaimSetV1 {
                schema: input.schema.clone(),
                claims: vec![input.claims[0].clone(), input.claims[64].clone()],
            });
            assert_eq!(expected.pairs.len(), 1);
            assert_eq!(
                expected.pairs[0].comparison,
                ClaimComparisonV1::SingleValueConflict
            );
            let full = ClassifyKnowledgeConflicts::evaluate(&input);
            assert!(!full.comparison_complete);
            assert_eq!(
                full.assessment.batch_issues,
                [ClaimSetIssueV1::TooManyClaims]
            );
            input.claims.reverse();
        }
    }

    #[test]
    fn set_conflicts_are_deterministic_and_do_not_choose_a_winner() {
        let mut input = sample();
        let report = ClassifyKnowledgeConflicts::evaluate(&input);
        assert!(report.comparison_complete);
        assert_eq!(report.pairs.len(), 1);
        assert_eq!(
            report.pairs[0].comparison,
            ClaimComparisonV1::SingleValueConflict
        );
        input.claims.reverse();
        assert_eq!(report, ClassifyKnowledgeConflicts::evaluate(&input));
    }

    #[test]
    fn invalid_or_duplicate_set_never_reports_complete_comparison() {
        let mut input = sample();
        input.claims[1].claim.claim_key = "a".into();
        let report = ClassifyKnowledgeConflicts::evaluate(&input);
        assert!(!report.comparison_complete);
        assert!(report.pairs.is_empty());
        assert!(report
            .assessment
            .batch_issues
            .contains(&ClaimSetIssueV1::DuplicateClaimIdentity));
        input.claims.clear();
        assert!(!ClassifyKnowledgeConflicts::evaluate(&input).comparison_complete);
    }

    #[test]
    fn same_source_identity_cannot_bind_two_different_section_bodies() {
        let mut input = sample();
        input.claims[1].section.source = input.claims[0].section.source.clone();
        input.claims[1].claim.evidence.source = input.claims[0].section.source.clone();
        let report = ClassifyKnowledgeConflicts::evaluate(&input);
        assert!(!report.comparison_complete);
        assert!(report
            .assessment
            .batch_issues
            .contains(&ClaimSetIssueV1::InconsistentSourceSection));
    }

    #[test]
    fn bounds_and_unknown_applicability_remain_explicit() {
        let mut input = sample();
        input.claims[0].claim.applicability = FactApplicabilityV1::Unknown;
        let report = ClassifyKnowledgeConflicts::evaluate(&input);
        assert!(report.comparison_complete);
        assert_eq!(report.pairs[0].comparison, ClaimComparisonV1::NeedsReview);
        input.claims = vec![input.claims[0].clone(); MAX_COMPARABLE_CLAIMS + 1];
        let report = ClassifyKnowledgeConflicts::evaluate(&input);
        assert!(!report.comparison_complete);
        assert!(report
            .assessment
            .batch_issues
            .contains(&ClaimSetIssueV1::TooManyClaims));
    }
}
