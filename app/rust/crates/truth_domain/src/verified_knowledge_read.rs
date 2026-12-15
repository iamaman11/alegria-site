//! Restore the original confirmation basis independently of current usability.

use operation_protocol::{owner_content_hash, Operation, OperationContract};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::knowledge_candidate_store::{
    KnowledgeAdmissibilityReportV1, KnowledgeCandidateCommitV1, RecordedCandidateExpertDecisionV1,
    VerifiedKnowledgeReceiptV1,
};
use crate::knowledge_model::{
    key_valid, CalendarDateV1, ClaimValidityV1, EntityRefV1, KnowledgeClaimV1, KnowledgeScopeV1,
    KnowledgeValueV1,
};
use crate::knowledge_schema_store::KnowledgeSchemaFailureV1 as Failure;
use crate::operations::{FactApplicabilityV1, FactSourceV1};
use crate::source_policy::RecordedSourcePolicyV1;

const MAX_SEARCH_ROWS: u16 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum VerifiedKnowledgeSelectionV1 {
    Current,
    Exact { revision: u64 },
    AsOf { utc_seconds: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VerifiedKnowledgeReadV1 {
    pub scope: KnowledgeScopeV1,
    pub claim_key: String,
    pub selection: VerifiedKnowledgeSelectionV1,
}

impl VerifiedKnowledgeReadV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !self.scope.valid_for(tenant) {
            return Err(Failure::AdmissionDenied);
        }
        let valid = match self.selection {
            VerifiedKnowledgeSelectionV1::Current => true,
            VerifiedKnowledgeSelectionV1::Exact { revision } => {
                (1..=i64::MAX as u64).contains(&revision)
            }
            VerifiedKnowledgeSelectionV1::AsOf { utc_seconds } => {
                (1..=253_402_300_799).contains(&utc_seconds)
            }
        };
        if !key_valid(&self.claim_key) || !valid {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VerifiedKnowledgeEvidenceV1 {
    pub candidate: KnowledgeCandidateCommitV1,
    pub decision: RecordedCandidateExpertDecisionV1,
    pub source_policy: RecordedSourcePolicyV1,
    pub observed_at_utc_seconds: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VerifiedKnowledgeUseV1 {
    CurrentEligible,
    CurrentHeld,
    Historical,
    Revoked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CurrentKnowledgeAssessmentV1 {
    pub report: KnowledgeAdmissibilityReportV1,
    pub source_policy_changed: bool,
    pub outside_validity: bool,
    pub evaluated_date_utc: CalendarDateV1,
}

impl CurrentKnowledgeAssessmentV1 {
    pub fn usable(&self) -> bool {
        self.report.basis_eligible() && !self.source_policy_changed && !self.outside_validity
    }
}

pub fn validity_contains(validity: &ClaimValidityV1, date: CalendarDateV1) -> bool {
    date.is_valid()
        && match validity {
            ClaimValidityV1::Timeless => true,
            ClaimValidityV1::Interval { interval } => {
                interval.is_valid() && interval.start <= date && date < interval.end_exclusive
            }
            ClaimValidityV1::Unknown => false,
        }
}

/// Exact identity of a currently eligible knowledge record for editorial
/// selection. The reference is not an admission token or a grant; an
/// effect owner must independently restore the authoritative record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialKnowledgeReferenceV1 {
    pub support_ref: String,
    pub scope: KnowledgeScopeV1,
    pub claim_key: String,
    pub revision: u64,
    pub receipt_hash: String,
    pub source: FactSourceV1,
    pub section_content_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VerifiedKnowledgeRecordV1 {
    pub receipt: VerifiedKnowledgeReceiptV1,
    pub evidence: Option<VerifiedKnowledgeEvidenceV1>,
    pub latest_revision: u64,
    pub superseded_by_revision: Option<u64>,
    pub use_state: VerifiedKnowledgeUseV1,
    /// Only Current requests on a confirmed record receive a fresh assessment.
    /// Historical means the saved revision, not retrospective eligibility.
    pub current_assessment: Option<CurrentKnowledgeAssessmentV1>,
    /// Present only on an authoritative, currently eligible read.
    pub editorial_reference: Option<EditorialKnowledgeReferenceV1>,
}

impl EditorialKnowledgeReferenceV1 {
    /// A content locator, not evidence of publication admission.
    pub fn support_ref_for_dispatch(dispatch_key: &str) -> String {
        format!("verified-knowledge-v1:{dispatch_key}")
    }
}

impl VerifiedKnowledgeRecordV1 {
    pub fn current_editorial_reference(
        &self,
    ) -> Result<Option<EditorialKnowledgeReferenceV1>, Failure> {
        if self.use_state != VerifiedKnowledgeUseV1::CurrentEligible {
            return Ok(None);
        }
        let receipt = &self.receipt;
        let commit = &receipt.commit;
        let evidence = self.evidence.as_ref().ok_or(Failure::ReceiptInvalid)?;
        let claim = &evidence.candidate.claim;
        if self.latest_revision != commit.revision
            || self.superseded_by_revision.is_some()
            || !self
                .current_assessment
                .as_ref()
                .is_some_and(CurrentKnowledgeAssessmentV1::usable)
            || claim.scope != commit.scope
            || claim.claim_key != commit.claim_key
        {
            return Err(Failure::ReceiptInvalid);
        }
        receipt.validate_for(commit, &receipt.dispatch_key)?;
        let receipt_hash =
            owner_content_hash(&serde_json::to_vec(receipt).map_err(|_| Failure::WireInvalid)?);
        Ok(Some(EditorialKnowledgeReferenceV1 {
            support_ref: EditorialKnowledgeReferenceV1::support_ref_for_dispatch(
                &receipt.dispatch_key,
            ),
            scope: commit.scope.clone(),
            claim_key: commit.claim_key.clone(),
            revision: commit.revision,
            receipt_hash,
            source: claim.evidence.source.clone(),
            section_content_hash: claim.evidence.section_content_hash.clone(),
        }))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum VerifiedKnowledgeReadResultV1 {
    NotFound,
    Found { record: VerifiedKnowledgeRecordV1 },
}

pub struct ReadVerifiedKnowledge;

impl Operation for ReadVerifiedKnowledge {
    type Input = VerifiedKnowledgeReadV1;
    type Output = VerifiedKnowledgeReadResultV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        crate::verified_support_contract::contract(
            "knowledge.verified.read",
            "postgres_store",
            &[("input", "knowledge.verified_read")],
            ("output", "knowledge.verified_read_result"),
            Some("postgres.knowledge.verified.read"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::knowledge_model::CalendarIntervalV1;

    #[test]
    fn validity_uses_half_open_utc_calendar_interval() {
        let start = CalendarDateV1 {
            year: 2026,
            month: 12,
            day: 1,
        };
        let end = CalendarDateV1 { day: 8, ..start };
        let validity = ClaimValidityV1::Interval {
            interval: CalendarIntervalV1 {
                start,
                end_exclusive: end,
            },
        };
        assert!(validity_contains(&validity, start));
        assert!(!validity_contains(&validity, end));
        assert!(!validity_contains(&ClaimValidityV1::Unknown, start));
        assert!(validity_contains(&ClaimValidityV1::Timeless, end));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum VerifiedKnowledgeSearchSelectionV1 {
    Current,
    AsOf { utc_seconds: u64 },
}

impl From<VerifiedKnowledgeSearchSelectionV1> for VerifiedKnowledgeSelectionV1 {
    fn from(selection: VerifiedKnowledgeSearchSelectionV1) -> Self {
        match selection {
            VerifiedKnowledgeSearchSelectionV1::Current => Self::Current,
            VerifiedKnowledgeSearchSelectionV1::AsOf { utc_seconds } => Self::AsOf { utc_seconds },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VerifiedKnowledgeSearchV1 {
    pub scope: KnowledgeScopeV1,
    pub schema_key: Option<String>,
    pub subject: Option<EntityRefV1>,
    pub predicate_key: Option<String>,
    pub selection: VerifiedKnowledgeSearchSelectionV1,
    pub after_claim_key: Option<String>,
    #[schemars(range(min = 1, max = MAX_SEARCH_ROWS))]
    pub limit: u16,
}

impl VerifiedKnowledgeSearchV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !self.scope.valid_for(tenant) {
            return Err(Failure::AdmissionDenied);
        }
        if !(1..=MAX_SEARCH_ROWS).contains(&self.limit)
            || [&self.schema_key, &self.predicate_key, &self.after_claim_key]
                .into_iter()
                .flatten()
                .any(|key| !key_valid(key))
            || self.subject.as_ref().is_some_and(|subject| {
                !key_valid(&subject.entity_key) || !key_valid(&subject.entity_type)
            })
            || matches!(self.selection, VerifiedKnowledgeSearchSelectionV1::AsOf { utc_seconds }
                if !(1..=253_402_300_799).contains(&utc_seconds))
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }

    pub fn matches(&self, claim: &KnowledgeClaimV1) -> bool {
        claim.scope == self.scope
            && self
                .schema_key
                .as_ref()
                .is_none_or(|key| key == &claim.schema_key)
            && self
                .subject
                .as_ref()
                .is_none_or(|subject| subject == &claim.subject)
            && self
                .predicate_key
                .as_ref()
                .is_none_or(|key| key == &claim.predicate_key)
            && self
                .after_claim_key
                .as_ref()
                .is_none_or(|key| key < &claim.claim_key)
    }

    pub fn page(
        &self,
        mut hits: Vec<VerifiedKnowledgeSearchHitV1>,
    ) -> Result<VerifiedKnowledgeSearchPageV1, Failure> {
        self.validate(&self.scope.tenant_id)?;
        let limit = usize::from(self.limit);
        if hits.len() > limit + 1
            || hits.iter().any(|hit| {
                !key_valid(&hit.claim_key)
                    || hit.verified_revision == 0
                    || self
                        .after_claim_key
                        .as_ref()
                        .is_some_and(|key| key >= &hit.claim_key)
                    || self
                        .schema_key
                        .as_ref()
                        .is_some_and(|key| key != &hit.schema_key)
                    || self
                        .subject
                        .as_ref()
                        .is_some_and(|subject| subject != &hit.subject)
                    || self
                        .predicate_key
                        .as_ref()
                        .is_some_and(|key| key != &hit.predicate_key)
                    || !matches!(
                        (self.selection, hit.use_state),
                        (
                            VerifiedKnowledgeSearchSelectionV1::Current,
                            VerifiedKnowledgeUseV1::CurrentEligible
                                | VerifiedKnowledgeUseV1::CurrentHeld
                        ) | (
                            VerifiedKnowledgeSearchSelectionV1::AsOf { .. },
                            VerifiedKnowledgeUseV1::Historical
                        )
                    )
            })
            || hits
                .windows(2)
                .any(|pair| pair[0].claim_key >= pair[1].claim_key)
        {
            return Err(Failure::ReceiptInvalid);
        }
        let next_after_claim_key = if hits.len() > limit {
            hits.truncate(limit);
            hits.last().map(|hit| hit.claim_key.clone())
        } else {
            None
        };
        Ok(VerifiedKnowledgeSearchPageV1 {
            hits,
            next_after_claim_key,
        })
    }
}

/// Compact discovery result. Use the exact revision with verified.read to
/// recover the original evidence; never infer evidence from a search hit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VerifiedKnowledgeSearchHitV1 {
    pub claim_key: String,
    pub verified_revision: u64,
    pub schema_key: String,
    pub subject: EntityRefV1,
    pub predicate_key: String,
    pub value: KnowledgeValueV1,
    pub applicability: FactApplicabilityV1,
    pub validity: ClaimValidityV1,
    pub use_state: VerifiedKnowledgeUseV1,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VerifiedKnowledgeSearchPageV1 {
    pub hits: Vec<VerifiedKnowledgeSearchHitV1>,
    pub next_after_claim_key: Option<String>,
}

pub struct SearchVerifiedKnowledge;

impl Operation for SearchVerifiedKnowledge {
    type Input = VerifiedKnowledgeSearchV1;
    type Output = VerifiedKnowledgeSearchPageV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        crate::verified_support_contract::contract(
            "knowledge.verified.search",
            "postgres_store",
            &[("input", "knowledge.verified_search")],
            ("output", "knowledge.verified_search_page"),
            Some("postgres.knowledge.verified.search"),
        )
    }
}

#[cfg(test)]
mod search_tests {
    use super::*;

    fn hit(key: &str) -> VerifiedKnowledgeSearchHitV1 {
        VerifiedKnowledgeSearchHitV1 {
            claim_key: key.into(),
            verified_revision: 1,
            schema_key: "furniture".into(),
            subject: EntityRefV1 {
                entity_key: "table-a".into(),
                entity_type: "table".into(),
            },
            predicate_key: "material".into(),
            value: KnowledgeValueV1::Text {
                value: "oak".into(),
            },
            applicability: FactApplicabilityV1::Global,
            validity: ClaimValidityV1::Timeless,
            use_state: VerifiedKnowledgeUseV1::CurrentEligible,
        }
    }

    #[test]
    fn search_page_has_exact_cursor_and_rejects_foreign_or_revoked_hits() {
        let first = hit("a");
        let second = hit("b");
        let mut query = VerifiedKnowledgeSearchV1 {
            scope: KnowledgeScopeV1 {
                tenant_id: "tenant".into(),
                site_key: "catalog".into(),
                topic_key: "furniture".into(),
            },
            schema_key: Some(first.schema_key.clone()),
            subject: Some(first.subject.clone()),
            predicate_key: Some(first.predicate_key.clone()),
            selection: VerifiedKnowledgeSearchSelectionV1::Current,
            after_claim_key: None,
            limit: 1,
        };
        let page = query.page(vec![first.clone(), second.clone()]).unwrap();
        assert_eq!(page.hits, vec![first.clone()]);
        assert_eq!(page.next_after_claim_key.as_deref(), Some("a"));
        assert_eq!(
            query.page(vec![second.clone(), first.clone()]),
            Err(Failure::ReceiptInvalid)
        );
        let mut revoked = second.clone();
        revoked.use_state = VerifiedKnowledgeUseV1::Revoked;
        assert_eq!(query.page(vec![revoked]), Err(Failure::ReceiptInvalid));
        let mut foreign = second.clone();
        foreign.subject.entity_key = "table-b".into();
        assert_eq!(query.page(vec![foreign]), Err(Failure::ReceiptInvalid));
        query.after_claim_key = page.next_after_claim_key;
        assert_eq!(query.page(vec![first]), Err(Failure::ReceiptInvalid));
        let page = query.page(vec![second.clone()]).unwrap();
        assert_eq!(page.hits, vec![second]);
        assert_eq!(page.next_after_claim_key, None);
    }
}
