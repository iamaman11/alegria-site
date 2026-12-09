//! Publishing operations on the shared typed media contracts.
use operation_protocol::{Operation, OperationContract};

use crate::publishing_contracts::{publishing_contract, PublishingFailureV1 as Failure};

pub use media_asset_contracts::{
    MediaContentV1, MediaDimensionsV1, MediaFormatV1, MediaInspectRequestV1,
    MediaInspectionLevelV1, MediaInspectionV1, MediaManifestV1, MediaMaterializeRequestV1,
    MediaSourceV1,
};

pub struct InspectMediaAsset;

impl Operation for InspectMediaAsset {
    type Input = MediaInspectRequestV1;
    type Output = MediaInspectionV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        publishing_contract(
            "media.asset.inspect",
            "publication_runtime",
            &[("input", "media.asset.inspect_request")],
            ("output", "media.asset.inspection"),
            Some("publication.media.inspect"),
        )
    }
}

pub struct MaterializeMediaAsset;

impl Operation for MaterializeMediaAsset {
    type Input = MediaMaterializeRequestV1;
    type Output = MediaManifestV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        publishing_contract(
            "media.asset.materialize",
            "publication_runtime",
            &[("input", "media.asset.materialize_request")],
            ("output", "media.asset.manifest"),
            Some("publication.media.materialize"),
        )
    }
}
