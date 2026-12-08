//! Derived source vectors. PostgreSQL remains the authority for source bytes,
//! scope, freshness and permission. A vector match is only a read locator.
use std::collections::{BTreeMap, BTreeSet};

use operation_protocol::{IdempotencyPolicy, Operation, OperationContract};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::knowledge_model::{EvidenceSectionV1, KnowledgeScopeV1};
use crate::operations::FactSourceV1;
use crate::source_catalog::{SourceCatalogReadV1, SourceCatalogSelectionV1};
use crate::vector_embedding_contract::{
    EmbeddingFailureV1, EmbeddingIdentityV1, EmbeddingModeV1, EmbeddingRequestV1, EmbeddingSetV1,
};

pub const MAX_SOURCE_HITS: u16 = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceVectorSearchPolicyV1 {
    pub limit: u16,
}

impl SourceVectorSearchPolicyV1 {
    pub fn validate(self) -> Result<(), EmbeddingFailureV1> {
        if !(1..=MAX_SOURCE_HITS).contains(&self.limit) {
            return Err(EmbeddingFailureV1::InvalidCorpus);
        }
        Ok(())
    }
}

pub struct SearchSourceVectors;

impl Operation for SearchSourceVectors {
    type Input = SourceVectorSearchV1;
    type Output = SourceVectorMatchesV1;
    type Failure = EmbeddingFailureV1;

    fn contract() -> OperationContract {
        let mut contract = crate::verified_support_contract::contract(
            "knowledge.source_vectors.search",
            "knowledge_vector",
            &[
                ("query", "knowledge.embedding_set"),
                ("policy", "knowledge.source_vector_search_policy"),
            ],
            ("output", "knowledge.source_vector_matches"),
            Some("qdrant.knowledge.source_vectors.search"),
        );
        contract.idempotency = IdempotencyPolicy::Idempotent;
        contract
    }
}

