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
