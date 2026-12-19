//! Compact references across owner boundaries. A private build cannot be
//! substituted for an approved preparation, even with identical page bytes.
use super::*;
use crate::publishing_contracts::{publishing_contract, PublishingFailureV1 as F};
use operation_protocol::owner_failure_diagnostic::OwnerFailureDiagnosticV1;
use sha2::{Digest, Sha256};

pub const PART_PAGES: u32 = 512;
pub const MAX_PAGES: u32 = 100_000;
pub const ASTRO_VERSION: &str = "7.5.0";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotFailure {
    InvalidInput,
    AdmissionDenied,
    MissingRevision,
    TooLarge,
    Pending,
    StorageUnavailable,
    ReceiptInvalid,
}
impl std::fmt::Display for SnapshotFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.diagnostic_message())
    }
}
impl std::error::Error for SnapshotFailure {}
impl operation_protocol::OwnerFailureSchema for SnapshotFailure {
    const SCHEMA_ID: &'static str = "publishing.snapshot.failure";
    const SCHEMA_REVISION: u32 = 1;
}
impl SnapshotFailure {
    pub fn diagnostic_message(self) -> String {
        let code = match self {
            Self::InvalidInput => "invalid_input",
            Self::AdmissionDenied => "admission_denied",
            Self::MissingRevision => "missing_revision",
            Self::TooLarge => "too_large",
            Self::Pending => "pending",
            Self::StorageUnavailable => "storage_unavailable",
            Self::ReceiptInvalid => "receipt_invalid",
        };
        OwnerFailureDiagnosticV1 {
            code: format!("publishing.snapshot.{code}"),
            item_index: None,
        }
        .temporal_message()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DraftSelection {
    pub scope: SiteDesignScopeV1,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_delivery_key: Option<String>,
    pub plan_revision: u64,
    pub design_revision: u64,
    /// Optional exact historical edits within this plan. The rest are the
    /// latest authored revisions at the time of the database snapshot.
    pub overrides: Vec<AstroPageSelectionV1>,
}
impl DraftSelection {
    pub fn validate(&self, tenant: &str) -> Result<(), SnapshotFailure> {
        if !self.scope.valid_for(tenant) {
            return Err(SnapshotFailure::AdmissionDenied);
        }
        if self.base_delivery_key.as_ref().is_some_and(|k| !hex(k, 64))
            || ![self.plan_revision, self.design_revision]
                .into_iter()
                .all(|n| (1..=i64::MAX as u64).contains(&n))
        {
            return Err(SnapshotFailure::InvalidInput);
        }
        if !self.overrides.is_empty() {
            AstroBuildRequestV1 {
                scope: self.scope.clone(),
                design_revision: self.design_revision,
                pages: self.overrides.clone(),
            }
            .validate()
            .map_err(|_| SnapshotFailure::InvalidInput)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SnapshotRef {
    pub scope: SiteDesignScopeV1,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_delivery_key: Option<String>,
    pub plan_revision: u64,
    pub design_revision: u64,
    pub snapshot_key: String,
    pub parts_sha256: String,
    pub pages: u32,
    pub parts: u32,
    pub expires_at_utc_seconds: i64,
    pub astro_version: String,
    pub builder_source_sha: String,
}
fn hex(s: &str, n: usize) -> bool {
    s.len() == n
        && s.bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}
/// Only the storage adapter handles encoded bytes. This hash covers the
/// original persisted part, including its exact serialization.
#[derive(Clone)]
pub struct SnapshotPart {
    pub position: i32,
    pub sha256: [u8; 32],
    pub snapshot: AstroSiteSnapshotV1,
}

impl SnapshotRef {
    pub fn validate(&self) -> Result<(), F> {
        if !self.scope.valid_for(&self.scope.tenant_id)
            || !(1..=MAX_PAGES).contains(&self.pages)
            || self.parts != self.pages.div_ceil(PART_PAGES)
            || self.base_delivery_key.as_ref().is_some_and(|k| !hex(k, 64))
            || !hex(&self.snapshot_key, 64)
            || !hex(&self.parts_sha256, 64)
            || !hex(&self.builder_source_sha, 40)
            || self.astro_version != ASTRO_VERSION
            || self.expires_at_utc_seconds <= 0
            || ![self.plan_revision, self.design_revision]
                .into_iter()
                .all(|v| (1..=i64::MAX as u64).contains(&v))
        {
            return Err(F::InvalidInput);
        }
        Ok(())
    }
    /// PostgreSQL hashes the original UTF-8 bytes of each stored JSON part.
    /// Do not hash a reserialization or rely on row count alone.
    pub fn assemble(
        &self,
        tenant: &str,
        parts: Vec<SnapshotPart>,
    ) -> Result<AstroSiteSnapshotV1, F> {
        self.validate()?;
        if !self.scope.valid_for(tenant) || parts.len() != self.parts as usize {
            return Err(F::IdentityMismatch);
        }
        let mut digest = Sha256::new();
        let mut site: Option<AstroSiteSnapshotV1> = None;
        let mut media = BTreeMap::new();
        for (index, row) in parts.into_iter().enumerate() {
            if row.position != index as i32 {
                return Err(F::ReadbackMismatch);
            }
            digest.update(row.sha256);
            let mut part = row.snapshot;
            let remaining = self.pages - index as u32 * PART_PAGES;
            if part.pages.len() != remaining.min(PART_PAGES) as usize
                || part.design.scope != self.scope
                || part.design.summary.revision != self.design_revision
            {
                return Err(F::IdentityMismatch);
            }
            part.validate(tenant).map_err(|_| F::ContentMismatch)?;
            for asset in part.media.drain(..) {
                let key = (asset.asset.draft.asset_key.clone(), asset.asset.revision);
                if let Some(old) = media.get(&key) {
                    if old != &asset {
                        return Err(F::IdentityMismatch);
                    }
                } else {
                    media.insert(key, asset);
                }
            }
            if let Some(first) = site.as_mut() {
                if first.design != part.design
                    || first.design_media != part.design_media
                    || first.route_plans != part.route_plans
                    || first.published_route_plans != part.published_route_plans
                {
                    return Err(F::IdentityMismatch);
                }
                first.pages.append(&mut part.pages);
            } else {
                site = Some(part)
            }
        }
        if digest
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
            != self.parts_sha256
        {
            return Err(F::ReadbackMismatch);
        }
        let mut site = site.ok_or(F::ReadbackMismatch)?;
        site.media = media.into_values().collect();
        site.pages
            .sort_unstable_by(|a, b| a.url_path.cmp(&b.url_path));
        site.validate(tenant).map_err(|_| F::IdentityMismatch)?;
        Ok(site)
    }
}
pub struct ReadSnapshot;
impl Operation for ReadSnapshot {
    type Input = DraftSelection;
    type Output = SnapshotRef;
    type Failure = SnapshotFailure;
    fn contract() -> OperationContract {
        publishing_contract(
            "publishing.snapshot.read",
            "postgres_store",
            &[("input", "publishing.snapshot.selection")],
            ("output", "publishing.snapshot.pinned"),
            Some("postgres.publishing.snapshot.read"),
        )
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BuildProgress {
    pub rendered: u32,
    pub reused: u32,
    pub resumed: u32,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BuildReceipt {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<BuildProgress>,
    pub snapshot: SnapshotRef,
    pub snapshot_hash: String,
    pub manifest_hash: String,
    pub file_count: u32,
    pub total_bytes: u64,
    pub largest_file_bytes: u64,
    pub files_over_25_mib: u32,
    pub excess_free_files: u32,
    pub excess_paid_files: u32,
}
pub struct BuildPinned;
impl Operation for BuildPinned {
    type Input = SnapshotRef;
    type Output = BuildReceipt;
    type Failure = F;
    fn contract() -> OperationContract {
        publishing_contract(
            "publishing.astro.build",
            "publication_runtime",
            &[("input", "publishing.snapshot.pinned")],
            ("output", "publishing.astro.manifest"),
            Some("publication.astro.build"),
        )
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PreviewRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audit_offset: Option<u32>,
    pub page: PrivateAstroPageReadV1,
    pub manifest_hash: String,
    pub viewport_width_css_px: u32,
    pub viewport_height_css_px: u32,
    pub observe_browser: bool,
}
impl PreviewRequest {
    pub fn browser_request(&self) -> PrivateAstroBrowserRequestV1 {
        let mut page = self.page.clone();
        page.byte_offset = 0;
        PrivateAstroBrowserRequestV1 {
            page,
            viewport_width_css_px: self.viewport_width_css_px,
            viewport_height_css_px: self.viewport_height_css_px,
        }
    }
    pub fn validate(&self) -> Result<(), F> {
        self.page.validate()?;
        if !hex(&self.manifest_hash, 64) {
            return Err(F::InvalidInput);
        }
        self.browser_request().validate()
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PreviewReceipt {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audit: Option<audit::PageAudit>,
    pub request: PreviewRequest,
    pub page: PrivateAstroPageV1,
    pub title: String,
    pub canonical: Option<String>,
    pub description: Option<String>,
    pub links: Vec<String>,
    pub link_count: u32,
    pub browser: Option<PrivateAstroBrowserObservationV1>,
}
pub struct ReadPreview;
impl Operation for ReadPreview {
    type Input = PreviewRequest;
    type Output = PreviewReceipt;
    type Failure = F;
    fn contract() -> OperationContract {
        let mut contract = publishing_contract(
            "publishing.preview.read",
            "publication_runtime",
            &[("input", "publishing.preview.read_request")],
            ("output", "publishing.preview.page"),
            Some("publication.preview.read_v2"),
        );
        contract.reference = operation_protocol::OperationRef {
            id: "publishing.preview.read".into(),
            revision: 2,
        };
        for schema in contract
            .inputs
            .values_mut()
            .chain(contract.outputs.values_mut())
        {
            schema.revision = 2
        }
        contract
    }
}

impl PreviewReceipt {
    /// Extract from verified full HTML, including when returning a later chunk.
    pub fn from_html(
        request: PreviewRequest,
        page: PrivateAstroPageV1,
        html: &str,
    ) -> Result<Self, F> {
        use scraper::{Html, Selector};
        let document = Html::parse_document(html);
        let selector = |s| Selector::parse(s).expect("static preview selector");
        let text = |s| {
            document
                .select(&selector(s))
                .next()
                .map(|el| el.text().collect::<String>())
        };
        let attr = |s, name| {
            document
                .select(&selector(s))
                .next()
                .and_then(|el| el.value().attr(name))
                .map(str::to_owned)
        };
        let title = text("head title").ok_or(F::ContentMismatch)?;
        let canonical = attr("head link[rel~=canonical i]", "href");
        let description = attr("head meta[name=description i]", "content");
        let mut links = Vec::new();
        let mut link_count = 0;
        let mut remaining = 8192usize;
        for link in document
            .select(&selector("a[href]"))
            .filter_map(|el| el.value().attr("href"))
        {
            link_count += 1;
            if links.len() < 64 && link.len() <= remaining {
                remaining -= link.len();
                links.push(link.to_owned());
            } else {
                remaining = 0;
            }
        }
        Ok(Self {
            request,
            page,
            title,
            canonical,
            description,
            links,
            link_count,
            browser: None,
            audit: None,
        })
    }
}
