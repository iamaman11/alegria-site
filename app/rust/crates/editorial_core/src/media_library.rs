//! Authored site media catalogue: metadata and rights are not file storage.
//! Only observed publication-owner results may supply a materialized object.
use std::collections::BTreeMap;

use media_asset_contracts::{MediaFormatV1, MediaManifestV1};
use operation_protocol::{ArtifactSchema, OwnerResultV1, PortId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

fn key(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
        })
}

fn label(value: &str, limit: usize) -> bool {
    !value.trim().is_empty() && value.len() <= limit && !value.chars().any(char::is_control)
}

fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn run_id(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
            }
        })
        && value != "00000000-0000-0000-0000-000000000000"
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MediaSiteV1 {
    pub tenant_id: String,
    pub site_key: String,
}

impl MediaSiteV1 {
    pub fn valid_for(&self, tenant: &str) -> bool {
        self.tenant_id == tenant && label(tenant, 128) && key(&self.site_key)
    }

    pub fn context(&self) -> String {
        format!("site|{}", self.site_key)
    }
}

/// Authored rights statement. An owner's assertion is not external legal
/// verification. Unknown and restricted items remain useful private records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MediaRightsV1 {
    Owned {
        evidence: String,
    },
    Licensed {
        license: String,
        evidence: String,
        attribution: Option<String>,
        expires_at_utc_seconds: Option<i64>,
    },
    PublicDomain {
        evidence: String,
    },
    Restricted {
        reason: String,
    },
    Unknown {
        reason: String,
    },
}

impl MediaRightsV1 {
    pub fn valid(&self) -> bool {
        match self {
            Self::Owned { evidence } | Self::PublicDomain { evidence } => label(evidence, 2048),
            Self::Licensed {
                license,
                evidence,
                attribution,
                expires_at_utc_seconds,
            } => {
                label(license, 256)
                    && label(evidence, 2048)
                    && attribution.as_ref().is_none_or(|value| label(value, 2048))
                    && expires_at_utc_seconds.is_none_or(|value| value > 0)
            }
            Self::Restricted { reason } | Self::Unknown { reason } => label(reason, 2048),
        }
    }

    /// The authored declaration permits consideration for publication at the
    /// observed time. It does not itself approve or publish a release.
    pub fn permits_public_use_at(&self, utc_seconds: i64) -> bool {
        self.valid()
            && utc_seconds > 0
            && match self {
                Self::Owned { .. } | Self::PublicDomain { .. } => true,
                Self::Licensed {
                    expires_at_utc_seconds,
                    ..
                } => expires_at_utc_seconds.is_none_or(|expiry| utc_seconds < expiry),
                Self::Restricted { .. } | Self::Unknown { .. } => false,
            }
    }
}

/// A reference to independently confirmed materialization, not a file path
/// or a caller-declared MIME/size. The owner resolves the saved result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MaterializedMediaRefV1 {
    pub run_id: String,
    pub dispatch_key: String,
}

impl MaterializedMediaRefV1 {
    pub fn valid(&self) -> bool {
        run_id(&self.run_id) && digest(&self.dispatch_key)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MediaAssetDraftV1 {
    pub site: MediaSiteV1,
    pub asset_key: String,
    /// Zero creates a resource. Every edit compares the exact last revision.
    pub expected_revision: u64,
    pub title: String,
    pub source: String,
    pub reason: String,
    pub rights: MediaRightsV1,
    pub original: MaterializedMediaRefV1,
    /// Author-declared variants, not a claim that transformation has occurred.
    /// Each has its own independently materialized identity.
    pub variants: BTreeMap<String, MaterializedMediaRefV1>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MediaLibraryFailureV1 {
    ScopeDenied,
    InvalidMetadata,
    InvalidRights,
    InvalidMaterializationReference,
    ReceiptMismatch,
    UnsupportedVariant,
    RevisionConflict,
    PersistenceUnavailable,
    OutcomeUnknown,
    GovernancePending,
    ResultTooLarge,
}

impl std::fmt::Display for MediaLibraryFailureV1 {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "media library: {self:?}")
    }
}

impl std::error::Error for MediaLibraryFailureV1 {}

impl MediaLibraryFailureV1 {
    pub fn retryable(self) -> bool {
        matches!(self, Self::GovernancePending | Self::PersistenceUnavailable)
    }

