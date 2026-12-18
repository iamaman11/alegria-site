//! Independent site-scoped physical media operations.
use std::collections::{BTreeMap, BTreeSet};

use operation_protocol::{
    ArtifactSchema, IdempotencyPolicy, Operation, OperationContract, OperationRef,
};

use crate::publishing_contracts::PublishingFailureV1 as Failure;

pub use media_asset_contracts::{
    ImageRenditionFormatV1, ImageRenditionRequestV1, ImageRenditionV1, MediaContentV1,
    MediaDimensionsV1, MediaFormatV1, MediaInspectionLevelV1, MediaInspectionV1, MediaManifestV1,
    MediaSiteV1, MediaSourceV1, SiteMediaSourceV2,
};

pub struct InspectMediaAsset;

impl Operation for InspectMediaAsset {
    type Input = SiteMediaSourceV2;
    type Output = MediaInspectionV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        OperationContract {
            reference: OperationRef {
                id: "media.asset.inspect".into(),
                revision: 2,
            },
            owner: "publication_runtime".into(),
            inputs: BTreeMap::from([(
                "input".into(),
                ArtifactSchema {
                    id: "media.asset.inspect_request".into(),
                    revision: 2,
                },
            )]),
            outputs: BTreeMap::from([(
                "output".into(),
                ArtifactSchema {
                    id: "media.asset.inspection".into(),
                    revision: 1,
                },
            )]),
            invalidates: BTreeSet::new(),
            effects: BTreeSet::from(["publication.media.inspect".into()]),
            idempotency: IdempotencyPolicy::AtMostOnce,
        }
    }
}

pub struct MaterializeMediaAsset;

impl Operation for MaterializeMediaAsset {
    type Input = SiteMediaSourceV2;
    type Output = MediaManifestV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        OperationContract {
            reference: OperationRef {
                id: "media.asset.materialize".into(),
                revision: 2,
            },
            owner: "publication_runtime".into(),
            inputs: BTreeMap::from([(
                "input".into(),
                ArtifactSchema {
                    id: "media.asset.materialize_request".into(),
                    revision: 2,
                },
            )]),
            outputs: BTreeMap::from([(
                "output".into(),
                ArtifactSchema {
                    id: "media.asset.manifest".into(),
                    revision: 1,
                },
            )]),
            invalidates: BTreeSet::new(),
            effects: BTreeSet::from(["publication.media.materialize".into()]),
            idempotency: IdempotencyPolicy::AtMostOnce,
        }
    }
}

pub struct RenderImageRendition;

impl Operation for RenderImageRendition {
    type Input = ImageRenditionRequestV1;
    type Output = ImageRenditionV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        OperationContract {
            reference: OperationRef {
                id: "media.asset.rendition".into(),
                revision: 1,
            },
            owner: "publication_runtime".into(),
            inputs: BTreeMap::from([(
                "input".into(),
                ArtifactSchema {
                    id: "media.asset.rendition_request".into(),
                    revision: 1,
                },
            )]),
            outputs: BTreeMap::from([(
                "output".into(),
                ArtifactSchema {
                    id: "media.asset.rendition".into(),
                    revision: 1,
                },
            )]),
            invalidates: BTreeSet::new(),
            effects: BTreeSet::from(["publication.media.rendition".into()]),
            idempotency: IdempotencyPolicy::AtMostOnce,
        }
    }
}

/// Match the exact catalogue version and transform before any file work.
#[derive(
    Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct VariantRequest {
    pub asset_key: String,
    pub asset_revision: u64,
    pub transform: ImageRenditionRequestV1,
}

impl VariantRequest {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        crate::media_library::MediaLibraryReadV1 {
            site: self.transform.site.clone(),
            asset_key: self.asset_key.clone(),
            revision: Some(self.asset_revision),
        }
        .validate(tenant)
        .map_err(|_| Failure::InvalidInput)?;
        self.transform.validate(tenant)?;
        Ok(())
    }
}

#[derive(
    Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct AssetVariantManifest {
    pub asset_key: String,
    pub asset_revision: u64,
    pub image: ImageRenditionV1,
}

pub struct RenderAssetVariant;
impl Operation for RenderAssetVariant {
    type Input = VariantRequest;
    type Output = AssetVariantManifest;
    type Failure = Failure;
    fn contract() -> OperationContract {
        let mut op = RenderImageRendition::contract();
        op.reference = OperationRef {
            id: "media.asset.rendition".into(),
            revision: 2,
        };
        for schema in op.inputs.values_mut().chain(op.outputs.values_mut()) {
            schema.revision = 2;
        }
        op.effects = BTreeSet::from(["publication.media.rendition_v2".into()]);
        op
    }
}
