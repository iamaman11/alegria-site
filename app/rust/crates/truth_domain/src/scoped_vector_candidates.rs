use operation_protocol::{IdempotencyPolicy, Operation, OperationContract, OperationRef};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    knowledge_model::KnowledgeScopeV1,
    vector_embedding_contract::{
        EmbeddingFailureV1, EmbeddingModeV1, EmbeddingModelV1, EmbeddingProfileV1,
        EmbeddingReferenceV1,
    },
};

pub const MAX_ENTITY_HITS: u16 = 32;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EntityVectorQueryV2 {
    pub query: EmbeddingReferenceV1,
    pub dictionary_revision: String,
    #[schemars(range(min = 1, max = MAX_ENTITY_HITS))]
    pub limit: u16,
}

impl EntityVectorQueryV2 {
    pub fn validate(&self, tenant: &str) -> Result<(), EmbeddingFailureV1> {
        self.query.validate(tenant)?;
        let revision = &self.dictionary_revision;
        if self.query.profile.mode != EmbeddingModeV1::Query
            || self.query.items.len() != 1
            || !matches!(
                self.query.profile.model,
                EmbeddingModelV1::Voyage4Large
                    | EmbeddingModelV1::Voyage4
                    | EmbeddingModelV1::Voyage4Lite
            )
            || !(1..=MAX_ENTITY_HITS).contains(&self.limit)
            || revision.is_empty()
            || revision.len() > 64
            || !revision
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        {
            return Err(EmbeddingFailureV1::InvalidCorpus);
        }
        Ok(())
    }
}

pub fn entity_dictionary_collection(profile: EmbeddingProfileV1) -> String {
    format!(
        "knowledge_entity_dictionary_v2_{}_{}",
        profile.model.id(),
        profile.dimension.size()
    )
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EntityVectorHitV2 {
    pub canonical_key: String,
    pub cosine: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EntityVectorCandidatesV2 {
    pub scope: KnowledgeScopeV1,
    pub profile: EmbeddingProfileV1,
    pub dictionary_revision: String,
    pub collection: String,
    pub candidate_limit: u16,
    /// Whether the limit was reached. It takes an independent inventory read
    /// to establish full dictionary coverage.
    pub filled_limit: bool,
    pub hits: Vec<EntityVectorHitV2>,
}

pub struct SearchEntityVectorCandidates;

impl Operation for SearchEntityVectorCandidates {
    type Input = EntityVectorQueryV2;
    type Output = EntityVectorCandidatesV2;
    type Failure = EmbeddingFailureV1;

    fn contract() -> OperationContract {
        let mut contract = crate::verified_support_contract::contract(
            "knowledge.vector_candidates.search",
            "knowledge_vector",
            &[("input", "knowledge.scoped_entity_vector_query")],
            ("output", "knowledge.scoped_entity_vector_candidates"),
            Some("qdrant.knowledge.vector_candidates.search"),
        );
        contract.reference = OperationRef {
            id: "knowledge.vector_candidates.search".into(),
            revision: 2,
        };
        contract.idempotency = IdempotencyPolicy::Idempotent;
        contract
    }
}