    pub fn diagnostic_message(self) -> String {
        let code = match self {
            Self::ScopeDenied => "scope_denied",
            Self::InvalidMetadata => "invalid_metadata",
            Self::InvalidRights => "invalid_rights",
            Self::InvalidMaterializationReference => "invalid_materialization_reference",
            Self::ReceiptMismatch => "receipt_mismatch",
            Self::UnsupportedVariant => "unsupported_variant",
            Self::RevisionConflict => "revision_conflict",
            Self::PersistenceUnavailable => "persistence_unavailable",
            Self::OutcomeUnknown => "outcome_unknown",
            Self::GovernancePending => "governance_pending",
            Self::ResultTooLarge => "result_too_large",
        };
        operation_protocol::owner_failure_diagnostic::OwnerFailureDiagnosticV1 {
            code: format!("media.library.{code}"),
            item_index: None,
        }
        .temporal_message()
    }
}

use MediaLibraryFailureV1 as Failure;

impl MediaAssetDraftV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !self.site.valid_for(tenant) {
            return Err(Failure::ScopeDenied);
        }
        if !key(&self.asset_key)
            || self.expected_revision >= i64::MAX as u64
            || !label(&self.title, 256)
            || !label(&self.source, 2048)
            || !label(&self.reason, 2048)
            || self.variants.len() > 16
            || self
                .variants
                .keys()
                .any(|name| !key(name) || name == "original")
        {
            return Err(Failure::InvalidMetadata);
        }
        if !self.rights.valid() {
            return Err(Failure::InvalidRights);
        }
        if !self.original.valid() || self.variants.values().any(|reference| !reference.valid()) {
            return Err(Failure::InvalidMaterializationReference);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MaterializedMediaV1 {
    pub reference: MaterializedMediaRefV1,
    pub manifest: MediaManifestV1,
}

/// Internal trusted readback, populated by the owner from its durable receipt
/// ledger, never decoded from an authored catalogue request.
pub struct ObservedMediaMaterialization<'a> {
    pub tenant_id: &'a str,
    pub context_key: &'a str,
    pub operation_id: &'a str,
    pub run_id: &'a str,
    pub dispatch_key: &'a str,
    pub result: &'a OwnerResultV1,
}

impl MaterializedMediaV1 {
    pub fn from_observed(
        site: &MediaSiteV1,
        reference: &MaterializedMediaRefV1,
        observation: ObservedMediaMaterialization<'_>,
    ) -> Result<Self, Failure> {
        if !site.valid_for(observation.tenant_id) || site.context() != observation.context_key {
            return Err(Failure::ScopeDenied);
        }
        if !reference.valid()
            || observation.operation_id != "media.asset.materialize"
            || observation.run_id != reference.run_id
            || observation.dispatch_key != reference.dispatch_key
            || observation.result.dispatch_execution_key != reference.dispatch_key
            || observation.result.receipt_bytes.is_empty()
            || observation.result.outputs.len() != 1
        {
            return Err(Failure::ReceiptMismatch);
        }
        let output = observation
            .result
            .outputs
            .get(&PortId::from("output"))
            .ok_or(Failure::ReceiptMismatch)?;
        if output.schema
            != (ArtifactSchema {
                id: "media.asset.manifest".into(),
                revision: 1,
            })
            || output.scope.tenant_id != site.tenant_id
            || output.scope.run_id != reference.run_id
            || output.payload.len() > 16_384
        {
            return Err(Failure::ReceiptMismatch);
        }
        let manifest: MediaManifestV1 =
            serde_json::from_slice(&output.payload).map_err(|_| Failure::ReceiptMismatch)?;
        manifest
            .validate_identity(&site.tenant_id, observation.context_key)
            .map_err(|_| Failure::ReceiptMismatch)?;
        Ok(Self {
            reference: reference.clone(),
            manifest,
        })
    }
}

/// Immutable metadata revision. Changing rights or bytes does not rewrite
/// a historical page or its existing public artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MediaAssetRevisionV1 {
    pub draft: MediaAssetDraftV1,
    pub revision: u64,
    pub original: MaterializedMediaV1,
    pub variants: BTreeMap<String, MaterializedMediaV1>,
}

