//! Private, typed Astro build input. No public delivery authority is inferred
//! from a valid snapshot. SQL must load exact persisted revisions and the
//! publication owner must independently verify physical bytes before building.
pub mod audit;
pub mod pinned;
use std::collections::{BTreeMap, BTreeSet};

use operation_protocol::{Operation, OperationContract};
pub use planning_contracts::page_route::{PageRouteActionV1, PageRouteReceiptV1};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    cms_content::{
        content_url_path_valid, CmsContentCommitV1, CmsContentReceiptV1, ContentBlockBodyV1,
    },
    media_asset::{MediaFormatV1, MediaManifestV1},
    media_library::{MediaLibraryReceiptV1, MediaUsageBindingV1},
    site_design::{DesignFontV2, SiteDesignRevisionV1, SiteDesignScopeV1},
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AstroPageSnapshotV1 {
    pub url_path: String,
    pub locale: String,
    pub template: Option<String>,
    pub revision: CmsContentReceiptV1,
    pub media_bindings: Vec<MediaUsageBindingV1>,
}

/// The design scope identifies the one site. Every page and media revision
/// belongs to that scope. Media is pinned by the existing authored binding,
/// never resolved from the mutable latest catalogue during rendering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AstroSiteSnapshotV1 {
    pub design: SiteDesignRevisionV1,
    pub design_media: Vec<MediaUsageBindingV1>,
    pub pages: Vec<AstroPageSnapshotV1>,
    pub media: Vec<MediaLibraryReceiptV1>,
    /// Latest exact route decision for each affected stable page, including
    /// pages outside the selected preview. A decision is not a public effect.
    pub route_plans: Vec<PageRouteReceiptV1>,
    /// Applied non-Keep decisions recovered from finalized release evidence.
    pub published_route_plans: Vec<PageRouteReceiptV1>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AstroSnapshotFailureV1 {
    Scope,
    Design,
    Page,
    DuplicatePage,
    RoutePlan,
    MediaReceipt,
    MediaBinding,
    UnusedMedia,
}

/// The HTTP effect required by an exact route decision, not an observed
/// provider response. The whole-site manifest binds this ordered projection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AstroRouteEffectV1 {
    PermanentRedirect { from_path: String, to_path: String },
    Gone { path: String },
}

fn public_route_path(path: &str) -> Result<String, AstroSnapshotFailureV1> {
    use AstroSnapshotFailureV1 as F;
    if !content_url_path_valid(path) {
        return Err(F::RoutePlan);
    }
    let canonical = if path == "/" {
        "/"
    } else {
        path.trim_end_matches('/')
    };
    let first = canonical
        .trim_start_matches('/')
        .split('/')
        .next()
        .unwrap_or("");
    if first.starts_with('_')
        || first.starts_with('.')
        || matches!(
            first.to_ascii_lowercase().as_str(),
            "robots.txt" | "sitemap.xml" | "index.html" | "alegria-static-manifest.json"
        )
    {
        return Err(F::RoutePlan);
    }
    Ok(canonical.to_owned())
}

/// Small, exact source selection; the owner loads the content and media.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AstroPageSelectionV1 {
    pub page_key: String,
    pub revision_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AstroBuildRequestV1 {
    pub scope: SiteDesignScopeV1,
    pub design_revision: u64,
    pub pages: Vec<AstroPageSelectionV1>,
}

impl AstroBuildRequestV1 {
    pub fn validate(&self) -> Result<(), crate::publishing_contracts::PublishingFailureV1> {
        use crate::publishing_contracts::PublishingFailureV1 as F;
        let key = |value: &str| {
            (1..=128).contains(&value.len())
                && !value.chars().any(|c| c.is_control() || c.is_whitespace())
        };
        if !self.scope.valid_for(&self.scope.tenant_id)
            || !(1..=i64::MAX as u64).contains(&self.design_revision)
            || self.pages.is_empty()
            || self.pages.len() > 512
            || self
                .pages
                .iter()
                .any(|page| !key(&page.page_key) || !key(&page.revision_id))
            || self
                .pages
                .iter()
                .map(|page| &page.page_key)
                .collect::<BTreeSet<_>>()
                .len()
                != self.pages.len()
        {
            return Err(F::InvalidInput);
        }
        Ok(())
    }

    pub fn matches(&self, snapshot: &AstroSiteSnapshotV1, tenant: &str) -> bool {
        if !self.scope.valid_for(tenant)
            || snapshot.design.scope != self.scope
            || snapshot.design.summary.revision != self.design_revision
            || self.pages.is_empty()
            || self.pages.len() > 512
            || self.pages.len() != snapshot.pages.len()
        {
            return false;
        }
        let requested: BTreeMap<_, _> = self
            .pages
            .iter()
            .map(|page| (&page.page_key, &page.revision_id))
            .collect();
        requested.len() == self.pages.len()
            && snapshot.pages.iter().all(|page| {
                requested.get(&page.revision.page.page_key).copied()
                    == Some(&page.revision.revision_id)
            })
    }
}

/// A compact observation of the exact private artifact, not public approval
/// or a claim that the files remain intact after this observation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AstroFileObservationV1 {
    pub byte_length: u64,
    pub content_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PrivateAstroCandidateV1 {
    pub selection: AstroBuildRequestV1,
    pub snapshot_hash: String,
    pub builder_version: String,
    pub builder_source_sha: String,
    pub files: BTreeMap<String, AstroFileObservationV1>,
}

pub struct BuildPrivateAstroPreview;

