use operation_protocol::{Operation, OperationContract, OperationRef};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

use crate::{
    vector_embedding_contract::EmbeddingFailureV1 as Failure,
    vector_multimodal::{
        MultimodalHitV1, MultimodalIdentityV1, MultimodalMediaRefV1, MultimodalPartIdentityV1,
        MultimodalSearchV1, MultimodalSelectionV1, SearchMultimodal,
    },
};

const MAX_MEDIA_VERSIONS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScopedMultimodalSearchV2 {
    pub corpus: MultimodalSearchV1,
    #[schemars(length(min = 1, max = MAX_MEDIA_VERSIONS))]
    pub allowed_assets: Vec<MultimodalMediaRefV1>,
}

impl ScopedMultimodalSearchV2 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        self.corpus.validate(tenant)?;
        let mut hashes = BTreeSet::new();
        if self.allowed_assets.is_empty()
            || self.allowed_assets.len() > MAX_MEDIA_VERSIONS
            || self.corpus.selection == MultimodalSelectionV1::Text
            || self
                .allowed_assets
                .iter()
                .any(|asset| !asset.valid() || !hashes.insert(asset.content_hash.as_str()))
        {
            return Err(Failure::InvalidCorpus);
        }
        Ok(())
    }

    pub fn includes(&self, item: &MultimodalIdentityV1) -> bool {
        let assets: Vec<_> = item
            .parts
            .iter()
            .filter_map(|part| match part {
                MultimodalPartIdentityV1::Media { asset } => Some(asset),
                MultimodalPartIdentityV1::Text { .. } => None,
            })
            .collect();
        self.corpus.selection.includes(item)
            && !assets.is_empty()
            && assets
                .iter()
                .all(|asset| self.allowed_assets.contains(asset))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScopedMultimodalMatchesV2 {
    pub scope: crate::knowledge_model::KnowledgeScopeV1,
    pub profile: crate::vector_multimodal::MultimodalProfileV1,
    pub selection: MultimodalSelectionV1,
    pub limit: u32,
    pub checked_documents: usize,
    pub eligible_items: usize,
    pub allowed_asset_count: usize,
    pub hits: Vec<MultimodalHitV1>,
}

pub struct SearchScopedMultimodal;

impl Operation for SearchScopedMultimodal {
    type Input = ScopedMultimodalSearchV2;
    type Output = ScopedMultimodalMatchesV2;
    type Failure = Failure;

    fn contract() -> OperationContract {
        let mut contract = crate::verified_support_contract::contract(
            "knowledge.multimodal.search",
            "knowledge_vector",
            &[("input", "knowledge.scoped_multimodal_search")],
            ("output", "knowledge.scoped_multimodal_matches"),
            Some("qdrant.knowledge.multimodal.search"),
        );
        contract.reference = OperationRef {
            id: "knowledge.multimodal.search".into(),
            revision: 2,
        };
        contract.idempotency = SearchMultimodal::contract().idempotency;
        contract
    }
}