impl MediaAssetRevisionV1 {
    pub fn resolve(
        draft: MediaAssetDraftV1,
        original: MaterializedMediaV1,
        variants: BTreeMap<String, MaterializedMediaV1>,
    ) -> Result<Self, Failure> {
        draft.validate(&draft.site.tenant_id)?;
        if original.reference != draft.original || variants.len() != draft.variants.len() {
            return Err(Failure::ReceiptMismatch);
        }
        let context = draft.site.context();
        original
            .manifest
            .validate_identity(&draft.site.tenant_id, &context)
            .map_err(|_| Failure::ReceiptMismatch)?;
        for (name, variant) in &variants {
            if draft.variants.get(name) != Some(&variant.reference) {
                return Err(Failure::ReceiptMismatch);
            }
            variant
                .manifest
                .validate_identity(&draft.site.tenant_id, &context)
                .map_err(|_| Failure::ReceiptMismatch)?;
            // Only raster image variants with observed dimensions are
            // supported by this initial typed rendition relationship.
            let raster = |media: &MaterializedMediaV1| {
                media.manifest.inspection.dimensions.is_some()
                    && matches!(
                        media.manifest.inspection.format,
                        MediaFormatV1::Png
                            | MediaFormatV1::Jpeg
                            | MediaFormatV1::Gif
                            | MediaFormatV1::Webp
                    )
            };
            if !raster(&original) || !raster(variant) {
                return Err(Failure::UnsupportedVariant);
            }
        }
        Ok(Self {
            revision: draft.expected_revision + 1,
            draft,
            original,
            variants,
        })
    }
}


#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MediaLibraryReceiptV1 {
    pub asset: MediaAssetRevisionV1,
    pub principal: String,
    pub dispatch_key: String,
    pub input_sha256: String,
}

impl MediaLibraryReceiptV1 {
    pub fn validate(&self) -> Result<(), Failure> {
        if !label(&self.principal, 256)
            || !digest(&self.dispatch_key)
            || !digest(&self.input_sha256)
            || MediaAssetRevisionV1::resolve(
                self.asset.draft.clone(),
                self.asset.original.clone(),
                self.asset.variants.clone(),
            )? != self.asset
        {
            return Err(Failure::ReceiptMismatch);
        }
        Ok(())
    }
}

