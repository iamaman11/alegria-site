//! Four independent CMS contracts. The pure check authenticates neither a
//! reviewer nor a database row. PG-owned request, commit and selection must
//! independently corroborate current scope, revision, request and receipt.
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use editorial_domain::review_decision::{validate_human_reviewer, HumanReviewDecision};
use operation_protocol::{
    ArtifactSchema, EffectId, IdempotencyPolicy, Operation, OperationContract, OperationRef,
    OwnerPureOperation,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::owner_pure_operations::{
    EditorialNormalizedRevisionV1, EditorialPageAdmissibilityOutputV1,
    EditorialPageAdmissibilityStatusV1, NormalizeEditorialDraft,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CmsReviewRequestInputV1 {
    pub revision: EditorialNormalizedRevisionV1,
    pub assessment: EditorialPageAdmissibilityOutputV1,
}

/// Exact candidate identity, including a hash of the full canonical revision
/// DTO (not just its Markdown body). PostgreSQL must match the stored revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CmsRevisionIdentityV1 {
    pub page_node_key: String,
    pub revision_id: String,
    pub draft_key: String,
    pub revision_hash: String,
}

/// A locator for an independently persisted request, not authorization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CmsReviewRequestV1 {
    pub request_key: String,
    pub candidate: CmsRevisionIdentityV1,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CmsEditorDecisionV1 {
    pub request_key: String,
    pub candidate: CmsRevisionIdentityV1,
    pub actor_role: String,
    pub decision: HumanReviewDecision,
    pub reason: String,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CmsDecisionCheckInputV1 {
    pub request: CmsReviewRequestV1,
    pub decision: CmsEditorDecisionV1,
}

/// Conditional structural check only. No authenticated-human or approved
/// publication bit is carried across this boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CmsCheckedDecisionV1 {
    pub request: CmsReviewRequestV1,
    pub decision: CmsEditorDecisionV1,
}

/// Only an independently authenticated PG owner may return this receipt as
/// evidence. Caller-authored copies must be matched to immutable stored bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CmsDecisionReceiptV1 {
    pub checked: CmsCheckedDecisionV1,
    pub decision_key: String,
    pub decided_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CmsApprovedRevisionInputV1 {
    pub revision: EditorialNormalizedRevisionV1,
    pub decision: CmsDecisionReceiptV1,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CmsApprovedRevisionV1 {
    pub revision: EditorialNormalizedRevisionV1,
    pub decision: CmsDecisionReceiptV1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CmsReviewFailureV1 {
    InvalidInput,
    InvalidRevision,
    AssessmentNotEligible,
    IdentityMismatch,
    InvalidDecision,
    ApprovalRequired,
    AuthorityMissing,
    StaleRevision,
    ReceiptMismatch,
    PersistenceUnavailable,
}

impl operation_protocol::OwnerFailureSchema for CmsReviewFailureV1 {
    const SCHEMA_ID: &'static str = "cms.review_failure";
    const SCHEMA_REVISION: u32 = 1;
}

impl operation_protocol::owner_failure_diagnostic::PublicOwnerFailure for CmsReviewFailureV1 {
    fn public_code(&self) -> &'static str {
        match self {
            Self::InvalidInput => "cms.review.invalid_input",
            Self::InvalidRevision => "cms.review.invalid_revision",
            Self::AssessmentNotEligible => "cms.review.assessment_not_eligible",
            Self::IdentityMismatch => "cms.review.identity_mismatch",
            Self::InvalidDecision => "cms.review.invalid_decision",
            Self::ApprovalRequired => "cms.review.approval_required",
            Self::AuthorityMissing => "cms.review.authority_missing",
            Self::StaleRevision => "cms.review.stale_revision",
            Self::ReceiptMismatch => "cms.review.receipt_mismatch",
            Self::PersistenceUnavailable => "cms.review.persistence_unavailable",
        }
    }
}

impl fmt::Display for CmsReviewFailureV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::InvalidInput => "invalid CMS input or port set",
            Self::InvalidRevision => "revision is not the exact normalized draft",
            Self::AssessmentNotEligible => "revision is not conditionally eligible for review",
            Self::IdentityMismatch => "request, page, revision or full content identity differs",
            Self::InvalidDecision => "invalid human review decision",
            Self::ApprovalRequired => "the selected decision is not approval",
            Self::AuthorityMissing => "independent CMS authority missing",
            Self::StaleRevision => "stored candidate or review is stale",
            Self::ReceiptMismatch => "stored CMS receipt differs",
            Self::PersistenceUnavailable => "CMS persistence unavailable",
        };
        f.write_str(message)
    }
}

