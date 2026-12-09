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

impl RenderedReleaseFileV1 {
    pub fn from_text(relative_path: String, content: String) -> Self {
        let content_hash = operation_protocol::owner_content_hash(content.as_bytes());
        Self {
            relative_path,
            content,
            content_hash,
        }
    }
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

/// Exact link evidence from a particular HTTPS-verified publication.
/// A target denotes a page in the same rendered release, not an arbitrary URL.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PublishedLinkTargetV1 {
    pub page_node_key: String,
    pub revision_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PublishedMediaFileV1 {
    pub relative_path: String,
    pub content_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PublishedPageLinksV1 {
    pub page_node_key: String,
    pub revision_id: String,
    pub canonical_url_path: String,
    pub html_sha256: String,
    pub targets: Vec<PublishedLinkTargetV1>,
    /// Exact inline CSS text extracted from corroborated public HTML.
    pub inline_style_hashes: Vec<String>,
    /// Referenced release files with independently corroborated bytes.
    pub media_files: Vec<PublishedMediaFileV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PublishedReleaseLinksV1 {
    pub delivery_key: String,
    pub verification_key: String,
    pub candidate_hash: String,
    pub origin: String,
    pub pages: Vec<PublishedPageLinksV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReleaseRollbackInputV1 {
    pub delivery: DeliveryReceiptV1,
    pub previous: ReleaseVerificationV1,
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
    BrowserUnavailable,
    BrowserDriverUnavailable,
    BrowserNotInstalled,
    BrowserSandboxUnavailable,
    BrowserProtocolMismatch,
    BrowserTimedOut,
    BrowserNavigationFailed,
    BrowserMeasurementFailed,
    BrowserCleanupFailed,
    BrowserNetworkNotAdmitted,
    BrowserNetworkCaptureFailed,
    BrowserDnsUnavailable,
    BrowserUnsafeDestination,
    BrowserTlsPeerMismatch,
    BrowserRobotsDenied,
    BrowserNetworkBudgetExceeded,
    BrowserRedirectRejected,
    BrowserResponseRejected,
    BrowserContentIntegrityFailed,
}

impl fmt::Display for PublishingFailureV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "publishing: {:?}", self)
    }
}

impl std::error::Error for PublishingFailureV1 {}

impl From<media_asset_contracts::MediaFailureV1> for PublishingFailureV1 {
    fn from(error: media_asset_contracts::MediaFailureV1) -> Self {
        use media_asset_contracts::MediaFailureV1 as Media;
        match error {
            Media::InvalidInput => Self::InvalidInput,
            Media::InputTooLarge => Self::InputTooLarge,
            Media::InvalidPath => Self::InvalidPath,
            Media::IdentityMismatch => Self::IdentityMismatch,
            Media::ContentMismatch => Self::ContentMismatch,
            Media::StorageUnavailable => Self::StorageUnavailable,
            Media::ReadbackMismatch => Self::ReadbackMismatch,
        }
    }
}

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

pub fn publishing_key(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 512
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn relative_path(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 1024
        && !value.contains(['\\', ':', '?', '#', '%', '<', '>', '"', '|', '*'])
        && !value.chars().any(|c| c.is_control() || c.is_whitespace())
        && value.split('/').all(|segment| {
            !segment.is_empty()
                && segment != "."
                && segment != ".."
                && !segment.ends_with('.')
                && !segment.eq_ignore_ascii_case(".alegria_static_site")
                && !reserved_device_name(segment)
        })
}

fn reserved_device_name(segment: &str) -> bool {
    let stem = segment
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || stem.strip_prefix("COM").is_some_and(device_number)
        || stem.strip_prefix("LPT").is_some_and(device_number)
}

fn device_number(value: &str) -> bool {
    matches!(
        value,
        "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
    )
}

fn page_path(canonical: &str) -> Option<String> {
    if canonical == "/" {
        return Some("index.html".into());
    }
    let path = canonical.strip_prefix('/')?.trim_end_matches('/');
    relative_path(path).then(|| format!("{path}/index.html"))
}

fn safe_origin(value: &str) -> bool {
    value.strip_prefix("https://").is_some_and(|host| {
        !host.is_empty()
            && host.len() <= 253
            && host.contains('.')
            && host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
    })
}

const MAX_FILES: usize = 1024;

/// Content and identity preflight only. No filesystem, provider or SQL authority.
pub fn validate_rendered_candidate(
    candidate: &RenderedCandidateV1,
) -> Result<(), PublishingFailureV1> {
    use PublishingFailureV1 as F;
    if !publishing_key(&candidate.revision.page_node_key)
        || !publishing_key(&candidate.revision.revision_id)
        || !publishing_key(&candidate.revision.draft_key)
        || !digest(&candidate.revision.revision_hash)
        || !publishing_key(&candidate.decision_key)
        || !publishing_key(&candidate.scope_signature)
        || !publishing_key(&candidate.builder_version)
        || !safe_origin(&candidate.base_url)
        || candidate.files.is_empty()
        || candidate.pages.is_empty()
        || candidate.files.len() > MAX_FILES
        || candidate.pages.len() > MAX_FILES
    {
        return Err(F::InvalidInput);
    }
    let mut files = BTreeSet::new();
    let mut casefold = BTreeSet::new();
    for file in &candidate.files {
        if !relative_path(&file.relative_path)
            || !casefold.insert(file.relative_path.to_ascii_lowercase())
        {
            return Err(F::InvalidPath);
        }
        if operation_protocol::owner_content_hash(file.content.as_bytes()) != file.content_hash {
            return Err(F::ContentMismatch);
        }
        files.insert(file.relative_path.as_str());
    }
    for path in &casefold {
        for (offset, _) in path.match_indices('/') {
            if casefold.contains(&path[..offset]) {
                return Err(F::InvalidPath);
            }
        }
    }
    let mut ids = BTreeSet::new();
    let mut paths = BTreeSet::new();
    let mut contains_approved = false;
    for page in &candidate.pages {
        if !publishing_key(&page.page_node_key)
            || !publishing_key(&page.revision_id)
            || !ids.insert(&page.page_node_key)
            || !paths.insert(page.relative_path.as_str())
            || page_path(&page.canonical_url_path).as_deref() != Some(page.relative_path.as_str())
            || page.required_link_paths.len() > MAX_FILES
        {
            return Err(F::IdentityMismatch);
        }
        if page.page_node_key == candidate.revision.page_node_key {
            if page.revision_id != candidate.revision.revision_id {
                return Err(F::IdentityMismatch);
            }
            contains_approved = true;
        }
        if !files.contains(page.relative_path.as_str()) {
            return Err(F::ContentMismatch);
        }
        let mut required = BTreeSet::new();
        for path in &page.required_link_paths {
            if page_path(path).is_none() || !required.insert(path.as_str()) {
                return Err(F::InvalidPath);
            }
        }
    }
    if !contains_approved
        || files
            .iter()
            .any(|path| path.ends_with(".html") && !paths.contains(path))
    {
        return Err(F::IdentityMismatch);
    }
    Ok(())
}

pub fn validate_release_artifact(input: &ReleaseArtifactV1) -> Result<(), PublishingFailureV1> {
    use PublishingFailureV1 as F;
    if !publishing_key(&input.materialization_key) {
        return Err(F::InvalidInput);
    }
    if crate::operation_owner_schema_json::publishing_candidate_hash(&input.candidate)?
        != input.candidate_hash
    {
        return Err(F::ContentMismatch);
    }
    validate_rendered_candidate(&input.candidate)
}

/// A supplied approval is only a typed locator. A native owner must resolve
/// the exact durable current approval from PostgreSQL before rendering.
pub fn validate_publishing_approval(
    approved: &CmsApprovedRevisionV1,
) -> Result<(), PublishingFailureV1> {
    use crate::cms_review_contracts::{validate_selection, CmsApprovedRevisionInputV1};
    use crate::operation_owner_schema_json::cms_revision_hash;
    let hash =
        cms_revision_hash(&approved.revision).map_err(|_| PublishingFailureV1::IdentityMismatch)?;
    validate_selection(
        &CmsApprovedRevisionInputV1 {
            revision: approved.revision.clone(),
            decision: approved.decision.clone(),
        },
        &hash,
    )
    .map_err(|_| PublishingFailureV1::AuthorityMissing)
}

pub fn validate_release_check(input: &ReleaseCheckInputV1) -> Result<(), PublishingFailureV1> {
    use PublishingFailureV1 as F;
    validate_publishing_approval(&input.approved)?;
    validate_release_artifact(&input.artifact)?;
    let candidate = &input.artifact.candidate;
    if candidate.revision != input.approved.decision.checked.request.candidate
        || candidate.decision_key != input.approved.decision.decision_key
        || input.preview.candidate_hash != input.artifact.candidate_hash
        || input.preview.materialization_key != input.artifact.materialization_key
    {
        return Err(F::IdentityMismatch);
    }
    if input.preview.status != PreviewStatusV1::ConditionallyReady
        || !input.preview.diagnostics.is_empty()
    {
        return Err(F::AuthorityMissing);
    }
    Ok(())
}

fn validate_admission(admission: &ReleaseAdmissionV1) -> Result<(), PublishingFailureV1> {
    use PublishingFailureV1 as F;
    if !publishing_key(&admission.admission_key)
        || !publishing_key(&admission.revision.page_node_key)
        || !publishing_key(&admission.revision.revision_id)
        || !publishing_key(&admission.revision.draft_key)
        || !digest(&admission.revision.revision_hash)
        || !publishing_key(&admission.decision_key)
        || !publishing_key(&admission.scope_signature)
        || !digest(&admission.candidate_hash)
        || !publishing_key(&admission.materialization_key)
        || !publishing_key(&admission.checked_at)
    {
        return Err(F::InvalidInput);
    }
    Ok(())
}

fn validate_admission_artifact(
    admission: &ReleaseAdmissionV1,
    artifact: &ReleaseArtifactV1,
) -> Result<(), PublishingFailureV1> {
    use PublishingFailureV1 as F;
    validate_admission(admission)?;
    validate_release_artifact(artifact)?;
    if admission.revision != artifact.candidate.revision
        || admission.decision_key != artifact.candidate.decision_key
        || admission.scope_signature != artifact.candidate.scope_signature
        || admission.candidate_hash != artifact.candidate_hash
        || admission.materialization_key != artifact.materialization_key
    {
        return Err(F::IdentityMismatch);
    }
    Ok(())
}

pub fn validate_release_delivery(input: &ReleaseDeliverInputV1) -> Result<(), PublishingFailureV1> {
    validate_admission_artifact(&input.admission, &input.artifact)
}

fn validate_delivery_receipt(delivery: &DeliveryReceiptV1) -> Result<(), PublishingFailureV1> {
    validate_admission(&delivery.admission)?;
    if !publishing_key(&delivery.delivery_key)
        || !publishing_key(&delivery.release_key)
        || !publishing_key(&delivery.activated_at)
    {
        return Err(PublishingFailureV1::InvalidInput);
    }
    Ok(())
}

pub fn validate_release_verification(
    input: &ReleaseVerifyInputV1,
) -> Result<(), PublishingFailureV1> {
    validate_delivery_receipt(&input.delivery)?;
    validate_admission_artifact(&input.delivery.admission, &input.artifact)
}

pub fn validate_release_rollback(
    input: &ReleaseRollbackInputV1,
) -> Result<(), PublishingFailureV1> {
    use PublishingFailureV1 as F;
    validate_delivery_receipt(&input.delivery)?;
    let previous = &input.previous.release;
    if !publishing_key(&input.previous.delivery_key)
        || !publishing_key(&previous.release_key)
        || !publishing_key(&previous.verification_key)
        || !publishing_key(&previous.verified_at)
        || !publishing_key(&previous.revision.page_node_key)
        || !publishing_key(&previous.revision.revision_id)
        || !publishing_key(&previous.revision.draft_key)
        || !digest(&previous.revision.revision_hash)
        || !digest(&previous.candidate_hash)
        || input.previous.observations.is_empty()
        || input.previous.observations.len() > MAX_FILES
    {
        return Err(F::InvalidInput);
    }
    if previous.scope_signature != input.delivery.admission.scope_signature
        || previous.release_key == input.delivery.release_key
        || input.previous.delivery_key == input.delivery.delivery_key
    {
        return Err(F::IdentityMismatch);
    }
    let mut paths = BTreeSet::new();
    for observation in &input.previous.observations {
        if !relative_path(&observation.relative_path)
            || observation
                .relative_path
                .eq_ignore_ascii_case("alegria-static-manifest.json")
            || !paths.insert(observation.relative_path.to_ascii_lowercase())
            || !digest(&observation.content_hash)
            || observation.http_status != 200
        {
            return Err(F::ReadbackMismatch);
        }
    }
    Ok(())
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
                ("previous", "publishing.release_verification"),
            ],
            ("receipt", "publishing.rollback_receipt"),
            Some("publication.rollback"),
        )
    }
}
