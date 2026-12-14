//! Subject-neutral V06 data contract. Source references are declared lineage,
//! not independent proof of source authenticity. No provider SDK or database.
use std::collections::{BTreeMap, BTreeSet};

use operation_protocol::{IdempotencyPolicy, Operation, OperationContract};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::knowledge_model::KnowledgeScopeV1;
use crate::operations::FactSourceV1;

pub const MAX_EMBEDDING_ITEMS: usize = 16;
pub const MAX_EMBEDDING_TEXT_BYTES: usize = 128 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum EmbeddingModelV1 {
    #[serde(rename = "voyage-4-large")]
    Voyage4Large,
    #[serde(rename = "voyage-4")]
    Voyage4,
    #[serde(rename = "voyage-4-lite")]
    Voyage4Lite,
    #[serde(rename = "voyage-context-4")]
    VoyageContext4,
    #[serde(rename = "voyage-code-4")]
    VoyageCode4,
}

impl EmbeddingModelV1 {
    pub const fn id(self) -> &'static str {
        match self {
            Self::Voyage4Large => "voyage-4-large",
            Self::Voyage4 => "voyage-4",
            Self::Voyage4Lite => "voyage-4-lite",
            Self::VoyageContext4 => "voyage-context-4",
            Self::VoyageCode4 => "voyage-code-4",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum EmbeddingDimensionV1 {
    #[serde(rename = "256")]
    D256,
    #[serde(rename = "512")]
    D512,
    #[serde(rename = "1024")]
    D1024,
    #[serde(rename = "2048")]
    D2048,
}

impl EmbeddingDimensionV1 {
    pub const fn size(self) -> usize {
        match self {
            Self::D256 => 256,
            Self::D512 => 512,
            Self::D1024 => 1024,
            Self::D2048 => 2048,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EmbeddingModeV1 {
    Query,
    Document,
    Peer,
}

/// V1 deliberately uses float32 vectors, with no silent dimension conversion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EmbeddingProfileV1 {
    pub model: EmbeddingModelV1,
    pub dimension: EmbeddingDimensionV1,
    pub mode: EmbeddingModeV1,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EmbeddingTextV1 {
    pub key: String,
    pub text: String,
    pub source: Option<FactSourceV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EmbeddingDocumentV1 {
    pub key: String,
    pub chunks: Vec<EmbeddingTextV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum EmbeddingCorpusV1 {
    Text { items: Vec<EmbeddingTextV1> },
    Contextual { documents: Vec<EmbeddingDocumentV1> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EmbeddingRequestV1 {
    pub scope: KnowledgeScopeV1,
    pub profile: EmbeddingProfileV1,
    pub corpus: EmbeddingCorpusV1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EmbeddingFailureV1 {
    InvalidScope,
    InvalidCorpus,
    InvalidProfile,
    BudgetExceeded,
    ProviderUnavailable,
    ReceiptInvalid,
}

impl operation_protocol::OwnerFailureSchema for EmbeddingFailureV1 {
    const SCHEMA_ID: &'static str = "knowledge.embedding_failure";
    const SCHEMA_REVISION: u32 = 1;
}

impl std::fmt::Display for EmbeddingFailureV1 {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl std::error::Error for EmbeddingFailureV1 {}

/// Independent paid computation, without implicit indexing or reranking.
pub struct ComputeEmbeddings;

impl Operation for ComputeEmbeddings {
    type Input = EmbeddingRequestV1;
    type Output = EmbeddingReferenceV1;
    type Failure = EmbeddingFailureV1;

    fn contract() -> OperationContract {
        crate::verified_support_contract::contract(
            "knowledge.embeddings.compute",
            "knowledge_vector",
            &[("input", "knowledge.embedding_request")],
            ("output", "knowledge.embedding_reference"),
            Some("knowledge.embeddings.compute"),
        )
    }
}

/// Immutable paid-result address. The original dispatch key, never the
/// current reuse run or a caller-provided label, determines each point.
pub fn embedding_result_point_id(
    origin: &str,
    ordinal: usize,
) -> Result<String, EmbeddingFailureV1> {
    if !valid_digest(origin) || ordinal >= MAX_EMBEDDING_ITEMS {
        return Err(EmbeddingFailureV1::ReceiptInvalid);
    }
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"alegria:embedding-result:v1:");
    hasher.update(origin.as_bytes());
    hasher.update(&(ordinal as u64).to_le_bytes());
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&hasher.finalize().as_bytes()[..16]);
    Ok(uuid::Uuid::from_bytes(bytes).to_string())
}

pub fn embedding_result_sha256(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut hash = String::with_capacity(64);
    for &byte in Sha256::digest(bytes).iter() {
        hash.push(char::from(HEX[usize::from(byte >> 4)]));
        hash.push(char::from(HEX[usize::from(byte & 15)]));
    }
    hash
}

fn valid_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= 128 && key.trim() == key && !key.chars().any(char::is_control)
}

fn valid_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContextIdentityV1 {
    pub document_key: String,
    pub document_hash: String,
    pub chunk_order: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EmbeddingIdentityV1 {
    pub key: String,
    pub text_hash: String,
    pub source: Option<FactSourceV1>,
    pub context: Option<ContextIdentityV1>,
}

impl EmbeddingIdentityV1 {
    /// Validate one identity without requiring a complete contextual document.
    pub(crate) fn valid_for_profile(&self, profile: EmbeddingProfileV1) -> bool {
        let contextual = profile.model == EmbeddingModelV1::VoyageContext4;
        valid_key(&self.key)
            && valid_digest(&self.text_hash)
            && self
                .source
                .as_ref()
                .is_none_or(|source| source.reference_valid())
            && contextual == self.context.is_some()
            && self.context.as_ref().is_none_or(|context| {
                valid_key(&context.document_key)
                    && valid_digest(&context.document_hash)
                    && context.chunk_order < MAX_EMBEDDING_ITEMS
                    && (profile.mode != EmbeddingModeV1::Query || context.chunk_order == 0)
            })
    }

    fn new(item: &EmbeddingTextV1, context: Option<ContextIdentityV1>) -> Self {
        Self {
            key: item.key.clone(),
            text_hash: blake3::hash(item.text.as_bytes()).to_hex().to_string(),
            source: item.source.clone(),
            context,
        }
    }
}

impl EmbeddingRequestV1 {
    pub fn identities(&self, tenant: &str) -> Result<Vec<EmbeddingIdentityV1>, EmbeddingFailureV1> {
        use EmbeddingFailureV1 as Failure;
        if !self.scope.valid_for(tenant) {
            return Err(Failure::InvalidScope);
        }
        let contextual = self.profile.model == EmbeddingModelV1::VoyageContext4;
        if contextual != matches!(&self.corpus, EmbeddingCorpusV1::Contextual { .. }) {
            return Err(Failure::InvalidProfile);
        }
        let mut keys = BTreeSet::new();
        let mut total_bytes = 0usize;
        let mut identities = Vec::new();
        let mut append = |item: &EmbeddingTextV1, context| {
            if !valid_key(&item.key)
                || !keys.insert(item.key.clone())
                || item.text.trim().is_empty()
                || item.text.contains('\0')
                || item
                    .source
                    .as_ref()
                    .is_some_and(|source| !source.reference_valid())
            {
                return Err(Failure::InvalidCorpus);
            }
            total_bytes = total_bytes
                .checked_add(item.text.len())
                .ok_or(Failure::BudgetExceeded)?;
            if identities.len() >= MAX_EMBEDDING_ITEMS || total_bytes > MAX_EMBEDDING_TEXT_BYTES {
                return Err(Failure::BudgetExceeded);
            }
            identities.push(EmbeddingIdentityV1::new(item, context));
            Ok(())
        };
        match &self.corpus {
            EmbeddingCorpusV1::Text { items } => {
                for item in items {
                    append(item, None)?;
                }
            }
            EmbeddingCorpusV1::Contextual { documents } => {
                let mut document_keys = BTreeSet::new();
                for document in documents {
                    if !valid_key(&document.key)
                        || !document_keys.insert(&document.key)
                        || document.chunks.is_empty()
                        || (self.profile.mode == EmbeddingModeV1::Query
                            && document.chunks.len() != 1)
                    {
                        return Err(Failure::InvalidCorpus);
                    }
                    // Ordered, length-prefixed text; different boundaries or
                    // neighboring chunks change the contextual identity.
                    let mut digest = blake3::Hasher::new();
                    for chunk in &document.chunks {
                        digest.update(&(chunk.text.len() as u64).to_le_bytes());
                        digest.update(chunk.text.as_bytes());
                    }
                    let document_hash = digest.finalize().to_hex().to_string();
                    for (chunk_order, chunk) in document.chunks.iter().enumerate() {
                        append(
                            chunk,
                            Some(ContextIdentityV1 {
                                document_key: document.key.clone(),
                                document_hash: document_hash.clone(),
                                chunk_order,
                            }),
                        )?;
                    }
                }
            }
        }
        if identities.is_empty() {
            return Err(Failure::InvalidCorpus);
        }
        Ok(identities)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EmbeddedItemV1 {
    pub identity: EmbeddingIdentityV1,
    pub vector: Vec<f32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EmbeddingSetV1 {
    pub scope: KnowledgeScopeV1,
    pub profile: EmbeddingProfileV1,
    pub items: Vec<EmbeddedItemV1>,
}

/// Exact physical point address in the selected model/dimension collection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EmbeddingPointAddressV1 {
    pub origin: String,
    pub ordinal: usize,
}

/// A bounded immutable result locator, not a second store of vector arrays.
/// The owner must independently check the confirmed ledger and exact Qdrant
/// bytes before treating a supplied reference as an actual result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EmbeddingReferenceV1 {
    pub scope: KnowledgeScopeV1,
    pub profile: EmbeddingProfileV1,
    pub origin: String,
    pub request_sha256: String,
    pub result_sha256: String,
    pub items: Vec<EmbeddingIdentityV1>,
    pub points: Vec<EmbeddingPointAddressV1>,
}

fn validate_identities(
    scope: &KnowledgeScopeV1,
    profile: EmbeddingProfileV1,
    items: &[EmbeddingIdentityV1],
    tenant: &str,
) -> Result<(), EmbeddingFailureV1> {
    use EmbeddingFailureV1 as Failure;
    if !scope.valid_for(tenant) {
        return Err(Failure::InvalidScope);
    }
    let mut keys = BTreeSet::new();
    if items.is_empty()
        || items.len() > MAX_EMBEDDING_ITEMS
        || items
            .iter()
            .any(|item| !item.valid_for_profile(profile) || !keys.insert(&item.key))
    {
        return Err(Failure::ReceiptInvalid);
    }
    let mut documents = BTreeMap::new();
    for item in items {
        if let Some(context) = &item.context {
            let (hash, next_order) = documents
                .entry(context.document_key.as_str())
                .or_insert((context.document_hash.as_str(), 0usize));
            if *hash != context.document_hash.as_str()
                || *next_order != context.chunk_order
                || (profile.mode == EmbeddingModeV1::Query && *next_order != 0)
            {
                return Err(Failure::ReceiptInvalid);
            }
            *next_order += 1;
        }
    }
    Ok(())
}

impl EmbeddingReferenceV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), EmbeddingFailureV1> {
        if !valid_digest(&self.origin)
            || !valid_digest(&self.request_sha256)
            || !valid_digest(&self.result_sha256)
            || self.points.len() != self.items.len()
            || self
                .points
                .iter()
                .any(|point| !valid_digest(&point.origin) || point.ordinal >= MAX_EMBEDDING_ITEMS)
        {
            return Err(EmbeddingFailureV1::ReceiptInvalid);
        }
        validate_identities(&self.scope, self.profile, &self.items, tenant)
    }

    pub fn validate_source(&self, tenant: &str) -> Result<(), EmbeddingFailureV1> {
        self.validate(tenant)?;
        let mut sources = BTreeSet::new();
        if self.profile.mode != EmbeddingModeV1::Document
            || self.items.iter().any(|item| {
                item.source.as_ref().is_none_or(|source| {
                    !sources.insert((&source.source_key, &source.snapshot_ref, &source.section_id))
                })
            })
        {
            return Err(EmbeddingFailureV1::InvalidProfile);
        }
        Ok(())
    }

    pub fn from_result(
        request_bytes: &[u8],
        result: &EmbeddingSetV1,
        origin: &str,
        tenant: &str,
    ) -> Result<Self, EmbeddingFailureV1> {
        let points = (0..result.items.len())
            .map(|ordinal| EmbeddingPointAddressV1 {
                origin: origin.into(),
                ordinal,
            })
            .collect();
        Self::from_addressed_result(request_bytes, result, origin, points, tenant)
    }

    pub fn from_addressed_result(
        request_bytes: &[u8],
        result: &EmbeddingSetV1,
        origin: &str,
        points: Vec<EmbeddingPointAddressV1>,
        tenant: &str,
    ) -> Result<Self, EmbeddingFailureV1> {
        let bytes = result.canonical_bytes(tenant)?;
        let reference = Self {
            scope: result.scope.clone(),
            profile: result.profile,
            origin: origin.into(),
            request_sha256: embedding_result_sha256(request_bytes),
            result_sha256: embedding_result_sha256(&bytes),
            items: result
                .items
                .iter()
                .map(|item| item.identity.clone())
                .collect(),
            points,
        };
        reference.validate(tenant)?;
        Ok(reference)
    }

    pub fn verify(&self, result: &EmbeddingSetV1, tenant: &str) -> Result<(), EmbeddingFailureV1> {
        self.validate(tenant)?;
        if self.scope != result.scope
            || self.profile != result.profile
            || self
                .items
                .iter()
                .ne(result.items.iter().map(|item| &item.identity))
            || self.result_sha256 != embedding_result_sha256(&result.canonical_bytes(tenant)?)
        {
            return Err(EmbeddingFailureV1::ReceiptInvalid);
        }
        Ok(())
    }
}

/// Explicit bounded materialization for pure algorithms that need coordinates.
/// Search and indexing consume the reference directly.
pub struct ReadEmbeddingResult;

impl Operation for ReadEmbeddingResult {
    type Input = EmbeddingReferenceV1;
    type Output = EmbeddingSetV1;
    type Failure = EmbeddingFailureV1;

    fn contract() -> OperationContract {
        let mut contract = crate::verified_support_contract::contract(
            "knowledge.embeddings.read",
            "knowledge_vector",
            &[("input", "knowledge.embedding_reference")],
            ("output", "knowledge.embedding_set"),
            Some("qdrant.knowledge.embeddings.read"),
        );
        contract.idempotency = IdempotencyPolicy::Idempotent;
        contract
    }
}

impl EmbeddingSetV1 {
    pub fn canonical_bytes(&self, tenant: &str) -> Result<Vec<u8>, EmbeddingFailureV1> {
        self.validate(tenant)?;
        serde_json::to_vec(self).map_err(|_| EmbeddingFailureV1::ReceiptInvalid)
    }

    pub fn validate(&self, tenant: &str) -> Result<(), EmbeddingFailureV1> {
        let identities: Vec<_> = self
            .items
            .iter()
            .map(|item| item.identity.clone())
            .collect();
        validate_identities(&self.scope, self.profile, &identities, tenant)?;
        if self.items.iter().any(|item| {
            item.vector.len() != self.profile.dimension.size()
                || !item.vector.iter().all(|value| value.is_finite())
                || !item.vector.iter().any(|value| *value != 0.0)
        }) {
            return Err(EmbeddingFailureV1::ReceiptInvalid);
        }
        Ok(())
    }

    pub fn validate_for(
        &self,
        request: &EmbeddingRequestV1,
        tenant: &str,
    ) -> Result<(), EmbeddingFailureV1> {
        let identities = request.identities(tenant)?;
        self.validate(tenant)?;
        if self.scope != request.scope
            || self.profile != request.profile
            || self
                .items
                .iter()
                .map(|item| &item.identity)
                .ne(identities.iter())
        {
            return Err(EmbeddingFailureV1::ReceiptInvalid);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_receipt_is_standard_lowercase_hex() {
        assert_eq!(
            embedding_result_sha256(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    fn text(key: &str, value: &str) -> EmbeddingTextV1 {
        EmbeddingTextV1 {
            key: key.into(),
            text: value.into(),
            source: None,
        }
    }

    fn request() -> EmbeddingRequestV1 {
        EmbeddingRequestV1 {
            scope: KnowledgeScopeV1 {
                tenant_id: "tenant".into(),
                site_key: "catalog".into(),
                topic_key: "furniture".into(),
            },
            profile: EmbeddingProfileV1 {
                model: EmbeddingModelV1::VoyageContext4,
                dimension: EmbeddingDimensionV1::D256,
                mode: EmbeddingModeV1::Document,
            },
            corpus: EmbeddingCorpusV1::Contextual {
                documents: vec![EmbeddingDocumentV1 {
                    key: "manual".into(),
                    chunks: vec![text("first", "Стол"), text("second", "Table")],
                }],
            },
        }
    }

    #[test]
    fn reference_binds_exact_result_without_carrying_coordinates() {
        let request = request();
        let bytes = serde_json::to_vec(&request).unwrap();
        let set = EmbeddingSetV1 {
            scope: request.scope.clone(),
            profile: request.profile,
            items: request
                .identities("tenant")
                .unwrap()
                .into_iter()
                .map(|identity| EmbeddedItemV1 {
                    identity,
                    vector: vec![0.0625; 256],
                })
                .collect(),
        };
        let reference =
            EmbeddingReferenceV1::from_result(&bytes, &set, &"a".repeat(64), "tenant").unwrap();
        assert_eq!(reference.verify(&set, "tenant"), Ok(()));
        assert_eq!(reference.request_sha256, embedding_result_sha256(&bytes));
        let encoded = serde_json::to_string(&reference).unwrap();
        assert!(!encoded.contains("\"vector\""));
        assert!(!encoded.contains("Table"));
        assert!(reference.validate("other").is_err());
        let mut changed = set.clone();
        changed.items[0].vector[0] = 0.125;
        assert!(reference.verify(&changed, "tenant").is_err());
        let mut changed = reference.clone();
        changed.items[0].text_hash = "b".repeat(64);
        assert!(changed.verify(&set, "tenant").is_err());
        changed = reference.clone();
        changed.items.swap(0, 1);
        assert!(changed.validate("tenant").is_err());
        changed = reference.clone();
        changed.origin = "invalid".into();
        assert!(changed.validate("tenant").is_err());
        assert!(reference.validate_source("tenant").is_err());
    }

    #[test]
    fn exact_context_and_vector_identity() {
        let mut request = request();
        let identities = request.identities("tenant").unwrap();
        let mut set = EmbeddingSetV1 {
            scope: request.scope.clone(),
            profile: request.profile,
            items: identities
                .into_iter()
                .map(|identity| EmbeddedItemV1 {
                    identity,
                    vector: vec![0.1; 256],
                })
                .collect(),
        };
        assert_eq!(set.validate_for(&request, "tenant"), Ok(()));
        assert_eq!(
            set.validate_for(&request, "other"),
            Err(EmbeddingFailureV1::InvalidScope)
        );
        set.items.swap(0, 1);
        assert!(set.validate_for(&request, "tenant").is_err());
        set.items.swap(0, 1);
        let EmbeddingCorpusV1::Contextual { documents } = &mut request.corpus else {
            unreachable!()
        };
        documents[0].chunks[1].text = "Chair".into();
        assert!(set.validate_for(&request, "tenant").is_err());
        set.items[0].vector[0] = f32::NAN;
        assert!(set.validate("tenant").is_err());
    }

    #[test]
    fn independent_context_validation_rejects_mixed_document_revisions() {
        let request = request();
        let mut set = EmbeddingSetV1 {
            scope: request.scope.clone(),
            profile: request.profile,
            items: request
                .identities("tenant")
                .unwrap()
                .into_iter()
                .map(|identity| EmbeddedItemV1 {
                    identity,
                    vector: vec![0.1; 256],
                })
                .collect(),
        };
        assert_eq!(set.validate("tenant"), Ok(()));
        set.items[1].identity.context.as_mut().unwrap().chunk_order = 0;
        assert_eq!(
            set.validate("tenant"),
            Err(EmbeddingFailureV1::ReceiptInvalid)
        );
        let context = set.items[1].identity.context.as_mut().unwrap();
        context.chunk_order = 1;
        context.document_hash = "0".repeat(64);
        assert!(set.validate("tenant").is_err());
        set.items[1].identity.context = request.identities("tenant").unwrap()[1].context.clone();
        set.profile.mode = EmbeddingModeV1::Query;
        assert!(set.validate("tenant").is_err());
    }

    #[test]
    fn incompatible_profile_and_grouped_queries_are_rejected() {
        let mut request = request();
        request.profile.mode = EmbeddingModeV1::Query;
        assert_eq!(
            request.identities("tenant"),
            Err(EmbeddingFailureV1::InvalidCorpus)
        );
        request.profile.model = EmbeddingModelV1::Voyage4;
        assert_eq!(
            request.identities("tenant"),
            Err(EmbeddingFailureV1::InvalidProfile)
        );
    }
}