impl std::error::Error for CmsReviewFailureV1 {}

fn schema(id: &str) -> ArtifactSchema {
    ArtifactSchema {
        id: id.into(),
        revision: 1,
    }
}

fn contract(
    id: &str,
    owner: &str,
    inputs: &[(&str, &str)],
    output: (&str, &str),
    effect: Option<&str>,
) -> OperationContract {
    OperationContract {
        reference: OperationRef {
            id: id.into(),
            revision: 1,
        },
        owner: owner.into(),
        inputs: inputs
            .iter()
            .map(|(port, artifact)| ((*port).into(), schema(artifact)))
            .collect::<BTreeMap<_, _>>(),
        outputs: BTreeMap::from([(output.0.into(), schema(output.1))]),
        invalidates: BTreeSet::new(),
        effects: effect.into_iter().map(EffectId::from).collect(),
        idempotency: if effect.is_some() {
            IdempotencyPolicy::AtMostOnce
        } else {
            IdempotencyPolicy::Pure
        },
    }
}

/// Same canonical document identity as the existing CMS publication adapter.
pub fn cms_document_id(page_node_key: &str) -> String {
    primitives::hash::artifact_key("cms_document", &[page_node_key])
}

pub struct RequestCmsReview;

impl Operation for RequestCmsReview {
    type Input = CmsReviewRequestInputV1;
    type Output = CmsReviewRequestV1;
    type Failure = CmsReviewFailureV1;

    fn contract() -> OperationContract {
        contract(
            "cms.review.request",
            "postgres_store",
            &[
                ("revision", "editorial.revision"),
                ("assessment", "editorial.admissibility"),
            ],
            ("request", "cms.review_request"),
            Some("postgres.cms.review.request"),
        )
    }
}

pub struct CheckCmsReviewDecision;

impl Operation for CheckCmsReviewDecision {
    type Input = CmsDecisionCheckInputV1;
    type Output = CmsCheckedDecisionV1;
    type Failure = CmsReviewFailureV1;

    fn contract() -> OperationContract {
        contract(
            "cms.review.decision.check",
            "seo_steps",
            &[
                ("request", "cms.review_request"),
                ("decision", "cms.editor_decision"),
            ],
            ("decision", "cms.checked_decision"),
            None,
        )
    }
}

pub struct CommitCmsReviewDecision;

impl Operation for CommitCmsReviewDecision {
    type Input = CmsCheckedDecisionV1;
    type Output = CmsDecisionReceiptV1;
    type Failure = CmsReviewFailureV1;

    fn contract() -> OperationContract {
        contract(
            "cms.review.decision.commit",
            "postgres_store",
            &[("decision", "cms.checked_decision")],
            ("receipt", "cms.decision_receipt"),
            Some("postgres.cms.review.decision.commit"),
        )
    }
}

pub struct SelectCmsApprovedRevision;

impl Operation for SelectCmsApprovedRevision {
    type Input = CmsApprovedRevisionInputV1;
    type Output = CmsApprovedRevisionV1;
    type Failure = CmsReviewFailureV1;

    fn contract() -> OperationContract {
        contract(
            "cms.approved_revision.select",
            "postgres_store",
            &[
                ("revision", "editorial.revision"),
                ("decision", "cms.decision_receipt"),
            ],
            ("approved", "cms.approved_revision"),
            Some("postgres.cms.approved_revision.read"),
        )
    }
}