/// One physical vector space per active model and dimension. A read must
/// never create a collection or silently select another model or dimension.
pub fn source_vector_collection(
    profile: crate::vector_embedding_contract::EmbeddingProfileV1,
) -> String {
    format!(
        "knowledge_source_v1_{}_{}",
        profile.model.id(),
        profile.dimension.size()
    )
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceVectorSearchV1 {
    pub query: EmbeddingSetV1,
    pub limit: u16,
}

impl SourceVectorSearchV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), EmbeddingFailureV1> {
        self.query.validate(tenant)?;
        if self.query.profile.mode != EmbeddingModeV1::Query
            || self.query.items.len() != 1
            || !(1..=MAX_SOURCE_HITS).contains(&self.limit)
        {
            return Err(EmbeddingFailureV1::InvalidProfile);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceVectorHitV1 {
    pub identity: EmbeddingIdentityV1,
    pub score: f32,
    /// Exact saved section to read through the canonical source catalog.
    pub read: SourceCatalogReadV1,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceVectorMatchesV1 {
    pub query: EmbeddingIdentityV1,
    pub profile: crate::vector_embedding_contract::EmbeddingProfileV1,
    pub scope: KnowledgeScopeV1,
    pub hits: Vec<SourceVectorHitV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceVectorIndexReceiptV1 {
    pub scope: KnowledgeScopeV1,
    pub profile: crate::vector_embedding_contract::EmbeddingProfileV1,
    pub point_ids: Vec<String>,
}

/// The original request, actual embedded result and exact saved sections must
/// agree. A runtime must also attest their respective owner histories before
/// calling the index adapter; matching supplied bytes alone is not authority.
pub fn verify_source_projection(
    request: &EmbeddingRequestV1,
    set: &EmbeddingSetV1,
    sections: &[EvidenceSectionV1],
    tenant: &str,
) -> Result<(), EmbeddingFailureV1> {
    use EmbeddingFailureV1 as Failure;
    set.validate_for(request, tenant)?;
    if set.profile.mode != EmbeddingModeV1::Document || sections.len() != set.items.len() {
        return Err(Failure::InvalidProfile);
    }
    let mut exact = BTreeMap::new();
    for section in sections {
        let source = &section.source;
        if section.scope != set.scope
            || !source.reference_valid()
            || section.text.trim().is_empty()
            || exact.insert(source_key(source), &section.text).is_some()
        {
            return Err(Failure::InvalidCorpus);
        }
    }
    let mut seen = BTreeSet::new();
    for item in &set.items {
        let source = item
            .identity
            .source
            .as_ref()
            .ok_or(Failure::InvalidCorpus)?;
        let key = source_key(source);
        let text = exact.get(&key).ok_or(Failure::ReceiptInvalid)?;
        if !seen.insert(key)
            || item.identity.text_hash != blake3::hash(text.as_bytes()).to_hex().as_str()
        {
            return Err(Failure::ReceiptInvalid);
        }
    }
    Ok(())
}

fn source_key(source: &FactSourceV1) -> (&str, &str, &str) {
    (&source.source_key, &source.snapshot_ref, &source.section_id)
}

pub fn exact_source_read(scope: &KnowledgeScopeV1, source: FactSourceV1) -> SourceCatalogReadV1 {
    SourceCatalogReadV1 {
        scope: scope.clone(),
        selection: SourceCatalogSelectionV1::ExactSection { reference: source },
    }
}

/// Stable projection identity without separator ambiguity. The full model
/// profile and contextual revision participate in identity, so reindexing an
/// unchanged fragment is idempotent and a changed vector space cannot replace
/// an earlier version. The vector itself is deliberately not an identifier.
pub fn source_point_id(
    scope: &KnowledgeScopeV1,
    profile: crate::vector_embedding_contract::EmbeddingProfileV1,
    identity: &EmbeddingIdentityV1,
) -> Result<String, EmbeddingFailureV1> {
    let source = identity
        .source
        .as_ref()
        .ok_or(EmbeddingFailureV1::InvalidCorpus)?;
    let mut hasher = blake3::Hasher::new();
    let mut add = |value: &str| {
        hasher.update(&(value.len() as u64).to_le_bytes());
        hasher.update(value.as_bytes());
    };
    add("knowledge.source_vector.v1");
    add(&scope.tenant_id);
    add(&scope.site_key);
    add(&scope.topic_key);
    add(profile.model.id());
    add(&profile.dimension.size().to_string());
    add(match profile.mode {
        EmbeddingModeV1::Document => "document",
        EmbeddingModeV1::Query => "query",
        EmbeddingModeV1::Peer => "peer",
    });
    add(&source.source_key);
    add(&source.snapshot_ref);
    add(&source.section_id);
    add(&identity.text_hash);
    if let Some(context) = &identity.context {
        add(&context.document_key);
        add(&context.document_hash);
        add(&context.chunk_order.to_string());
    }
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&hasher.finalize().as_bytes()[..16]);
    bytes[6] = (bytes[6] & 15) | 64;
    bytes[8] = (bytes[8] & 63) | 128;
    Ok(uuid::Uuid::from_bytes(bytes).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vector_embedding_contract::{
        EmbeddedItemV1, EmbeddingCorpusV1, EmbeddingDimensionV1, EmbeddingModelV1,
        EmbeddingProfileV1, EmbeddingTextV1,
    };

    #[test]
    fn projection_pins_saved_section_scope_and_text() {
        let scope = KnowledgeScopeV1 {
            tenant_id: "tenant".into(),
            site_key: "catalog".into(),
            topic_key: "tables".into(),
        };
        let source = FactSourceV1 {
            source_key: "authored:one".into(),
            snapshot_ref: "revision-one".into(),
            section_id: "section-one".into(),
        };
        let profile = EmbeddingProfileV1 {
            model: EmbeddingModelV1::Voyage4,
            dimension: EmbeddingDimensionV1::D256,
            mode: EmbeddingModeV1::Document,
        };
        let request = EmbeddingRequestV1 {
            scope: scope.clone(),
            profile,
            corpus: EmbeddingCorpusV1::Text {
                items: vec![EmbeddingTextV1 {
                    key: "one".into(),
                    text: "exact source".into(),
                    source: Some(source.clone()),
                }],
            },
        };
        let set = EmbeddingSetV1 {
            scope: scope.clone(),
            profile,
            items: vec![EmbeddedItemV1 {
                identity: request.identities("tenant").unwrap().remove(0),
                vector: vec![0.1; 256],
            }],
        };
        let mut section = EvidenceSectionV1 {
            scope: scope.clone(),
            source: source.clone(),
            text: "exact source".into(),
        };
        assert!(verify_source_projection(&request, &set, &[section.clone()], "tenant").is_ok());
        section.text.push('!');
        assert!(verify_source_projection(&request, &set, &[section], "tenant").is_err());
        let identity = &set.items[0].identity;
        let first = source_point_id(&scope, profile, identity).unwrap();
        let mut relabeled = identity.clone();
        relabeled.key = "another-label".into();
        assert_eq!(first, source_point_id(&scope, profile, &relabeled).unwrap());
        assert_eq!(first, source_point_id(&scope, profile, identity).unwrap());
        let mut other = scope;
        other.topic_key = "chairs".into();
        assert_ne!(first, source_point_id(&other, profile, identity).unwrap());
        let mut changed = identity.clone();
        changed.source.as_mut().unwrap().snapshot_ref = "revision-two".into();
        assert_ne!(first, source_point_id(&other, profile, &changed).unwrap());
    }
}
