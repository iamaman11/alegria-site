//! Formal review of an explicitly delimited, authored set. No source authority,
//! truth or persisted admission is inferred from this caller-supplied material.
use crate::knowledge_model::*;
use crate::knowledge_operations::*;
use crate::operations::{PureTruthOperation, TRUTH_PURE_OWNER};
use operation_protocol::{ArtifactSchema, Operation, OperationContract, OperationRef};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::convert::Infallible;

const MAX_ROWS: usize = 1024;
const MAX_PAIRS: usize = 2016;
// Sparse sets can span a full knowledge window. Bound actual comparisons
// separately, preserving the worst-case cost of the old dense 1024-row set.
pub const MAX_CONFLICT_ROWS: usize = 12_288;
const MAX_COMPARISONS: usize = MAX_ROWS * (MAX_ROWS - 1) / 2;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UnitConversion {
    pub from: String,
    pub to: String,
    pub multiplier: DecimalV1,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewSet {
    pub data: KnowledgeClaimSetV1,
    pub conversions: Vec<UnitConversion>,
    pub expected_count: u32,
    pub read_complete: bool,
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReviewIssue {
    IncompleteRead,
    InvalidConversion,
    InvalidSet,
    InvalidPage,
    Indeterminate,
    InvalidPolicy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PreparedClaims {
    pub revision: u64,
    pub issues: Vec<ReviewIssue>,
    pub assessment: ClaimSetAssessmentV1,
    pub normalized: Vec<KnowledgeClaimV1>,
}

fn convert(value: DecimalV1, factor: DecimalV1) -> Option<DecimalV1> {
    if !value.is_canonical() || !factor.is_canonical() || factor.coefficient <= 0 {
        return None;
    }
    let mut coefficient = i128::from(value.coefficient) * i128::from(factor.coefficient);
    let mut scale = value.scale + factor.scale;
    while scale > 0 && coefficient % 10 == 0 {
        coefficient /= 10;
        scale -= 1
    }
    let result = DecimalV1 {
        coefficient: coefficient.try_into().ok()?,
        scale,
    };
    result.is_canonical().then_some(result)
}

impl ReviewSet {
    pub(crate) fn tenant(&self, tenant: &str) -> bool {
        self.data.schema.scope.valid_for(tenant)
            && self.data.claims.iter().all(|i| {
                i.claim.scope == self.data.schema.scope && i.section.scope == self.data.schema.scope
            })
    }

    fn normalize(&self, rows: &mut [ClaimWithEvidenceV1]) -> Option<()> {
        let schema = &self.data.schema;
        let dimension = |key: &str| {
            schema
                .units
                .iter()
                .find(|u| u.key == key)
                .map(|u| &u.dimension_key)
        };
        let mut factors = BTreeMap::new();
        if self.conversions.len() > 256 {
            return None;
        }
        for c in &self.conversions {
            if c.from == c.to
                || dimension(&c.from)? != dimension(&c.to)?
                || !c.multiplier.is_canonical()
                || c.multiplier.coefficient <= 0
                || factors.insert((&c.from, &c.to), c.multiplier).is_some()
            {
                return None;
            }
        }
        for item in rows {
            if let KnowledgeValueV1::Quantity { value, unit_key } = &mut item.claim.value {
                let spec = schema
                    .predicates
                    .iter()
                    .find(|p| p.key == item.claim.predicate_key)?;
                if let KnowledgeValueTypeV1::Quantity {
                    unit_key: canonical,
                } = &spec.value_type
                {
                    if unit_key != canonical {
                        *value = convert(*value, *factors.get(&(&*unit_key, canonical))?)?;
                        unit_key.clone_from(canonical);
                    }
                }
            }
        }
        Some(())
    }

    fn prepare(&self, limit: usize) -> (PreparedClaims, Vec<ClaimWithEvidenceV1>) {
        let mut rows = self.data.claims.clone();
        let mut issues = Vec::new();
        if !self.read_complete || self.revision == 0 || self.expected_count as usize != rows.len() {
            issues.push(ReviewIssue::IncompleteRead)
        }
        if self.normalize(&mut rows).is_none() {
            issues.push(ReviewIssue::InvalidConversion)
        }
        let assessment = assess_bounded(&self.data.schema, &rows, limit);
        if assessment
            .batch_issues
            .iter()
            .any(|i| *i != ClaimSetIssueV1::Empty)
            || assessment
                .assessments
                .iter()
                .any(|a| a.status == ClaimAssessmentStatusV1::Invalid)
        {
            issues.push(ReviewIssue::InvalidSet)
        }
        rows.sort_by(|a, b| a.claim.claim_key.cmp(&b.claim.claim_key));
        let normalized = if issues.is_empty() {
            rows.iter().map(|r| r.claim.clone()).collect()
        } else {
            vec![]
        };
        (
            PreparedClaims {
                revision: self.revision,
                issues,
                assessment,
                normalized,
            },
            rows,
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConflictInput {
    pub set: ReviewSet,
    pub pair_offset: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConflictReport {
    pub revision: u64,
    pub comparison_complete: bool,
    pub issues: Vec<ReviewIssue>,
    pub pairs: Vec<KnowledgeConflictPairV1>,
    pub next_offset: Option<u32>,
    pub compared: u32,
    pub conflicts: u32,
    pub indeterminate: u32,
}

pub fn compare_set(input: &ConflictInput) -> ConflictReport {
    compare_page(&input.set, input.pair_offset, MAX_PAIRS)
}

fn compare_page(set: &ReviewSet, pair_offset: u32, pair_limit: usize) -> ConflictReport {
    let (prepared, _) = set.prepare(MAX_CONFLICT_ROWS);
    let mut result = ConflictReport {
        revision: prepared.revision,
        comparison_complete: false,
        issues: prepared.issues,
        pairs: vec![],
        next_offset: None,
        compared: 0,
        conflicts: 0,
        indeterminate: 0,
    };
    if set.data.claims.is_empty() {
        result.issues.push(ReviewIssue::InvalidSet)
    }
    if !result.issues.is_empty() {
        return result;
    }
    let mut groups = BTreeMap::new();
    for (claim, assessment) in prepared
        .normalized
        .iter()
        .zip(&prepared.assessment.assessments)
    {
        groups
            .entry((
                &claim.subject.entity_type,
                &claim.subject.entity_key,
                &claim.predicate_key,
            ))
            .or_insert_with(Vec::new)
            .push((claim, assessment.status));
    }
    let comparisons: usize = groups
        .values()
        .map(|group| group.len() * (group.len() - 1) / 2)
        .sum();
    if comparisons > MAX_COMPARISONS {
        // Never present a prefix of the groups as a conflict-free result.
        result.issues.push(ReviewIssue::InvalidSet);
        return result;
    }
    for group in groups.values() {
        for (i, &(left, ls)) in group.iter().enumerate() {
            for &(right, rs) in &group[i + 1..] {
                let comparison = compare_assessed_claims(&set.data.schema, left, ls, right, rs);
                match comparison {
                    ClaimComparisonV1::SingleValueConflict => result.conflicts += 1,
                    ClaimComparisonV1::InvalidInput | ClaimComparisonV1::NeedsReview => {
                        result.indeterminate += 1
                    }
                    _ => (),
                }
                if result.compared >= pair_offset && result.pairs.len() < pair_limit {
                    result.pairs.push(KnowledgeConflictPairV1 {
                        left_claim_key: left.claim_key.clone(),
                        right_claim_key: right.claim_key.clone(),
                        comparison,
                    });
                }
                result.compared += 1;
            }
        }
    }
    let end = pair_offset.saturating_add(result.pairs.len() as u32);
    if end < result.compared {
        result.next_offset = Some(end)
    }
    if pair_offset > 0 && pair_offset >= result.compared {
        result.issues.push(ReviewIssue::InvalidPage)
    }
    if result.indeterminate != 0 {
        result.issues.push(ReviewIssue::Indeterminate)
    }
    result.comparison_complete = result.issues.is_empty();
    result
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceGap {
    Stale,
    Unavailable,
    OmittedFromOutput,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CoverageInput {
    pub set: ReviewSet,
    pub policy_key: String,
    pub policy_revision: u64,
    pub as_of: CalendarDateV1,
    pub requirements: Vec<CoverageRequirementV1>,
    pub observed_gaps: BTreeMap<String, EvidenceGap>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CoverageReport {
    pub policy_key: String,
    pub policy_revision: u64,
    pub revision: u64,
    pub issues: Vec<ReviewIssue>,
    pub observed_gaps: BTreeMap<String, EvidenceGap>,
    pub assessment: Option<KnowledgeCoverageReportV1>,
}
fn assess(input: &CoverageInput) -> CoverageReport {
    assess_with_limit(input, MAX_ROWS)
}

fn assess_with_limit(input: &CoverageInput, limit: usize) -> CoverageReport {
    let (prepared, rows) = input.set.prepare(limit);
    let mut issues = prepared.issues;
    if input.policy_revision == 0
        || !key_valid(&input.policy_key)
        || input
            .observed_gaps
            .keys()
            .any(|k| !input.requirements.iter().any(|r| r.requirement_key == *k))
    {
        issues.push(ReviewIssue::InvalidPolicy);
    }
    let assessment = issues.is_empty().then(|| {
        let mut report = coverage(
            &KnowledgeCoverageInputV1 {
                schema: input.set.data.schema.clone(),
                claims: rows,
                requirements: input.requirements.clone(),
                as_of: input.as_of,
            },
            limit,
        );
        for finding in &mut report.findings {
            if input
                .observed_gaps
                .contains_key(&finding.requirement.requirement_key)
                && finding.status != CoverageStatusV1::Conflicting
            {
                finding.status = CoverageStatusV1::NeedsReview
            }
        }
        report
    });
    CoverageReport {
        policy_key: input.policy_key.clone(),
        policy_revision: input.policy_revision,
        revision: prepared.revision,
        issues,
        observed_gaps: input.observed_gaps.clone(),
        assessment,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AdmissionInput {
    pub coverage: CoverageInput,
    pub claim_key: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AdmissionReport {
    pub coverage: CoverageReport,
    pub conflicts: ConflictReport,
    /// Only a suggestion to seek authoritative PG assessment.
    pub ready_for_admissibility_check: bool,
}
fn contract(reference: OperationRef, input: &str, output: &str) -> OperationContract {
    let artifact = |id: &str| ArtifactSchema {
        id: id.into(),
        revision: 2,
    };
    OperationContract::pure_single_port(
        reference,
        TRUTH_PURE_OWNER.into(),
        artifact(input),
        artifact(output),
    )
}

pub struct BuildAuthoredClaims;
impl Operation for BuildAuthoredClaims {
    type Input = ReviewSet;
    type Output = PreparedClaims;
    type Failure = Infallible;
    fn contract() -> OperationContract {
        contract(
            OperationRef {
                id: "truth.triples.build".into(),
                revision: 2,
            },
            "knowledge.review_set",
            "knowledge.prepared_claims",
        )
    }
}
impl PureTruthOperation for BuildAuthoredClaims {
    fn evaluate(input: &Self::Input) -> Self::Output {
        input.prepare(MAX_ROWS).0
    }
}

pub struct CompareClaims;
impl Operation for CompareClaims {
    type Input = ConflictInput;
    type Output = ConflictReport;
    type Failure = Infallible;
    fn contract() -> OperationContract {
        contract(
            OperationRef {
                id: "knowledge.conflicts.classify".into(),
                revision: 2,
            },
            "knowledge.conflict_input",
            "knowledge.conflict_report",
        )
    }
}
impl PureTruthOperation for CompareClaims {
    fn evaluate(input: &Self::Input) -> Self::Output {
        compare_set(input)
    }
}

pub struct AssessCoverage;
impl Operation for AssessCoverage {
    type Input = CoverageInput;
    type Output = CoverageReport;
    type Failure = Infallible;
    fn contract() -> OperationContract {
        contract(
            OperationRef {
                id: "knowledge.coverage.assess".into(),
                revision: 2,
            },
            "knowledge.coverage_input",
            "knowledge.coverage_report",
        )
    }
}
impl PureTruthOperation for AssessCoverage {
    fn evaluate(input: &Self::Input) -> Self::Output {
        assess(input)
    }
}

pub struct AssessAdmission;
impl Operation for AssessAdmission {
    type Input = AdmissionInput;
    type Output = AdmissionReport;
    type Failure = Infallible;
    fn contract() -> OperationContract {
        contract(
            OperationRef {
                id: "truth.adjudicate".into(),
                revision: 2,
            },
            "knowledge.admission_input",
            "knowledge.admission_report",
        )
    }
}
impl PureTruthOperation for AssessAdmission {
    fn evaluate(input: &Self::Input) -> Self::Output {
        let coverage = assess(&input.coverage);
        let conflicts = compare_set(&ConflictInput {
            set: input.coverage.set.clone(),
            pair_offset: 0,
        });
        let ready_for_admissibility_check = ready(&coverage, &conflicts, &input.claim_key);
        AdmissionReport {
            coverage,
            conflicts,
            ready_for_admissibility_check,
        }
    }
}

fn ready(coverage: &CoverageReport, conflicts: &ConflictReport, claim_key: &str) -> bool {
    conflicts.comparison_complete
        && conflicts.conflicts == 0
        && coverage.assessment.as_ref().is_some_and(|r| {
            r.evaluation_complete
                && r.findings
                    .iter()
                    .any(|f| f.matching_claim_keys.iter().any(|key| key == claim_key))
                && r.findings.iter().all(|f| {
                    matches!(
                        f.status,
                        CoverageStatusV1::CoveredBySuppliedClaims
                            | CoverageStatusV1::DeclaredNotApplicable
                    )
                })
        })
}

/// A request contains policy, never client-supplied rows or completion flags.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WindowReview {
    pub schema_key: String,
    pub schema_revision: u64,
    pub pair_offset: u32,
    pub policy: Option<WindowPolicy>,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WindowPolicy {
    pub policy_key: String,
    pub policy_revision: u64,
    pub claim_key: Option<String>,
    pub as_of: CalendarDateV1,
    pub requirements: Vec<CoverageRequirementV1>,
    pub observed_gaps: BTreeMap<String, EvidenceGap>,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewExample {
    pub claim_key: String,
    pub predicate_key: String,
    pub snapshot_ref: String,
    pub excerpt: String,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WindowReport {
    /// Diagnostic sample only. The comparison and coverage use all frozen rows.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub examples: Vec<ReviewExample>,
    pub snapshot: crate::knowledge_editions::SnapshotRef,
    pub edition: crate::knowledge_editions::Edition,
    pub schema_key: String,
    pub schema_revision: u64,
    pub stale_count: u32,
    pub conflicts: ConflictReport,
    pub coverage: Option<WindowCoverage>,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WindowCoverage {
    pub policy_key: String,
    pub policy_revision: u64,
    pub claim_key: Option<String>,
    pub issues: Vec<ReviewIssue>,
    pub policy_issues: Vec<CoverageIssueV1>,
    pub evaluation_complete: bool,
    pub findings: BTreeMap<String, CoverageStatusV1>,
    /// Does not authorize a write. The writer rechecks current evidence.
    pub ready_for_admissibility_check: bool,
}

impl WindowReview {
    /// The PG owner authenticates the snapshot, selection and source identities
    /// before evaluation. Keep potentially large claim and match lists local.
    pub fn evaluate_window(
        &self,
        snapshot: &crate::knowledge_editions::SnapshotRef,
        edition: &crate::knowledge_editions::Edition,
        data: KnowledgeClaimSetV1,
        stale_count: u32,
    ) -> Result<WindowReport, crate::knowledge_schema_store::KnowledgeSchemaFailureV1> {
        if snapshot.count != data.claims.len() as u64
            || snapshot.count > MAX_CONFLICT_ROWS as u64
            || u64::from(stale_count) > snapshot.count
            || data.schema.scope != snapshot.scope
            || self.schema_key != data.schema.schema_key
            || self.schema_revision != data.schema.revision
        {
            return Err(crate::knowledge_schema_store::KnowledgeSchemaFailureV1::ReceiptInvalid);
        }
        let set = ReviewSet {
            data,
            expected_count: snapshot.count as u32,
            read_complete: true,
            revision: self.schema_revision,
            conversions: vec![],
        };
        let conflicts = compare_page(&set, self.pair_offset, 64);
        let examples = set
            .data
            .claims
            .iter()
            .take(5)
            .map(|row| {
                let c = &row.claim;
                let excerpt: String = c.evidence.quote.chars().take(120).collect();
                ReviewExample {
                    claim_key: c.claim_key.clone(),
                    predicate_key: c.predicate_key.clone(),
                    snapshot_ref: c.evidence.source.snapshot_ref.clone(),
                    truncated: excerpt.len() != c.evidence.quote.len(),
                    excerpt,
                }
            })
            .collect();
        let coverage = self.policy.as_ref().map(|p| {
            let assessment = assess_with_limit(
                &CoverageInput {
                    set,
                    policy_key: p.policy_key.clone(),
                    policy_revision: p.policy_revision,
                    requirements: p.requirements.clone(),
                    as_of: p.as_of,
                    observed_gaps: p.observed_gaps.clone(),
                },
                MAX_CONFLICT_ROWS,
            );
            let report = assessment.assessment.as_ref();
            WindowCoverage {
                policy_key: p.policy_key.clone(),
                policy_revision: p.policy_revision,
                claim_key: p.claim_key.clone(),
                evaluation_complete: report.is_some_and(|r| r.evaluation_complete),
                ready_for_admissibility_check: stale_count == 0
                    && p.claim_key
                        .as_ref()
                        .is_some_and(|key| ready(&assessment, &conflicts, key)),
                findings: report
                    .into_iter()
                    .flat_map(|r| r.findings.iter())
                    .map(|f| (f.requirement.requirement_key.clone(), f.status))
                    .collect(),
                policy_issues: report.map(|r| r.issues.clone()).unwrap_or_default(),
                issues: assessment.issues,
            }
        });
        Ok(WindowReport {
            examples,
            snapshot: snapshot.clone(),
            edition: edition.clone(),
            schema_key: self.schema_key.clone(),
            schema_revision: self.schema_revision,
            stale_count,
            conflicts,
            coverage,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::knowledge_operations::tests::{coverage_sample, sample};
    use crate::operations::FactApplicabilityV1;
    fn input() -> ConflictInput {
        ConflictInput {
            set: ReviewSet {
                data: sample(),
                conversions: vec![],
                expected_count: 2,
                read_complete: true,
                revision: 1,
            },
            pair_offset: 0,
        }
    }

    #[test]
    fn window_report_is_bounded_and_stale_or_incomplete_rows_cannot_advance() {
        use crate::knowledge_editions::{Edition, SnapshotRef};
        let edition = Edition {
            market: Some("ch".into()),
            language: Some("de".into()),
        };
        let c = coverage_sample();
        let mut data = sample();
        let request = WindowReview {
            schema_key: data.schema.schema_key.clone(),
            schema_revision: data.schema.revision,
            pair_offset: 0,
            policy: Some(WindowPolicy {
                policy_key: "spec".into(),
                policy_revision: 1,
                claim_key: Some("a".into()),
                as_of: c.as_of,
                requirements: c.requirements,
                observed_gaps: BTreeMap::new(),
            }),
        };
        let mut reference = SnapshotRef {
            scope: data.schema.scope.clone(),
            snapshot_id: uuid::Uuid::from_u128(1),
            count: 1,
            sha256: "a".repeat(64),
            expires_at: 86401,
        };
        let last = data.claims.pop().unwrap();
        let mut gaps_only = request.clone();
        gaps_only.policy.as_mut().unwrap().claim_key = None;
        let mut empty = data.clone();
        empty.claims.clear();
        let coverage = gaps_only
            .evaluate_window(
                &SnapshotRef {
                    count: 0,
                    ..reference.clone()
                },
                &edition,
                empty,
                0,
            )
            .unwrap()
            .coverage
            .unwrap();
        assert_eq!(coverage.findings["width"], CoverageStatusV1::Missing);
        assert!(coverage.evaluation_complete && !coverage.ready_for_admissibility_check);
        let covered = gaps_only
            .evaluate_window(&reference, &edition, data.clone(), 0)
            .unwrap()
            .coverage
            .unwrap();
        assert_eq!(
            covered.findings["width"],
            CoverageStatusV1::CoveredBySuppliedClaims
        );
        assert!(!covered.ready_for_admissibility_check);
        for stale in [0, 1] {
            let report = request
                .evaluate_window(&reference, &edition, data.clone(), stale)
                .unwrap();
            assert_eq!(
                report.coverage.unwrap().ready_for_admissibility_check,
                stale == 0
            );
        }
        for count in [65, 1025, 9_999, 10_000, 10_001, 10_011, 12_288] {
            reference.count = count;
            while data.claims.len() < count as usize - 1 {
                let mut row = data.claims[0].clone();
                row.claim.claim_key = format!("extra-{}", data.claims.len());
                row.claim.subject.entity_key = row.claim.claim_key.clone();
                data.claims.push(row);
            }
            assert!(request
                .evaluate_window(&reference, &edition, data.clone(), 0)
                .is_err());
            data.claims.push(last.clone());
            let report = request
                .evaluate_window(&reference, &edition, data.clone(), 0)
                .unwrap();
            assert_eq!(report.snapshot, reference);
            assert_eq!(report.examples.len(), 5);
            assert_eq!(report.examples[0].claim_key, data.claims[0].claim.claim_key);
            assert!(report
                .examples
                .iter()
                .all(|e| e.excerpt.chars().count() <= 120));
            assert_eq!(report.conflicts.conflicts, 1);
            assert!(report.conflicts.comparison_complete);
            assert!(serde_json::to_vec(&report).unwrap().len() < 4096);
            let coverage = report.coverage.unwrap();
            assert!(coverage.evaluation_complete);
            assert_eq!(coverage.findings["width"], CoverageStatusV1::Conflicting);
            assert!(!coverage.ready_for_admissibility_check);
            data.claims.pop();
        }
    }

    #[test]
    fn large_sparse_review_checks_both_ends_and_rejects_missing_interior() {
        for size in [1025, 10_000, 10_011] {
            let mut i = input();
            let last = i.set.data.claims.pop().unwrap();
            for n in 1..size - 1 {
                let mut row = i.set.data.claims[0].clone();
                row.claim.claim_key = format!("other-{n}");
                row.claim.subject.entity_key = row.claim.claim_key.clone();
                i.set.data.claims.push(row);
            }
            i.set.data.claims.push(last);
            i.set.expected_count = size;
            let report = CompareClaims::evaluate(&i);
            assert!(report.comparison_complete);
            assert_eq!(
                (report.compared, report.conflicts, report.indeterminate),
                (1, 1, 0)
            );
            assert_eq!(report.pairs.len(), 1);
            assert_eq!(report.next_offset, None);
            i.set.data.claims.reverse();
            assert_eq!(CompareClaims::evaluate(&i), report);
            i.set.data.claims.remove(size as usize / 2);
            let missing = CompareClaims::evaluate(&i);
            assert!(!missing.comparison_complete);
            assert!(missing.issues.contains(&ReviewIssue::IncompleteRead));

            for row in &mut i.set.data.claims {
                row.claim.subject.entity_key = "table-a".into();
            }
            i.set.data.claims.push({
                let mut row = i.set.data.claims[0].clone();
                row.claim.claim_key = "replacement".into();
                row
            });
            let dense = CompareClaims::evaluate(&i);
            assert!(!dense.comparison_complete);
            assert!(dense.issues.contains(&ReviewIssue::InvalidSet));
            assert_eq!((dense.compared, dense.next_offset), (0, None));
        }
    }

    #[test]
    fn across_boundaries_both_orders_missing_and_dense() {
        let mut i = input();
        let last = i.set.data.claims.pop().unwrap();
        for n in 1..64 {
            let mut c = i.set.data.claims[0].clone();
            c.claim.claim_key = format!("row-{n}");
            c.claim.subject.entity_key = c.claim.claim_key.clone();
            i.set.data.claims.push(c);
        }
        i.set.data.claims.push(last);
        i.set.expected_count = 65;
        for _ in 0..2 {
            let r = CompareClaims::evaluate(&i);
            assert!(r.comparison_complete);
            assert_eq!((r.compared, r.conflicts), (1, 1));
            i.set.data.claims.reverse();
        }
        for c in &mut i.set.data.claims {
            c.claim.subject.entity_key = "table-a".into()
        }
        let r = compare_set(&i);
        assert_eq!(
            (r.compared, r.conflicts, r.next_offset),
            (2080, 64, Some(2016))
        );
        i.pair_offset = 2016;
        assert_eq!(compare_set(&i).pairs.len(), 64);
        i.set.read_complete = false;
        assert!(!compare_set(&i).comparison_complete);
        i.set.read_complete = true;
        i.set.data.claims.pop();
        assert!(!compare_set(&i).comparison_complete);
    }
    #[test]
    fn industrial_mass_requires_authored_exact_conversion() {
        let mut i = input();
        let s = &mut i.set.data.schema;
        s.entity_types = vec!["part".into()];
        s.predicates[0].subject_type = "part".into();
        s.predicates[0].key = "mass".into();
        s.predicates[0].value_type = KnowledgeValueTypeV1::Quantity {
            unit_key: "g".into(),
        };
        for unit in ["g", "kg"] {
            s.units.push(UnitSpecV1 {
                key: unit.into(),
                dimension_key: "mass".into(),
            })
        }
        for (c, (n, u)) in i.set.data.claims.iter_mut().zip([(1, "kg"), (1000, "g")]) {
            c.claim.subject.entity_type = "part".into();
            c.claim.predicate_key = "mass".into();
            c.claim.value = KnowledgeValueV1::Quantity {
                unit_key: u.into(),
                value: DecimalV1 {
                    coefficient: n,
                    scale: 0,
                },
            };
            let text = format!("{n} {u}");
            c.section.text = text.clone();
            let e = &mut c.claim.evidence;
            e.section_content_hash = operation_protocol::owner_content_hash(text.as_bytes());
            e.byte_end = text.len();
            e.quote = text;
        }
        assert!(!compare_set(&i).comparison_complete);
        i.set.conversions.push(UnitConversion {
            from: "kg".into(),
            to: "g".into(),
            multiplier: DecimalV1 {
                coefficient: 1000,
                scale: 0,
            },
        });
        assert_eq!(
            compare_set(&i).pairs[0].comparison,
            ClaimComparisonV1::SameValue
        );
        i.set.conversions[0].from = "mm".into();
        assert!(!compare_set(&i).comparison_complete);
        assert!(convert(
            DecimalV1 {
                coefficient: i64::MAX,
                scale: 0
            },
            DecimalV1 {
                coefficient: 2,
                scale: 0
            }
        )
        .is_none());
    }
    #[test]
    fn applicant_and_model_scopes_and_adjacent_periods() {
        for (topic, kind, field, axis, values) in [
            ("visas", "visa", "duration", "applicant", ["minor", "adult"]),
            ("industrial", "part", "fit", "model", ["a", "b"]),
        ] {
            let mut i = input();
            let s = &mut i.set.data.schema;
            s.scope.topic_key = topic.into();
            s.entity_types = vec![kind.into()];
            s.predicates[0].subject_type = kind.into();
            s.predicates[0].key = field.into();
            s.predicates[0].value_type = KnowledgeValueTypeV1::Integer;
            s.applicability_dimensions.push(ApplicabilityDimensionV1 {
                key: axis.into(),
                values: values.map(String::from).to_vec(),
            });
            s.predicates[0].applicability_dimensions.push(axis.into());
            for (n, item) in i.set.data.claims.iter_mut().enumerate() {
                let c = &mut item.claim;
                c.scope = s.scope.clone();
                item.section.scope = s.scope.clone();
                c.subject.entity_type = kind.into();
                c.predicate_key = field.into();
                c.value = KnowledgeValueV1::Integer { value: n as i64 };
                c.applicability = FactApplicabilityV1::Scoped {
                    dimensions: BTreeMap::from([(axis.into(), values[n].into())]),
                };
            }
            assert_eq!(
                compare_set(&i).pairs[0].comparison,
                ClaimComparisonV1::DisjointApplicability
            );
            let date = |day| CalendarDateV1 {
                day,
                month: 1,
                year: 2026,
            };
            for (n, c) in i.set.data.claims.iter_mut().enumerate() {
                c.claim.applicability = FactApplicabilityV1::Global;
                c.claim.validity = ClaimValidityV1::Interval {
                    interval: CalendarIntervalV1 {
                        start: date(n as u8 + 1),
                        end_exclusive: date(n as u8 + 2),
                    },
                }
            }
            assert_eq!(
                compare_set(&i).pairs[0].comparison,
                ClaimComparisonV1::DisjointValidity
            );
        }
    }
    #[test]
    fn incomplete_or_missing_output_never_authorizes() {
        let c = coverage_sample();
        let mut i = AdmissionInput {
            claim_key: "a".into(),
            coverage: CoverageInput {
                set: input().set,
                policy_key: "spec".into(),
                policy_revision: 1,
                requirements: c.requirements,
                as_of: c.as_of,
                observed_gaps: BTreeMap::new(),
            },
        };
        assert!(!AssessAdmission::evaluate(&i).ready_for_admissibility_check);
        i.coverage.set.data.claims.pop();
        i.coverage.set.expected_count = 1;
        assert!(AssessAdmission::evaluate(&i).ready_for_admissibility_check);
        for gap in [
            EvidenceGap::Unavailable,
            EvidenceGap::OmittedFromOutput,
            EvidenceGap::Stale,
        ] {
            i.coverage.observed_gaps.insert("width".into(), gap);
            assert!(!AssessAdmission::evaluate(&i).ready_for_admissibility_check);
        }
        i.coverage.set.read_complete = false;
        assert!(assess(&i.coverage).assessment.is_none());
    }
}