fn valid_identity(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

fn valid_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn validate_candidate(candidate: &CmsRevisionIdentityV1) -> Result<(), CmsReviewFailureV1> {
    if !valid_identity(&candidate.page_node_key)
        || !valid_identity(&candidate.revision_id)
        || !valid_identity(&candidate.draft_key)
        || !valid_hash(&candidate.revision_hash)
    {
        return Err(CmsReviewFailureV1::InvalidRevision);
    }
    Ok(())
}

pub fn validate_normalized_revision(
    revision: &EditorialNormalizedRevisionV1,
) -> Result<(), CmsReviewFailureV1> {
    let recomputed = NormalizeEditorialDraft::evaluate(&revision.normalized)
        .map_err(|_| CmsReviewFailureV1::InvalidRevision)?;
    if &recomputed != revision {
        return Err(CmsReviewFailureV1::InvalidRevision);
    }
    Ok(())
}

/// Preflight only. The supplied ED-05 assessment is conditional and is not
/// proof of the current persisted revision, Truth snapshot or DB readiness.
pub fn prepare_review_candidate(
    input: &CmsReviewRequestInputV1,
    revision_hash: String,
) -> Result<CmsRevisionIdentityV1, CmsReviewFailureV1> {
    validate_normalized_revision(&input.revision)?;
    let assessment = &input.assessment;
    if assessment.status != EditorialPageAdmissibilityStatusV1::ConditionallyEligible
        || !assessment.issues.is_empty()
    {
        return Err(CmsReviewFailureV1::AssessmentNotEligible);
    }
    if assessment.page_node_key != input.revision.normalized.page_node_key {
        return Err(CmsReviewFailureV1::IdentityMismatch);
    }
    let identity = CmsRevisionIdentityV1 {
        page_node_key: assessment.page_node_key.clone(),
        revision_id: assessment.revision_id.clone(),
        draft_key: input.revision.normalized.draft_key.clone(),
        revision_hash,
    };
    validate_candidate(&identity)?;
    Ok(identity)
}

impl OwnerPureOperation for CheckCmsReviewDecision {
    fn evaluate(input: &Self::Input) -> Result<Self::Output, Self::Failure> {
        validate_candidate(&input.request.candidate)?;
        validate_candidate(&input.decision.candidate)?;
        let decision = &input.decision;
        if !valid_identity(&input.request.request_key)
            || decision.request_key != input.request.request_key
            || decision.candidate != input.request.candidate
        {
            return Err(CmsReviewFailureV1::IdentityMismatch);
        }
        if !valid_identity(&decision.actor_role)
            || !valid_identity(&decision.source)
            || decision.reason.len() > 8192
            || decision.reason.contains('\0')
            || validate_human_reviewer(
                &decision.candidate.page_node_key,
                &decision.candidate.revision_id,
                &decision.actor_role,
            )
            .is_err()
        {
            return Err(CmsReviewFailureV1::InvalidDecision);
        }
        Ok(CmsCheckedDecisionV1 {
            request: input.request.clone(),
            decision: decision.clone(),
        })
    }
}

/// The PG commit must repeat the pure validation. A checked DTO does not
/// confer the caller's claimed actor role or prove that the request is current.
pub fn validate_checked_decision(checked: &CmsCheckedDecisionV1) -> Result<(), CmsReviewFailureV1> {
    let evaluated = CheckCmsReviewDecision::evaluate(&CmsDecisionCheckInputV1 {
        request: checked.request.clone(),
        decision: checked.decision.clone(),
    })?;
    if &evaluated != checked {
        return Err(CmsReviewFailureV1::InvalidDecision);
    }
    Ok(())
}

/// Preflight the selection's exact full-revision binding. The PG reader still
/// must verify the latest stored decision, current eligibility and receipt.
pub fn validate_selection(
    input: &CmsApprovedRevisionInputV1,
    revision_hash: &str,
) -> Result<(), CmsReviewFailureV1> {
    validate_normalized_revision(&input.revision)?;
    validate_checked_decision(&input.decision.checked)?;
    let receipt = &input.decision;
    if !valid_identity(&receipt.decision_key) || !valid_identity(&receipt.decided_at) {
        return Err(CmsReviewFailureV1::ReceiptMismatch);
    }
    if receipt.checked.decision.decision != HumanReviewDecision::Approved {
        return Err(CmsReviewFailureV1::ApprovalRequired);
    }
    let candidate = &receipt.checked.request.candidate;
    if candidate.page_node_key != input.revision.normalized.page_node_key
        || candidate.draft_key != input.revision.normalized.draft_key
        || candidate.revision_hash != revision_hash
    {
        return Err(CmsReviewFailureV1::IdentityMismatch);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use operation_protocol::ContractCatalog;

    fn decision() -> CmsDecisionCheckInputV1 {
        let candidate = CmsRevisionIdentityV1 {
            page_node_key: "page".into(),
            revision_id: "revision-2".into(),
            draft_key: "draft-2".into(),
            revision_hash: "a".repeat(64),
        };
        CmsDecisionCheckInputV1 {
            request: CmsReviewRequestV1 {
                request_key: "request".into(),
                candidate: candidate.clone(),
            },
            decision: CmsEditorDecisionV1 {
                request_key: "request".into(),
                candidate,
                actor_role: "editor".into(),
                decision: HumanReviewDecision::Approved,
                reason: "checked".into(),
                source: "cms".into(),
            },
        }
    }

    #[test]
    fn all_four_contracts_are_independent_with_exact_artifact_ports() {
        let mut catalog = ContractCatalog::default();
        catalog.register::<RequestCmsReview>().unwrap();
        catalog.register::<CheckCmsReviewDecision>().unwrap();
        catalog.register::<CommitCmsReviewDecision>().unwrap();
        catalog.register::<SelectCmsApprovedRevision>().unwrap();
        assert_eq!(catalog.contracts().count(), 4);
        let request = RequestCmsReview::contract();
        let check = CheckCmsReviewDecision::contract();
        let commit = CommitCmsReviewDecision::contract();
        let select = SelectCmsApprovedRevision::contract();
        assert_eq!(request.inputs.len(), 2);
        assert_eq!(
            request.outputs[&"request".into()],
            check.inputs[&"request".into()]
        );
        assert_eq!(
            check.outputs[&"decision".into()],
            commit.inputs[&"decision".into()]
        );
        assert_eq!(
            commit.outputs[&"receipt".into()],
            select.inputs[&"decision".into()]
        );
        assert!(check.effects.is_empty());
        for effect in [request, commit, select] {
            assert_eq!(effect.owner.0, "postgres_store");
            assert_eq!(effect.effects.len(), 1);
            assert_eq!(effect.idempotency, IdempotencyPolicy::AtMostOnce);
        }
    }

    #[test]
    fn pure_check_preserves_decision_and_refuses_substituted_identity() {
        let original = decision();
        let checked = CheckCmsReviewDecision::evaluate(&original).unwrap();
        assert_eq!(checked.decision, original.decision);
        assert!(validate_checked_decision(&checked).is_ok());
        let mut changed = original.clone();
        changed.decision.candidate.revision_hash = "b".repeat(64);
        assert_eq!(
            CheckCmsReviewDecision::evaluate(&changed),
            Err(CmsReviewFailureV1::IdentityMismatch)
        );
        let mut changed = original.clone();
        changed.decision.candidate.revision_id = "old-revision".into();
        assert_eq!(
            CheckCmsReviewDecision::evaluate(&changed),
            Err(CmsReviewFailureV1::IdentityMismatch)
        );
        let mut changed = original;
        changed.decision.actor_role = "seo_system".into();
        assert_eq!(
            CheckCmsReviewDecision::evaluate(&changed),
            Err(CmsReviewFailureV1::InvalidDecision)
        );
        let mut forged = checked;
        forged.decision.request_key = "unrelated".into();
        assert_eq!(
            validate_checked_decision(&forged),
            Err(CmsReviewFailureV1::IdentityMismatch)
        );
    }

    #[test]
    fn blocked_and_reopened_are_preserved_not_promoted_to_approval() {
        for value in [HumanReviewDecision::Blocked, HumanReviewDecision::Reopened] {
            let mut input = decision();
            input.decision.decision = value;
            let checked = CheckCmsReviewDecision::evaluate(&input).unwrap();
            assert_eq!(checked.decision.decision, value);
        }
    }
}