impl Operation for BuildPrivateAstroPreview {
    type Input = AstroBuildRequestV1;
    type Output = PrivateAstroCandidateV1;
    type Failure = crate::publishing_contracts::PublishingFailureV1;

    fn contract() -> OperationContract {
        crate::publishing_contracts::publishing_contract(
            "publishing.preview.build",
            "publication_runtime",
            &[("input", "publishing.preview.build_request")],
            ("output", "publishing.preview.private_candidate"),
            Some("publication.preview.build"),
        )
    }
}

/// Reference to a confirmed build, independent of any one page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AstroCandidateReferenceV1 {
    pub scope: SiteDesignScopeV1,
    pub build_run_id: String,
    #[schemars(regex(pattern = "^[0-9a-f]{64}$"))]
    pub dispatch_key: String,
    #[schemars(regex(pattern = "^[0-9a-f]{64}$"))]
    pub snapshot_hash: String,
}

impl AstroCandidateReferenceV1 {
    pub fn validate(&self) -> Result<(), crate::publishing_contracts::PublishingFailureV1> {
        use crate::publishing_contracts::PublishingFailureV1 as F;
        let hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
        let hash = |value: &str| value.len() == 64 && value.bytes().all(hex);
        let uuid = self.build_run_id.len() == 36
            && self.build_run_id.bytes().enumerate().all(|(i, b)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    b == b'-'
                } else {
                    hex(b)
                }
            });
        if !self.scope.valid_for(&self.scope.tenant_id)
            || !uuid
            || !hash(&self.dispatch_key)
            || !hash(&self.snapshot_hash)
        {
            return Err(F::InvalidInput);
        }
        Ok(())
    }
}

pub struct PrepareAstroRelease;

impl Operation for PrepareAstroRelease {
    type Input = AstroCandidateReferenceV1;
    type Output = PreparedAstroReleaseV1;
    type Failure = crate::publishing_contracts::PublishingFailureV1;

    fn contract() -> OperationContract {
        crate::publishing_contracts::publishing_contract(
            "publishing.release.prepare",
            "publication_runtime",
            &[("input", "publishing.release.prepare_request")],
            ("output", "publishing.release.prepared_astro"),
            Some("publication.release.prepare"),
        )
    }
}

/// Public-mode bytes, still privately staged and not authorized for delivery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PreparedAstroReleaseV1 {
    pub preview_dispatch_key: String,
    pub snapshot_hash: String,
    pub approval_hash: String,
    pub delivery_manifest_hash: String,
    pub selection: AstroBuildRequestV1,
    pub origin: String,
    pub builder_version: String,
    pub builder_source_sha: String,
    pub files: BTreeMap<String, AstroFileObservationV1>,
}

/// Check an independently confirmed prepared release, not caller file bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AstroReleaseCheckRequestV1 {
    pub prepared: AstroCandidateReferenceV1,
    #[schemars(regex(pattern = "^[0-9a-f]{64}$"))]
    pub delivery_manifest_hash: String,
}

impl AstroReleaseCheckRequestV1 {
    pub fn validate(&self) -> Result<(), crate::publishing_contracts::PublishingFailureV1> {
        self.prepared.validate()?;
        if self.delivery_manifest_hash.len() != 64
            || !self
                .delivery_manifest_hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(crate::publishing_contracts::PublishingFailureV1::InvalidInput);
        }
        Ok(())
    }
}

/// The existing owner result ledger durably records this exact check.
/// A copied receipt is not a delivery reservation or HTTPS observation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AstroReleaseAdmissionV1 {
    #[schemars(regex(pattern = "^[0-9a-f]{64}$"))]
    pub admission_key: String,
    pub request: AstroReleaseCheckRequestV1,
    #[schemars(regex(pattern = "^[0-9a-f]{64}$"))]
    pub approval_hash: String,
    #[schemars(regex(pattern = "^[0-9a-f]{64}$"))]
    pub prepared_content_hash: String,
    pub origin: String,
}

impl AstroReleaseAdmissionV1 {
    pub fn validate(&self) -> Result<(), crate::publishing_contracts::PublishingFailureV1> {
        use crate::publishing_contracts::PublishingFailureV1 as F;
        self.request.validate()?;
        let hash = |value: &str| {
            value.len() == 64
                && value
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        };
        if !hash(&self.admission_key)
            || !hash(&self.approval_hash)
            || !hash(&self.prepared_content_hash)
            || !self.origin.starts_with("https://")
            || self.origin.ends_with('/')
            || self.origin.len() > 256
        {
            return Err(F::InvalidInput);
        }
        Ok(())
    }
}

/// Acknowledged site activation, not independent HTTPS proof or CMS finalization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AstroDeliveryReceiptV1 {
    #[schemars(regex(pattern = "^[0-9a-f]{64}$"))]
    pub delivery_key: String,
    pub admission: AstroReleaseAdmissionV1,
    #[schemars(regex(pattern = "^release-[0-9a-f]{64}-published$"))]
    pub release_key: String,
    pub activated_at: String,
}

impl AstroDeliveryReceiptV1 {
    pub fn validate(&self) -> Result<(), crate::publishing_contracts::PublishingFailureV1> {
        use crate::publishing_contracts::PublishingFailureV1 as F;
        self.admission.validate()?;
        if self.delivery_key.len() != 64
            || !self
                .delivery_key
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || self.release_key != format!("release-{}-published", self.delivery_key)
            || self.activated_at.is_empty()
            || self.activated_at.len() > 64
        {
            return Err(F::InvalidInput);
        }
        Ok(())
    }
}

