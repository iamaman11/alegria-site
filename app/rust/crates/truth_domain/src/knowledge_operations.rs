//! Independent, strictly typed assessments of authored knowledge.
//! No operation here writes knowledge, authenticates sources or proves entailment.

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;

use operation_protocol::{ArtifactSchema, Operation, OperationContract, OperationRef};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::knowledge_model::{
    assess_claim, assess_schema, compare_assessed_claims, ClaimAssessmentStatusV1,
    ClaimAssessmentV1, ClaimComparisonV1, EvidenceSectionV1, KnowledgeClaimV1, KnowledgeSchemaV1,
    SchemaAssessmentV1,
};
use crate::operations::{PureTruthOperation, TRUTH_PURE_OWNER};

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
    let mut batch_issues = Vec::new();
    if input.claims.is_empty() {
        batch_issues.push(ClaimSetIssueV1::Empty);
    }
    if input.claims.len() > MAX_COMPARABLE_CLAIMS {
        batch_issues.push(ClaimSetIssueV1::TooManyClaims);
    }
    let tenant = &input.schema.scope.tenant_id;
    if !assess_schema(&input.schema, tenant).is_valid() {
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
    for item in &input.claims {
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
    let mut assessments = input
        .claims
        .iter()
        .map(|item| assess_claim(&input.schema, &item.claim, &item.section, tenant))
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