fn revision_valid(value: u64) -> bool {
    (1..=i64::MAX as u64).contains(&value)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MediaLibraryReadV1 {
    pub site: MediaSiteV1,
    pub asset_key: String,
    pub revision: Option<u64>,
}

impl MediaLibraryReadV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !self.site.valid_for(tenant) {
            return Err(Failure::ScopeDenied);
        }
        if !key(&self.asset_key) || self.revision.is_some_and(|value| !revision_valid(value)) {
            return Err(Failure::InvalidMetadata);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MediaLibraryStateV1 {
    pub site: MediaSiteV1,
    pub asset_key: String,
    pub latest_revision: Option<u64>,
    pub selected: Option<MediaLibraryReceiptV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MediaLibrarySelectionV1 {
    Current {
        query: Option<String>,
        after: Option<String>,
    },
    History {
        asset_key: String,
        before_revision: Option<u64>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MediaLibraryListV1 {
    pub site: MediaSiteV1,
    pub selection: MediaLibrarySelectionV1,
    pub limit: u16,
}

impl MediaLibraryListV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !self.site.valid_for(tenant) {
            return Err(Failure::ScopeDenied);
        }
        let valid = match &self.selection {
            MediaLibrarySelectionV1::Current { query, after } => {
                query.as_ref().is_none_or(|value| label(value, 128))
                    && after.as_deref().is_none_or(key)
            }
            MediaLibrarySelectionV1::History {
                asset_key,
                before_revision,
            } => {
                key(asset_key)
                    && before_revision.is_none_or(revision_valid)
            }
        };
        if !valid || !(1..=50).contains(&self.limit) {
            return Err(Failure::InvalidMetadata);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MediaLibrarySummaryV1 {
    pub asset_key: String,
    pub revision: u64,
    pub title: String,
    pub format: MediaFormatV1,
    pub content_hash: String,
    pub reason: String,
    pub rights: MediaRightsV1,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MediaLibraryCursorV1 {
    After { asset_key: String },
    Before { revision: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MediaLibraryPageV1 {
    pub site: MediaSiteV1,
    pub entries: Vec<MediaLibrarySummaryV1>,
    pub next: Option<MediaLibraryCursorV1>,
}

impl MediaLibraryPageV1 {
    pub fn validate_for(&self, request: &MediaLibraryListV1) -> Result<(), Failure> {
        if self.site != request.site || self.entries.len() > usize::from(request.limit) {
            return Err(Failure::ReceiptMismatch);
        }
        for item in &self.entries {
            if !key(&item.asset_key)
                || !revision_valid(item.revision)
                || !label(&item.title, 256)
                || !label(&item.reason, 2048)
                || !digest(&item.content_hash)
                || !item.rights.valid()
            {
                return Err(Failure::ReceiptMismatch);
            }
        }
        let last = match &request.selection {
            MediaLibrarySelectionV1::Current { after, .. } => {
                let mut previous = after.as_deref();
                for item in &self.entries {
                    if previous.is_some_and(|value| value >= item.asset_key.as_str()) {
                        return Err(Failure::ReceiptMismatch);
                    }
                    previous = Some(&item.asset_key);
                }
                self.entries.last().map(|item| MediaLibraryCursorV1::After {
                    asset_key: item.asset_key.clone(),
                })
            }
            MediaLibrarySelectionV1::History {
                asset_key,
                before_revision,
            } => {
                let mut previous = *before_revision;
                for item in &self.entries {
                    if &item.asset_key != asset_key
                        || previous.is_some_and(|value| value <= item.revision)
                    {
                        return Err(Failure::ReceiptMismatch);
                    }
                    previous = Some(item.revision);
                }
                self.entries.last().map(|item| MediaLibraryCursorV1::Before {
                    revision: item.revision,
                })
            }
        };
        if self.next.is_some()
            && (self.entries.len() != usize::from(request.limit) || self.next != last)
        {
            return Err(Failure::ReceiptMismatch);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use media_asset_contracts::{MediaDimensionsV1, MediaInspectionLevelV1, MediaInspectionV1};
    use operation_protocol::{AdmittedArtifactV1, RunScope};

    fn observed() -> (MediaSiteV1, MaterializedMediaRefV1, OwnerResultV1) {
        let site = MediaSiteV1 {
            tenant_id: "tenant".into(),
            site_key: "catalog".into(),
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
        let result = OwnerResultV1 {
            dispatch_execution_key: reference.dispatch_key.clone(),
            outputs: BTreeMap::from([(
                PortId::from("output"),
                AdmittedArtifactV1 {
                    schema: ArtifactSchema {
                        id: "media.asset.manifest".into(),
                        revision: 1,
                    },
                    scope: RunScope {
                        tenant_id: site.tenant_id.clone(),
                        run_id: reference.run_id.clone(),
                    },
                    provenance: "observed fixture".into(),
                    payload: serde_json::to_vec(&manifest).unwrap(),
                },
            )]),
            receipt_bytes: vec![1],
        };
        (site, reference, result)
    }

    #[test]
    fn exact_owner_materialization_and_scope_are_required() {
        let (site, reference, mut result) = observed();
        let verify = |site: &MediaSiteV1, result: &OwnerResultV1| {
            MaterializedMediaV1::from_observed(
                site,
                &reference,
                ObservedMediaMaterialization {
                    tenant_id: "tenant",
                    context_key: "site|catalog",
                    operation_id: "media.asset.materialize",
                    run_id: &reference.run_id,
                    dispatch_key: &reference.dispatch_key,
                    result,
                },
            )
        };
        assert!(verify(&site, &result).is_ok());
        let mut foreign = site.clone();
        foreign.site_key = "foreign".into();
        assert_eq!(verify(&foreign, &result), Err(Failure::ScopeDenied));
        result.dispatch_execution_key = "c".repeat(64);
        assert_eq!(verify(&site, &result), Err(Failure::ReceiptMismatch));
    }

    #[test]
    fn expiry_and_restriction_do_not_inherit_public_rights() {
        let rights = MediaRightsV1::Licensed {
            license: "Fixture licence".into(),
            evidence: "Author-provided licence record".into(),
            attribution: Some("Photographer".into()),
            expires_at_utc_seconds: Some(100),
        };
        assert!(rights.permits_public_use_at(99));
        assert!(!rights.permits_public_use_at(100));
        assert!(!MediaRightsV1::Unknown {
            reason: "Not established".into(),
        }
        .permits_public_use_at(99));
        assert!(!MediaRightsV1::Restricted {
            reason: "Private use only".into(),
        }
        .permits_public_use_at(99));
    }
}