/// Exact independent public-byte evidence. The authenticated verification
/// owner returns it only after the atomic CMS publication transaction commits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AstroReleaseVerificationV1 {
    pub delivery_key: String,
    pub release: AstroVerifiedReleaseV1,
    pub observations: Vec<crate::publishing_contracts::PublicFileObservationV1>,
    /// Exact observed route effects, separately from HTTP 200 file evidence.
    pub route_effects: Vec<AstroRouteEffectV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AstroVerifiedReleaseV1 {
    pub release_key: String,
    pub site_context: String,
    pub admission_key: String,
    pub candidate_hash: String,
    pub verification_key: String,
    pub verified_at: String,
}

pub struct VerifyAstroRelease;

impl Operation for VerifyAstroRelease {
    type Input = AstroDeliveryReceiptV1;
    type Output = AstroReleaseVerificationV1;
    type Failure = crate::publishing_contracts::PublishingFailureV1;

    fn contract() -> OperationContract {
        crate::publishing_contracts::publishing_contract(
            "publishing.release.verify_astro",
            "publication_runtime",
            &[("input", "publishing.release.astro_delivery")],
            ("output", "publishing.release.astro_verification"),
            Some("publication.readback"),
        )
    }
}

pub struct DeliverAstroRelease;

impl Operation for DeliverAstroRelease {
    type Input = AstroReleaseAdmissionV1;
    type Output = AstroDeliveryReceiptV1;
    type Failure = crate::publishing_contracts::PublishingFailureV1;

    fn contract() -> OperationContract {
        crate::publishing_contracts::publishing_contract(
            "publishing.release.deliver_astro",
            "publication_runtime",
            &[("input", "publishing.release.astro_admission")],
            ("output", "publishing.release.astro_delivery"),
            Some("publication.deliver"),
        )
    }
}

pub struct CheckAstroRelease;

impl Operation for CheckAstroRelease {
    type Input = AstroReleaseCheckRequestV1;
    type Output = AstroReleaseAdmissionV1;
    type Failure = crate::publishing_contracts::PublishingFailureV1;

    fn contract() -> OperationContract {
        crate::publishing_contracts::publishing_contract(
            "publishing.release.check_astro",
            "publication_runtime",
            &[("input", "publishing.release.astro_check_request")],
            ("output", "publishing.release.astro_admission"),
            Some("publication.release.check_astro"),
        )
    }
}

/// Read one exact, confirmed private page without a filesystem path or
/// a public URL. Bounded chunks preserve the original UTF-8 bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PrivateAstroPageReadV1 {
    pub scope: SiteDesignScopeV1,
    pub build_run_id: String,
    pub dispatch_key: String,
    pub snapshot_hash: String,
    pub page_key: String,
    pub byte_offset: u64,
}

impl PrivateAstroPageReadV1 {
    pub fn candidate_reference(&self) -> AstroCandidateReferenceV1 {
        AstroCandidateReferenceV1 {
            scope: self.scope.clone(),
            build_run_id: self.build_run_id.clone(),
            dispatch_key: self.dispatch_key.clone(),
            snapshot_hash: self.snapshot_hash.clone(),
        }
    }

