//! Shared strict Publishing wire contracts. Effect declarations are not
//! installed routes or authority to write files, activate a CDN or publish.
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use operation_protocol::{
    ArtifactSchema, EffectId, IdempotencyPolicy, Operation, OperationContract, OperationRef,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::cms_review_contracts::{CmsApprovedRevisionV1, CmsRevisionIdentityV1};
use crate::owner_pure_operations::EditorialContractEvidenceV1;

/// A bounded text release from the existing static builder. Every file's
/// content is checked against its digest; paths are relative to the release.
/// No caller-supplied filesystem destination or deployment URL is admitted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RenderedReleaseFileV1 {
    pub relative_path: String,
    pub content: String,
    pub content_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReleasePreviewPageV1 {
    pub page_node_key: String,
    pub revision_id: String,
    pub canonical_url_path: String,
    pub relative_path: String,
    pub required_link_paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RenderedCandidateV1 {
    pub revision: CmsRevisionIdentityV1,
    pub decision_key: String,
    pub scope_signature: String,
    pub builder_version: String,
    pub base_url: String,
    pub files: Vec<RenderedReleaseFileV1>,
    pub pages: Vec<ReleasePreviewPageV1>,
}

/// The materialization key is a locator, not evidence that the file exists.
/// An effect owner must independently read and verify the immutable release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReleaseArtifactV1 {
    pub candidate: RenderedCandidateV1,
    pub candidate_hash: String,
    pub materialization_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PreviewDiagnosticV1 {
    pub code: String,
    pub next_action: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PreviewStatusV1 {
    ConditionallyReady,
    Blocked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PreviewAssessmentV1 {
    pub candidate_hash: String,
    pub materialization_key: String,
    pub status: PreviewStatusV1,
    pub evidence_basis: EditorialContractEvidenceV1,
    pub diagnostics: Vec<PreviewDiagnosticV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReleaseCheckInputV1 {
    pub approved: CmsApprovedRevisionV1,
    pub artifact: ReleaseArtifactV1,
    pub preview: PreviewAssessmentV1,
}

/// An independently stored release admission, bound to the exact candidate,
/// current CMS decision and target scope. A copy supplied by a caller alone
/// cannot authorize the activation of a release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReleaseAdmissionV1 {
    pub admission_key: String,
    pub revision: CmsRevisionIdentityV1,
    pub decision_key: String,
    pub scope_signature: String,
    pub candidate_hash: String,
    pub materialization_key: String,
    pub checked_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReleaseDeliverInputV1 {
    pub admission: ReleaseAdmissionV1,
    pub artifact: ReleaseArtifactV1,
}

/// Activation is not a public-readback verification. A separate owner
/// operation must establish observed HTTPS bytes and final durable state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeliveryReceiptV1 {
    pub delivery_key: String,
    pub admission: ReleaseAdmissionV1,
    pub release_key: String,
    pub activated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReleaseVerifyInputV1 {
    pub delivery: DeliveryReceiptV1,
    pub artifact: ReleaseArtifactV1,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VerifiedReleaseV1 {
    pub release_key: String,
    pub scope_signature: String,
    pub revision: CmsRevisionIdentityV1,
    pub candidate_hash: String,
    pub verification_key: String,
    pub verified_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PublicFileObservationV1 {
    pub relative_path: String,
    pub content_hash: String,
    pub byte_len: u64,
    pub http_status: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReleaseVerificationV1 {
    pub delivery_key: String,
    pub release: VerifiedReleaseV1,
    pub observations: Vec<PublicFileObservationV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReleaseRollbackInputV1 {
    pub delivery: DeliveryReceiptV1,
    pub previous: VerifiedReleaseV1,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RollbackReceiptV1 {
    pub rollback_key: String,
    pub superseded_delivery_key: String,
    pub restored: VerifiedReleaseV1,
    pub verified_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PublishingSourceChangeV1 {
    pub changed_dependency_keys: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PublishedPageLineageV1 {
    pub page_node_key: String,
    pub revision_id: String,
    pub dependency_keys: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PublishingArtifactLineageV1 {
    pub pages: Vec<PublishedPageLineageV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PublishingRebuildInputV1 {
    pub change: PublishingSourceChangeV1,
    pub lineage: PublishingArtifactLineageV1,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PublishingPageImpactV1 {
    pub page_node_key: String,
    pub revision_id: String,
    pub matched_dependencies: Vec<String>,
    pub trigger_type: String,
    pub priority: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PublishingRebuildImpactV1 {
    pub impacts: Vec<PublishingPageImpactV1>,
    pub evidence_basis: EditorialContractEvidenceV1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PublishingFailureV1 {
    InvalidInput,
    InputTooLarge,
    InvalidPath,
    IdentityMismatch,
    ContentMismatch,
    AuthorityMissing,
    StaleRelease,
    StorageUnavailable,
    DeliveryUnavailable,
    ReadbackMismatch,
}

impl fmt::Display for PublishingFailureV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "publishing: {:?}", self)
    }
}

impl std::error::Error for PublishingFailureV1 {}

pub fn publishing_contract(
    id: &str,
    owner: &str,
    inputs: &[(&str, &str)],
    output: (&str, &str),
    effect: Option<&str>,
) -> OperationContract {
    let schema = |id: &str| ArtifactSchema {
        id: id.into(),
        revision: 1,
    };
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

pub struct RenderPublishingCandidate;

impl Operation for RenderPublishingCandidate {
    type Input = CmsApprovedRevisionV1;
    type Output = RenderedCandidateV1;
    type Failure = PublishingFailureV1;

    fn contract() -> OperationContract {
        publishing_contract(
            "publishing.render_candidate",
            "publication_runtime",
            &[("approved", "cms.approved_revision")],
            ("candidate", "publishing.rendered_candidate"),
            Some("publication.render"),
        )
    }
}

pub struct MaterializePublishingArtifact;

impl Operation for MaterializePublishingArtifact {
    type Input = RenderedCandidateV1;
    type Output = ReleaseArtifactV1;
    type Failure = PublishingFailureV1;

    fn contract() -> OperationContract {
        publishing_contract(
            "publishing.artifact.materialize",
            "publication_runtime",
            &[("candidate", "publishing.rendered_candidate")],
            ("artifact", "publishing.release_artifact"),
            Some("publication.materialize"),
        )
    }
}

pub struct CheckPublishingRelease;

impl Operation for CheckPublishingRelease {
    type Input = ReleaseCheckInputV1;
    type Output = ReleaseAdmissionV1;
    type Failure = PublishingFailureV1;

    fn contract() -> OperationContract {
        publishing_contract(
            "publishing.release.check",
            "postgres_store",
            &[
                ("approved", "cms.approved_revision"),
                ("artifact", "publishing.release_artifact"),
                ("preview", "publishing.preview_assessment"),
            ],
            ("admission", "publishing.release_admission"),
            Some("postgres.publication.admission"),
        )
    }
}

pub struct DeliverPublishingRelease;

impl Operation for DeliverPublishingRelease {
    type Input = ReleaseDeliverInputV1;
    type Output = DeliveryReceiptV1;
    type Failure = PublishingFailureV1;

    fn contract() -> OperationContract {
        publishing_contract(
            "publishing.release.deliver",
            "publication_runtime",
            &[
                ("admission", "publishing.release_admission"),
                ("artifact", "publishing.release_artifact"),
            ],
            ("delivery", "publishing.delivery_receipt"),
            Some("publication.deliver"),
        )
    }
}

pub struct VerifyPublishingRelease;

impl Operation for VerifyPublishingRelease {
    type Input = ReleaseVerifyInputV1;
    type Output = ReleaseVerificationV1;
    type Failure = PublishingFailureV1;

    fn contract() -> OperationContract {
        publishing_contract(
            "publishing.release.verify",
            "publication_runtime",
            &[
                ("delivery", "publishing.delivery_receipt"),
                ("artifact", "publishing.release_artifact"),
            ],
            ("proof", "publishing.release_verification"),
            Some("publication.readback"),
        )
    }
}

pub struct RollbackPublishingRelease;

impl Operation for RollbackPublishingRelease {
    type Input = ReleaseRollbackInputV1;
    type Output = RollbackReceiptV1;
    type Failure = PublishingFailureV1;

    fn contract() -> OperationContract {
        publishing_contract(
            "publishing.release.rollback",
            "publication_runtime",
            &[
                ("delivery", "publishing.delivery_receipt"),
                ("previous", "publishing.verified_release"),
            ],
            ("receipt", "publishing.rollback_receipt"),
            Some("publication.rollback"),
        )
    }
}