    pub fn validate(&self) -> Result<(), crate::publishing_contracts::PublishingFailureV1> {
        use crate::publishing_contracts::PublishingFailureV1 as F;
        self.candidate_reference().validate()?;
        if !(1..=128).contains(&self.page_key.len())
            || self
                .page_key
                .chars()
                .any(|c| c.is_control() || c.is_whitespace())
            || self.byte_offset > 32 * 1024 * 1024
        {
            return Err(F::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PrivateAstroPageV1 {
    pub request: PrivateAstroPageReadV1,
    pub url_path: String,
    pub revision_id: String,
    pub content_hash: String,
    pub byte_length: u64,
    pub html_chunk: String,
    pub next_byte_offset: Option<u64>,
}

pub struct ReadPrivateAstroPage;

impl Operation for ReadPrivateAstroPage {
    type Input = PrivateAstroPageReadV1;
    type Output = PrivateAstroPageV1;
    type Failure = crate::publishing_contracts::PublishingFailureV1;

    fn contract() -> OperationContract {
        crate::publishing_contracts::publishing_contract(
            "publishing.preview.read",
            "publication_runtime",
            &[("input", "publishing.preview.read_request")],
            ("output", "publishing.preview.page"),
            Some("publication.preview.read"),
        )
    }
}

/// An actual sandboxed observation of one confirmed local Astro page.
/// No public URL, network permission, or caller HTML is accepted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PrivateAstroBrowserRequestV1 {
    pub page: PrivateAstroPageReadV1,
    pub viewport_width_css_px: u32,
    pub viewport_height_css_px: u32,
}

impl PrivateAstroBrowserRequestV1 {
    pub fn validate(&self) -> Result<(), crate::publishing_contracts::PublishingFailureV1> {
        use crate::publishing_contracts::PublishingFailureV1 as F;
        self.page.validate()?;
        if self.page.byte_offset != 0
            || !(1..=3840).contains(&self.viewport_width_css_px)
            || !(1..=2160).contains(&self.viewport_height_css_px)
        {
            return Err(F::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PrivateAstroBrowserObservationV1 {
    pub request: PrivateAstroBrowserRequestV1,
    pub url_path: String,
    pub revision_id: String,
    pub content_hash: String,
    pub document_scroll_width_css_px: u32,
    pub document_client_width_css_px: u32,
    pub images_missing_alt: u32,
    pub loaded_resources: u32,
    pub blocked_resources: u32,
    pub request_failure_count: u32,
}

pub struct ObservePrivateAstroPage;

impl Operation for ObservePrivateAstroPage {
    type Input = PrivateAstroBrowserRequestV1;
    type Output = PrivateAstroBrowserObservationV1;
    type Failure = crate::publishing_contracts::PublishingFailureV1;

    fn contract() -> OperationContract {
        crate::publishing_contracts::publishing_contract(
            "quality.browser.observe_private",
            "publication_runtime",
            &[("input", "quality.browser.private_request")],
            ("output", "quality.browser.private_observation"),
            Some("publication.browser.observe_private"),
        )
    }
}

type Failure = AstroSnapshotFailureV1;
type AssetIdentity = (String, u64);
type MediaIdentity = (String, String, Option<String>);

fn binding_identity(binding: &MediaUsageBindingV1) -> MediaIdentity {
    (
        binding.storage_key.clone(),
        binding.content_hash.clone(),
        binding.font.clone(),
    )
}

fn validate_bindings(
    bindings: &[MediaUsageBindingV1],
    expected: BTreeSet<MediaIdentity>,
    assets: &BTreeMap<AssetIdentity, &MediaLibraryReceiptV1>,
    used: &mut BTreeSet<AssetIdentity>,
) -> Result<(), Failure> {
    let mut actual = BTreeMap::new();
    for binding in bindings {
        let identity = (binding.asset_key.clone(), binding.revision);
        let receipt = assets.get(&identity).ok_or(Failure::MediaBinding)?;
        let material = if binding.variant == "original" {
            &receipt.asset.original
        } else {
            receipt
                .asset
                .variants
                .get(&binding.variant)
                .ok_or(Failure::MediaBinding)?
        };
        let manifest = &material.manifest;
        let format = manifest.inspection.format;
        if manifest.storage_key != binding.storage_key
            || manifest.inspection.content_hash != binding.content_hash
            || if binding.font.is_some() {
                !matches!(format, MediaFormatV1::Woff | MediaFormatV1::Woff2)
            } else {
                matches!(
                    format,
                    MediaFormatV1::Woff | MediaFormatV1::Woff2 | MediaFormatV1::Unknown
                )
            }
        {
            return Err(Failure::MediaBinding);
        }
        let key = binding_identity(binding);
        if actual
            .insert(key, binding)
            .is_some_and(|previous| previous != binding)
        {
            return Err(Failure::MediaBinding);
        }
        used.insert(identity);
    }
    if actual.into_keys().collect::<BTreeSet<_>>() != expected {
        return Err(Failure::MediaBinding);
    }
    Ok(())
}

impl AstroSiteSnapshotV1 {
    /// Derive the exact required effects from the existing typed planning
    /// receipts and selected pages. No caller-provided rules, redirect
    /// chains, foreign origin, or implicit removal of an authored page.
    /// The public admission gate still owns freshness and effect authority.
    pub fn release_route_effects(&self, tenant: &str) -> Result<Vec<AstroRouteEffectV1>, Failure> {
        self.validate(tenant)?;
        let mut live_paths = BTreeSet::new();
        let mut selected = BTreeMap::new();
        for page in &self.pages {
            let path = public_route_path(&page.url_path)?;
            if !live_paths.insert(path.to_lowercase()) {
                return Err(Failure::DuplicatePage);
            }
            selected.insert(&page.revision.page.page_key, path);
        }
        let all_routes = self.published_route_plans.iter().chain(&self.route_plans);
        let retired: BTreeSet<_> = all_routes
            .clone()
            .filter(|receipt| receipt.plan.action == PageRouteActionV1::Retire)
            .map(|receipt| &receipt.page.page_key)
            .collect();
        if retired.iter().any(|key| selected.contains_key(*key)) {
            return Err(Failure::RoutePlan);
        }
        // Only a pending move must match its original target. Previously
        // verified moves resolve directly to the currently selected address.
        for receipt in &self.route_plans {
            if let PageRouteActionV1::Move { to_path } = &receipt.plan.action {
                let to = public_route_path(to_path)?;
                if selected.get(&receipt.page.page_key) != Some(&to) {
                    return Err(Failure::RoutePlan);
                }
            }
        }
        let mut effects = BTreeMap::new();
        for receipt in all_routes {
            if receipt.plan.action == PageRouteActionV1::Keep {
                continue;
            }
            let from = public_route_path(&receipt.plan.public_path)?;
            let effect = if retired.contains(&receipt.page.page_key) {
                AstroRouteEffectV1::Gone { path: from.clone() }
            } else {
                let to = selected
                    .get(&receipt.page.page_key)
                    .ok_or(Failure::RoutePlan)?;
                AstroRouteEffectV1::PermanentRedirect {
                    from_path: from.clone(),
                    to_path: to.clone(),
                }
            };
            // Source paths must be absent from all live pages and unique.
            // Every redirect target is a live page, so chains and cycles
            // cannot be introduced by this release.
            let key = from.to_lowercase();
            if live_paths.contains(&key) || effects.insert(key, effect).is_some() {
                return Err(Failure::RoutePlan);
            }
        }
        Ok(effects.into_values().collect())
    }

    /// Exact selected files, deduplicated by public content address. Private
    /// storage paths are retained only for the owner's physical readback.
    pub fn selected_manifests(
        &self,
        tenant: &str,
    ) -> Result<BTreeMap<String, &MediaManifestV1>, Failure> {
        self.validate(tenant)?;
        let assets: BTreeMap<_, _> = self
            .media
            .iter()
            .map(|receipt| {
                (
                    (&receipt.asset.draft.asset_key, receipt.asset.revision),
                    &receipt.asset,
                )
            })
            .collect();
        let mut files = BTreeMap::new();
        for binding in self
            .design_media
            .iter()
            .chain(self.pages.iter().flat_map(|page| &page.media_bindings))
        {
            let asset = assets
                .get(&(&binding.asset_key, binding.revision))
                .ok_or(Failure::MediaBinding)?;
            let material = if binding.variant == "original" {
                &asset.original
            } else {
                asset
                    .variants
                    .get(&binding.variant)
                    .ok_or(Failure::MediaBinding)?
            };
            let manifest = &material.manifest;
            let name = format!(
                "_alegria/media/{}.{}",
                manifest.inspection.content_hash,
                manifest.inspection.format.extension()
            );
            if files
                .insert(name, manifest)
                .is_some_and(|previous| previous != manifest)
            {
                return Err(Failure::MediaBinding);
            }
        }
        Ok(files)
    }

    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        let scope = &self.design.scope;
        if !scope.valid_for(tenant) {
            return Err(Failure::Scope);
        }
        if !self.design.summary.valid() || self.design.design.validate().is_err() {
            return Err(Failure::Design);
        }
        let mut route_revisions = BTreeSet::new();
        for route in &self.published_route_plans {
            if route.page.site_key != scope.site_key || route.page.tenant_id != scope.tenant_id {
                return Err(Failure::Scope);
            }
            if route.validate(tenant).is_err()
                || route.plan.action == PageRouteActionV1::Keep
                || !route_revisions.insert((&route.page.page_key, route.plan.revision))
            {
                return Err(Failure::RoutePlan);
            }
        }
        let mut route_pages = BTreeSet::new();
        for route in &self.route_plans {
            if route.page.site_key != scope.site_key || route.page.tenant_id != scope.tenant_id {
                return Err(Failure::Scope);
            }
            if route.validate(tenant).is_err()
                || !route_pages.insert(&route.page.page_key)
                || self.published_route_plans.iter().any(|applied| {
                    applied.page.page_key == route.page.page_key
                        && applied.plan.revision >= route.plan.revision
                })
            {
                return Err(Failure::RoutePlan);
            }
        }
        let mut assets = BTreeMap::new();
        for receipt in &self.media {
            let asset = &receipt.asset;
            if asset.draft.site.tenant_id != scope.tenant_id
                || asset.draft.site.site_key != scope.site_key
            {
                return Err(Failure::Scope);
            }
            if receipt.validate().is_err()
                || assets
                    .insert((asset.draft.asset_key.clone(), asset.revision), receipt)
                    .is_some()
            {
                return Err(Failure::MediaReceipt);
            }
        }
        let fonts = self
            .design
            .design
            .fonts
            .iter()
            .filter_map(|(name, font)| match font {
                DesignFontV2::System { .. } => None,
                DesignFontV2::Asset {
                    storage_key,
                    content_hash,
                    ..
                } => Some((
                    storage_key.clone(),
                    content_hash.clone(),
                    Some(name.clone()),
                )),
            })
            .collect();
        let mut used = BTreeSet::new();
        validate_bindings(&self.design_media, fonts, &assets, &mut used)?;
        let mut paths = BTreeSet::new();
        let mut pages = BTreeSet::new();
        if self.pages.is_empty() {
            return Err(Failure::Page);
        }
        for page in &self.pages {
            let revision = &page.revision;
            if !revision.page.valid_for(tenant) || revision.page.site_key != scope.site_key {
                return Err(Failure::Scope);
            }
            let request = CmsContentCommitV1 {
                page: revision.page.clone(),
                expected_revision_id: revision.base_revision_id.clone(),
                reason: revision.reason.clone(),
                content: revision.content.clone(),
            };
            if !content_url_path_valid(&page.url_path)
                || !page.url_path.ends_with('/')
                || page.locale.is_empty()
                || page.locale.len() > 35
                || !page
                    .locale
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                || self
                    .design
                    .design
                    .template(page.template.as_deref())
                    .is_err()
                || request.validate(tenant).is_err()
                || revision
                    .validate_for(&request, &revision.dispatch_key, &revision.input_sha256)
                    .is_err()
            {
                return Err(Failure::Page);
            }
            if !paths.insert(&page.url_path) || !pages.insert(&revision.page.page_key) {
                return Err(Failure::DuplicatePage);
            }
            let mut expected = BTreeSet::new();
            for block in &revision.content.blocks {
                let mut add = |media: &crate::cms_content::ContentMediaV1| {
                    expected.insert((media.storage_key.clone(), media.content_hash.clone(), None));
                };
                match &block.body {
                    ContentBlockBodyV1::Media { media } => add(media),
                    ContentBlockBodyV1::Cards { cards } => {
                        for media in cards.iter().filter_map(|card| card.media.as_ref()) {
                            add(media);
                        }
                    }
                    _ => {}
                }
            }
            validate_bindings(&page.media_bindings, expected, &assets, &mut used)?;
        }
        if used.len() != assets.len() {
            return Err(Failure::UnusedMedia);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        cms_content::{CmsContentPageV1, ContentBlockV1, ContentMediaV1, PageContentV1},
        media_asset::{
            MediaDimensionsV1, MediaInspectionLevelV1, MediaInspectionV1, MediaManifestV1,
            MediaSiteV1,
        },
        media_library::{
            MaterializedMediaRefV1, MaterializedMediaV1, MediaAssetDraftV1, MediaAssetRevisionV1,
            MediaRightsV1,
        },
        site_design::{SiteDesignRevisionSummaryV1, SiteDesignScopeV1},
    };

    pub(super) fn fixture() -> AstroSiteSnapshotV1 {
        let scope = SiteDesignScopeV1 {
            tenant_id: "tenant".into(),
            site_key: "catalog".into(),
        };
        let site = MediaSiteV1 {
            tenant_id: scope.tenant_id.clone(),
            site_key: scope.site_key.clone(),
        };
        let reference = MaterializedMediaRefV1 {
            run_id: "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".into(),
            dispatch_key: "a".repeat(64),
        };
        let inspection = MediaInspectionV1 {
            content_hash: "b".repeat(64),
            byte_length: 256,
            format: MediaFormatV1::Png,
            level: MediaInspectionLevelV1::RasterHeader,
            dimensions: Some(MediaDimensionsV1 {
                width: 100,
                height: 50,
            }),
        };
        let manifest = MediaManifestV1 {
            storage_key: inspection.storage_key(&site.tenant_id, &site.context()),
            inspection,
        };
        let asset = MediaAssetRevisionV1::resolve(
            MediaAssetDraftV1 {
                site,
                asset_key: "photo".into(),
                expected_revision: 0,
                title: "Photo".into(),
                source: "Fixture".into(),
                reason: "Register".into(),
                rights: MediaRightsV1::Owned {
                    evidence: "Fixture".into(),
                },
                original: reference.clone(),
                variants: BTreeMap::new(),
            },
            MaterializedMediaV1 {
                reference,
                manifest: manifest.clone(),
            },
            BTreeMap::new(),
        )
        .unwrap();
        AstroSiteSnapshotV1 {
            design: SiteDesignRevisionV1 {
                scope: scope.clone(),
                summary: SiteDesignRevisionSummaryV1 {
                    revision: 1,
                    reason: "Create".into(),
                    principal: "operator".into(),
                    dispatch_key: "c".repeat(64),
                    input_sha256: "d".repeat(64),
                },
                design: crate::site_design::tests::fixture(),
            },
            design_media: Vec::new(),
            route_plans: Vec::new(),
            published_route_plans: Vec::new(),
            pages: vec![AstroPageSnapshotV1 {
                url_path: "/catalog/".into(),
                locale: "en".into(),
                template: None,
                revision: CmsContentReceiptV1 {
                    page: CmsContentPageV1 {
                        tenant_id: scope.tenant_id,
                        site_key: scope.site_key,
                        page_key: "catalog-home".into(),
                    },
                    revision_id: "revision-1".into(),
                    number: 1,
                    base_revision_id: None,
                    principal: "operator".into(),
                    reason: "Create".into(),
                    content: PageContentV1 {
                        title: "Catalog".into(),
                        meta_description: None,
                        blocks: vec![ContentBlockV1 {
                            key: "photo".into(),
                            body: ContentBlockBodyV1::Media {
                                media: ContentMediaV1 {
                                    storage_key: manifest.storage_key.clone(),
                                    content_hash: manifest.inspection.content_hash.clone(),
                                    alt: "Product photo".into(),
                                    decorative: false,
                                    caption: None,
                                },
                            },
                            evidence: Vec::new(),
                        }],
                    },
                    dispatch_key: "e".repeat(64),
                    input_sha256: "f".repeat(64),
                },
                media_bindings: vec![MediaUsageBindingV1 {
                    asset_key: "photo".into(),
                    revision: 1,
                    variant: "original".into(),
                    storage_key: manifest.storage_key,
                    content_hash: manifest.inspection.content_hash,
                    font: None,
                }],
            }],
            media: vec![MediaLibraryReceiptV1 {
                asset,
                principal: "operator".into(),
                dispatch_key: "c".repeat(64),
                input_sha256: "d".repeat(64),
            }],
        }
    }

    #[test]
    fn exact_route_receipts_are_scoped_and_unique() {
        use planning_contracts::page_route::{
            PageRouteActionV1, PageRouteRevisionV1, PageRouteSelectorV1,
        };

        let mut snapshot = fixture();
        let receipt = PageRouteReceiptV1 {
            page: PageRouteSelectorV1 {
                tenant_id: "tenant".into(),
                site_key: "catalog".into(),
                page_key: "other-page".into(),
            },
            plan: PageRouteRevisionV1 {
                revision: 1,
                public_path: "/old/".into(),
                content_revision: "live-revision".into(),
                action: PageRouteActionV1::Move {
                    to_path: "/new/".into(),
                },
            },
            dispatch_key: "a".repeat(64),
        };
        snapshot.route_plans.push(receipt.clone());
        assert_eq!(snapshot.validate("tenant"), Ok(()));
        snapshot.route_plans.push(receipt);
        assert_eq!(snapshot.validate("tenant"), Err(Failure::RoutePlan));
        snapshot.route_plans.pop();
        snapshot.route_plans[0].dispatch_key.clear();
        assert_eq!(snapshot.validate("tenant"), Err(Failure::RoutePlan));
        snapshot.route_plans[0].dispatch_key = "a".repeat(64);
        snapshot.route_plans[0].page.site_key = "foreign".into();
        assert_eq!(snapshot.validate("tenant"), Err(Failure::Scope));
    }

    #[test]
    fn release_routes_bind_live_destination_and_absent_retired_page() {
        use planning_contracts::page_route::{PageRouteRevisionV1, PageRouteSelectorV1};

        let mut snapshot = fixture();
        let route = |page_key: &str, path: &str, action| PageRouteReceiptV1 {
            page: PageRouteSelectorV1 {
                tenant_id: "tenant".into(),
                site_key: "catalog".into(),
                page_key: page_key.into(),
            },
            plan: PageRouteRevisionV1 {
                revision: 1,
                public_path: path.into(),
                content_revision: "live-revision".into(),
                action,
            },
            dispatch_key: "a".repeat(64),
        };
        snapshot.route_plans = vec![
            route("retired", "/removed/", PageRouteActionV1::Retire),
            route(
                "catalog-home",
                "/old/",
                PageRouteActionV1::Move {
                    to_path: "/catalog/".into(),
                },
            ),
        ];
        assert_eq!(
            snapshot.release_route_effects("tenant").unwrap(),
            vec![
                AstroRouteEffectV1::PermanentRedirect {
                    from_path: "/old".into(),
                    to_path: "/catalog".into(),
                },
                AstroRouteEffectV1::Gone {
                    path: "/removed".into(),
                },
            ]
        );
        let mut changed = snapshot.clone();
        changed.route_plans[1].plan.action = PageRouteActionV1::Move {
            to_path: "/unselected/".into(),
        };
        assert_eq!(
            changed.release_route_effects("tenant"),
            Err(Failure::RoutePlan)
        );
        let mut changed = snapshot.clone();
        changed.route_plans[0].plan.public_path = "/CATALOG/".into();
        assert_eq!(
            changed.release_route_effects("tenant"),
            Err(Failure::RoutePlan)
        );
        let mut changed = snapshot.clone();
        changed.route_plans[0].plan.public_path = "/OLD/".into();
        assert_eq!(
            changed.release_route_effects("tenant"),
            Err(Failure::RoutePlan)
        );
        let mut changed = snapshot.clone();
        changed.route_plans[0].plan.public_path = "/_astro/".into();
        assert_eq!(
            changed.release_route_effects("tenant"),
            Err(Failure::RoutePlan)
        );
        snapshot.route_plans[1].plan.action = PageRouteActionV1::Retire;
        assert_eq!(
            snapshot.release_route_effects("tenant"),
            Err(Failure::RoutePlan)
        );
    }

    #[test]
    fn published_route_history_survives_moves_and_retirement() {
        use planning_contracts::page_route::{PageRouteRevisionV1, PageRouteSelectorV1};

        let route = |key: &str, revision, path: &str, action| PageRouteReceiptV1 {
            page: PageRouteSelectorV1 {
                tenant_id: "tenant".into(),
                site_key: "catalog".into(),
                page_key: key.into(),
            },
            plan: PageRouteRevisionV1 {
                revision,
                public_path: path.into(),
                content_revision: "live-revision".into(),
                action,
            },
            dispatch_key: "a".repeat(64),
        };
        let mut snapshot = fixture();
        snapshot.published_route_plans = vec![
            route(
                "catalog-home",
                1,
                "/first/",
                PageRouteActionV1::Move {
                    to_path: "/second/".into(),
                },
            ),
            route(
                "catalog-home",
                2,
                "/second/",
                PageRouteActionV1::Move {
                    to_path: "/catalog/".into(),
                },
            ),
        ];
        let effects = vec![
            AstroRouteEffectV1::PermanentRedirect {
                from_path: "/first".into(),
                to_path: "/catalog".into(),
            },
            AstroRouteEffectV1::PermanentRedirect {
                from_path: "/second".into(),
                to_path: "/catalog".into(),
            },
        ];
        assert_eq!(snapshot.release_route_effects("tenant").unwrap(), effects);
        snapshot.route_plans = vec![route(
            "catalog-home",
            3,
            "/catalog/",
            PageRouteActionV1::Move {
                to_path: "/final/".into(),
            },
        )];
        snapshot.pages[0].url_path = "/final/".into();
        assert_eq!(
            snapshot.release_route_effects("tenant").unwrap(),
            ["/catalog", "/first", "/second"]
                .into_iter()
                .map(|path| AstroRouteEffectV1::PermanentRedirect {
                    from_path: path.into(),
                    to_path: "/final".into(),
                })
                .collect::<Vec<_>>()
        );
        snapshot
            .published_route_plans
            .append(&mut snapshot.route_plans);
        snapshot.route_plans = vec![route(
            "catalog-home",
            4,
            "/final/",
            PageRouteActionV1::Retire,
        )];
        assert_eq!(
            snapshot.release_route_effects("tenant"),
            Err(Failure::RoutePlan)
        );
        // Retire that stable identity while a different page remains live.
        snapshot.pages[0].revision.page.page_key = "remaining".into();
        snapshot.pages[0].url_path = "/remaining/".into();
        let gone = ["/catalog", "/final", "/first", "/second"]
            .into_iter()
            .map(|path| AstroRouteEffectV1::Gone { path: path.into() })
            .collect::<Vec<_>>();
        assert_eq!(snapshot.release_route_effects("tenant").unwrap(), gone);
        snapshot
            .published_route_plans
            .append(&mut snapshot.route_plans);
        assert_eq!(snapshot.release_route_effects("tenant").unwrap(), gone);
    }

    #[test]
    fn one_build_request_never_silently_truncates_a_large_inventory() {
        let mut request = AstroBuildRequestV1 {
            scope: SiteDesignScopeV1 {
                tenant_id: "tenant".into(),
                site_key: "catalog".into(),
            },
            design_revision: 1,
            pages: (1..=512)
                .map(|n| AstroPageSelectionV1 {
                    page_key: format!("model-{n}"),
                    revision_id: format!("revision-{n}"),
                })
                .collect(),
        };
        assert_eq!(request.validate(), Ok(()));
        request.pages.push(AstroPageSelectionV1 {
            page_key: "model-513".into(),
            revision_id: "revision-513".into(),
        });
        assert_eq!(
            request.validate(),
            Err(crate::publishing_contracts::PublishingFailureV1::InvalidInput)
        );
    }

    #[test]
    fn exact_authored_snapshot_and_media_pin() {
        let valid = fixture();
        assert_eq!(valid.validate("tenant"), Ok(()));
        let mut changed = valid.clone();
        changed.pages[0].media_bindings[0].revision = 2;
        assert_eq!(changed.validate("tenant"), Err(Failure::MediaBinding));
        let mut changed = valid.clone();
        changed.pages[0].media_bindings.clear();
        assert_eq!(changed.validate("tenant"), Err(Failure::MediaBinding));
        let mut changed = valid.clone();
        changed.pages[0].revision.page.site_key = "foreign".into();
        assert_eq!(changed.validate("tenant"), Err(Failure::Scope));
        let mut changed = valid.clone();
        changed.pages.push(valid.pages[0].clone());
        assert_eq!(changed.validate("tenant"), Err(Failure::DuplicatePage));
        let mut changed = valid;
        changed.pages[0].template = Some("unknown".into());
        assert_eq!(changed.validate("tenant"), Err(Failure::Page));
    }
    #[test]
    fn pinned_parts_cover_the_whole_site_and_never_relax_v1() {
        use sha2::{Digest, Sha256};
        let mut first = fixture();
        let seed = first.pages[0].clone();
        first.pages = (0..512)
            .map(|i| {
                let mut page = seed.clone();
                page.url_path = format!("/model-{i}/");
                page.revision.page.page_key = format!("model-{i}");
                page
            })
            .collect();
        let mut last = fixture();
        let parts = |a: &AstroSiteSnapshotV1, b: &AstroSiteSnapshotV1| {
            [a, b]
                .into_iter()
                .enumerate()
                .map(|(i, part)| pinned::SnapshotPart {
                    position: i as i32,
                    sha256: Sha256::digest(serde_json::to_vec(part).unwrap()).into(),
                    snapshot: part.clone(),
                })
                .collect::<Vec<_>>()
        };
        let pin = |rows: &[pinned::SnapshotPart]| {
            let mut hash = Sha256::new();
            for row in rows {
                hash.update(row.sha256)
            }
            pinned::SnapshotRef {
                base_delivery_key: None,
                scope: first.design.scope.clone(),
                design_revision: 1,
                plan_revision: 1,
                parts: 2,
                pages: 513,
                snapshot_key: "a".repeat(64),
                parts_sha256: hash.finalize().iter().map(|b| format!("{b:02x}")).collect(),
                astro_version: pinned::ASTRO_VERSION.into(),
                builder_source_sha: "f".repeat(40),
                expires_at_utc_seconds: 1,
            }
        };
        let mut rows = parts(&first, &last);
        let reference = pin(&rows);
        let site = reference.assemble("tenant", rows.clone()).unwrap();
        assert_eq!(site.pages.len(), 513);
        assert_eq!(site.media.len(), 1);
        assert!(reference.assemble("foreign", rows.clone()).is_err());
        assert!(reference.assemble("tenant", rows[..1].to_vec()).is_err());
        rows[1].position = 0;
        assert!(reference.assemble("tenant", rows).is_err());
        last.pages[0].revision.content.title = "Changed".into();
        assert!(reference.assemble("tenant", parts(&first, &last)).is_err());
        last.pages[0].url_path = first.pages[0].url_path.clone();
        let rows = parts(&first, &last);
        assert!(pin(&rows).assemble("tenant", rows).is_err());
    }

    #[test]
    fn preview_versions_are_not_interchangeable() {
        use crate::operation_owner_schema_json::prepare_publishing_effect;
        use operation_protocol::PortId;
        let old = ReadPrivateAstroPage::contract();
        let new = pinned::ReadPreview::contract();
        assert_eq!(old.reference.id, new.reference.id);
        assert_ne!(old.reference.revision, new.reference.revision);
        assert_ne!(old.effects, new.effects);
        let mut request = pinned::PreviewRequest {
            audit_offset: None,
            page: PrivateAstroPageReadV1 {
                scope: fixture().design.scope,
                build_run_id: "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".into(),
                dispatch_key: "a".repeat(64),
                snapshot_hash: "b".repeat(64),
                page_key: "home".into(),
                byte_offset: 0,
            },
            manifest_hash: "c".repeat(64),
            viewport_width_css_px: 390,
            viewport_height_css_px: 844,
            observe_browser: true,
        };
        for (operation, other, bytes) in [
            (&new, &old, serde_json::to_vec(&request).unwrap()),
            (&old, &new, serde_json::to_vec(&request.page).unwrap()),
        ] {
            let ports = BTreeMap::from([(PortId::from("input"), bytes.as_slice())]);
            assert!(prepare_publishing_effect(&operation.reference, &ports).is_ok());
            assert!(prepare_publishing_effect(&other.reference, &ports).is_err());
        }
        request.viewport_width_css_px = 0;
        assert!(request.validate().is_err());
    }
}
