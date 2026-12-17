//! Derived source vectors. PostgreSQL remains the authority for source bytes,
//! scope, freshness and permission. A vector match is only a read locator.
use std::collections::{BTreeMap, BTreeSet};

use operation_protocol::{IdempotencyPolicy, Operation, OperationContract};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::knowledge_model::{EvidenceSectionV1, KnowledgeScopeV1};
use crate::knowledge_schema_store::KnowledgeSchemaFailureV1;
use crate::operations::FactSourceV1;
use crate::source_catalog::{
    SourceCatalogReadResultV1, SourceCatalogReadV1, SourceCatalogSelectionV1, SourceFreshnessV1,
    SourceObservationV1, SourceSnapshotSummaryV1,
};
use crate::vector_embedding_contract::{
    EmbeddingCorpusV1, EmbeddingDocumentV1, EmbeddingModelV1, EmbeddingProfileV1, EmbeddingTextV1,
    MAX_EMBEDDING_ITEMS,
};
use crate::vector_embedding_contract::{
    EmbeddingFailureV1, EmbeddingIdentityV1, EmbeddingModeV1, EmbeddingReferenceV1,
    EmbeddingRequestV1, EmbeddingSetV1,
};

pub const MAX_SOURCE_HITS: u16 = 32;
/// Bound per search, not a limit on the indexed corpus.
pub const MAX_SOURCE_EXCLUSIONS: usize = 128;

fn valid_source_exclusions(keys: &[String]) -> bool {
    let mut seen = BTreeSet::new();
    keys.len() <= MAX_SOURCE_EXCLUSIONS
        && keys.iter().all(|key| {
            uuid::Uuid::parse_str(key).is_ok_and(|id| id.to_string() == *key) && seen.insert(key)
        })
}

pub use crate::source_catalog::ExpectedSourceSectionV1;

fn valid_index_inspection(sections: &[ExpectedSourceSectionV1]) -> bool {
    let mut seen = BTreeSet::new();
    sections.len() <= MAX_EMBEDDING_ITEMS
        && sections.iter().all(|section| {
            section.source.reference_valid()
                && section.text_hash.len() == 64
                && section
                    .text_hash
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                && seen.insert(source_key(&section.source))
        })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceIndexSectionObservationV1 {
    pub expected: ExpectedSourceSectionV1,
    /// Exact physical point count with the activation marker.
    pub active_points: u64,
    /// Exact physical point count without the activation marker.
    pub inactive_points: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceIndexObservationV1 {
    /// False only when Qdrant explicitly confirms the collection is absent.
    pub collection_present: bool,
    /// Physical points in the scoped profile, before query exclusions.
    /// Counts include independently addressed copies of a logical section.
    pub active_points: u64,
    /// Only explicitly requested source sections, never the entire corpus.
    pub sections: Vec<SourceIndexSectionObservationV1>,
}

impl SourceIndexObservationV1 {
    fn valid(&self) -> bool {
        (self.collection_present
            || (self.active_points == 0
                && self
                    .sections
                    .iter()
                    .all(|item| item.active_points == 0 && item.inactive_points == 0)))
            && valid_index_inspection(
                &self
                    .sections
                    .iter()
                    .map(|section| section.expected.clone())
                    .collect::<Vec<_>>(),
            )
    }
}

/// Ordered contiguous sections of one immutable source snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceEmbeddingDocumentV1 {
    pub sections: Vec<FactSourceV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PrepareSourceEmbeddingsV1 {
    pub scope: KnowledgeScopeV1,
    pub profile: EmbeddingProfileV1,
    pub documents: Vec<SourceEmbeddingDocumentV1>,
}

impl PrepareSourceEmbeddingsV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), KnowledgeSchemaFailureV1> {
        use KnowledgeSchemaFailureV1 as Failure;
        if !self.scope.valid_for(tenant) {
            return Err(Failure::AdmissionDenied);
        }
        if self.profile.mode != EmbeddingModeV1::Document
            || self.documents.is_empty()
            || self.documents.len() > MAX_EMBEDDING_ITEMS
        {
            return Err(Failure::InvalidInput);
        }
        let mut snapshots = BTreeSet::new();
        let mut sections = BTreeSet::new();
        for document in &self.documents {
            let first = document.sections.first().ok_or(Failure::InvalidInput)?;
            if !snapshots.insert((&first.source_key, &first.snapshot_ref)) {
                return Err(Failure::InvalidInput);
            }
            for section in &document.sections {
                if !section.reference_valid()
                    || section.source_key != first.source_key
                    || section.snapshot_ref != first.snapshot_ref
                    || !sections.insert(source_key(section))
                    || sections.len() > MAX_EMBEDDING_ITEMS
                {
                    return Err(Failure::InvalidInput);
                }
            }
        }
        Ok(())
    }

    /// The PG owner supplies exact catalog reads in requested order. No
    /// caller-authored text or arbitrary vector is used by this operation.
    pub fn prepare(
        &self,
        reads: Vec<SourceCatalogReadResultV1>,
        tenant: &str,
    ) -> Result<EmbeddingRequestV1, KnowledgeSchemaFailureV1> {
        use KnowledgeSchemaFailureV1 as Failure;
        self.validate(tenant)?;
        let mut reads = reads.into_iter();
        let mut documents = Vec::new();
        let mut item_order = 0usize;
        for document in &self.documents {
            let mut chunks = Vec::new();
            for (order, reference) in document.sections.iter().enumerate() {
                let Some(SourceCatalogReadResultV1::Found {
                    source,
                    section,
                    section_content_hash,
                    next_section,
                }) = reads.next()
                else {
                    return Err(Failure::ReceiptInvalid);
                };
                if section.scope != self.scope
                    || &section.source != reference
                    || source.reference.source_key != reference.source_key
                    || source.reference.snapshot_ref != reference.snapshot_ref
                    || section_content_hash
                        != blake3::hash(section.text.as_bytes()).to_hex().as_str()
                    || matches!(
                        source.assessment.freshness,
                        SourceFreshnessV1::Withdrawn | SourceFreshnessV1::ObservationInFuture
                    )
                    || (self.profile.model == EmbeddingModelV1::VoyageContext4
                        && document.sections.get(order + 1).is_some()
                        && next_section.as_ref() != document.sections.get(order + 1))
                {
                    return Err(Failure::ReceiptInvalid);
                }
                chunks.push(EmbeddingTextV1 {
                    key: format!("section-{item_order}"),
                    text: section.text,
                    source: Some(section.source),
                });
                item_order += 1;
            }
            // Stable per source snapshot, independent of user labels or
            // the order in which different documents are requested.
            let reference = &document.sections[0];
            let mut digest = blake3::Hasher::new();
            for part in [&reference.source_key, &reference.snapshot_ref] {
                digest.update(&(part.len() as u64).to_le_bytes());
                digest.update(part.as_bytes());
            }
            let key = digest.finalize().to_hex().to_string();
            documents.push(EmbeddingDocumentV1 { key, chunks });
        }
        if reads.next().is_some() {
            return Err(Failure::ReceiptInvalid);
        }
        let corpus = if self.profile.model == EmbeddingModelV1::VoyageContext4 {
            EmbeddingCorpusV1::Contextual { documents }
        } else {
            EmbeddingCorpusV1::Text {
                items: documents.into_iter().flat_map(|doc| doc.chunks).collect(),
            }
        };
        let request = EmbeddingRequestV1 {
            scope: self.scope.clone(),
            profile: self.profile,
            corpus,
        };
        request
            .identities(tenant)
            .map_err(|_| Failure::ResultTooLarge)?;
        Ok(request)
    }
}

pub struct PrepareSourceEmbeddings;

impl Operation for PrepareSourceEmbeddings {
    type Input = PrepareSourceEmbeddingsV1;
    type Output = EmbeddingRequestV1;
    type Failure = KnowledgeSchemaFailureV1;

    fn contract() -> OperationContract {
        crate::verified_support_contract::contract(
            "evidence.sources.prepare_embeddings",
            "postgres_store",
            &[("input", "evidence.source_embedding_preparation")],
            ("output", "knowledge.embedding_request"),
            Some("postgres.evidence.sources.prepare_embeddings"),
        )
    }
}

/// Explicit ranking algorithm. Native RRF is not a cosine similarity score.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceVectorSearchModeV1 {
    Semantic,
    Hybrid { text: String, prefetch: u16 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SourceVectorScoreKindV1 {
    DenseDot,
    ReciprocalRankFusion,
    LexicalBm25,
    Discovery,
    IndexInspection,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceVectorSearchPolicyV1 {
    #[schemars(range(min = 1, max = MAX_SOURCE_HITS))]
    pub limit: u16,
    pub mode: SourceVectorSearchModeV1,
    pub freshness: SourceSearchFreshnessV1,
    /// Logical hit keys to omit, including all their physical copies.
    #[serde(default)]
    pub exclude: Vec<String>,
    /// Optional bounded inspection of exact expected saved sections.
    #[serde(default)]
    pub inspect: Vec<ExpectedSourceSectionV1>,
}

impl SourceVectorSearchPolicyV1 {
    pub fn validate(&self) -> Result<(), EmbeddingFailureV1> {
        if !(1..=MAX_SOURCE_HITS).contains(&self.limit)
            || !valid_source_exclusions(&self.exclude)
            || !valid_index_inspection(&self.inspect)
        {
            return Err(EmbeddingFailureV1::InvalidCorpus);
        }
        if let SourceVectorSearchModeV1::Hybrid { text, prefetch } = &self.mode {
            if text.trim().is_empty()
                || text.len() > 16 * 1024
                || !(self.limit..=256).contains(prefetch)
            {
                return Err(EmbeddingFailureV1::InvalidCorpus);
            }
        }
        Ok(())
    }

    pub fn validate_query(&self, identity: &EmbeddingIdentityV1) -> Result<(), EmbeddingFailureV1> {
        self.validate()?;
        if identity.source.is_some() {
            return Err(EmbeddingFailureV1::InvalidCorpus);
        }
        if let SourceVectorSearchModeV1::Hybrid { text, .. } = &self.mode {
            if blake3::hash(text.as_bytes()).to_hex().as_str() != identity.text_hash {
                return Err(EmbeddingFailureV1::ReceiptInvalid);
            }
        }
        Ok(())
    }

    pub fn score_kind(&self) -> SourceVectorScoreKindV1 {
        match &self.mode {
            SourceVectorSearchModeV1::Semantic => SourceVectorScoreKindV1::DenseDot,
            SourceVectorSearchModeV1::Hybrid { .. } => {
                SourceVectorScoreKindV1::ReciprocalRankFusion
            }
        }
    }
}

/// Non-paid reads of a derived source projection. A pure inspection
/// neither ranks text nor requires a query embedding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceTextSelectionV1 {
    Lexical {
        text: String,
        #[schemars(range(min = 1, max = MAX_SOURCE_HITS))]
        limit: u16,
        #[serde(default)]
        exclude: Vec<String>,
    },
    InspectIndex,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceTextSearchV1 {
    pub scope: KnowledgeScopeV1,
    pub profile: EmbeddingProfileV1,
    pub selection: SourceTextSelectionV1,
    pub freshness: SourceSearchFreshnessV1,
    #[serde(default)]
    pub inspect: Vec<ExpectedSourceSectionV1>,
}

fn inspection_hash<'a>(sections: impl IntoIterator<Item = &'a ExpectedSourceSectionV1>) -> String {
    let mut digest = blake3::Hasher::new();
    digest.update(b"source-index-inspection-v1");
    for section in sections {
        for part in [
            &section.source.source_key,
            &section.source.snapshot_ref,
            &section.source.section_id,
            &section.text_hash,
        ] {
            digest.update(&(part.len() as u64).to_le_bytes());
            digest.update(part.as_bytes());
        }
    }
    digest.finalize().to_hex().to_string()
}

impl SourceTextSearchV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), EmbeddingFailureV1> {
        if !self.scope.valid_for(tenant) {
            return Err(EmbeddingFailureV1::InvalidScope);
        }
        if self.profile.mode != EmbeddingModeV1::Document {
            return Err(EmbeddingFailureV1::InvalidProfile);
        }
        if !valid_index_inspection(&self.inspect) {
            return Err(EmbeddingFailureV1::InvalidCorpus);
        }
        let valid = match &self.selection {
            SourceTextSelectionV1::Lexical {
                text,
                limit,
                exclude,
            } => {
                !text.trim().is_empty()
                    && text.len() <= 16 * 1024
                    && (1..=MAX_SOURCE_HITS).contains(limit)
                    && valid_source_exclusions(exclude)
            }
            SourceTextSelectionV1::InspectIndex => true,
        };
        if !valid {
            return Err(EmbeddingFailureV1::InvalidCorpus);
        }
        Ok(())
    }

    pub fn query_hash(&self) -> String {
        match &self.selection {
            SourceTextSelectionV1::Lexical { text, .. } => {
                blake3::hash(text.as_bytes()).to_hex().to_string()
            }
            SourceTextSelectionV1::InspectIndex => inspection_hash(&self.inspect),
        }
    }
}

pub struct SearchSourceText;

impl Operation for SearchSourceText {
    type Input = SourceTextSearchV1;
    type Output = SourceSearchCandidatesV1;
    type Failure = EmbeddingFailureV1;

    fn contract() -> OperationContract {
        let mut contract = crate::verified_support_contract::contract(
            "knowledge.source_text.search",
            "knowledge_vector",
            &[("input", "knowledge.source_text_search")],
            ("output", "knowledge.source_search_candidates"),
            Some("qdrant.knowledge.source_text.search"),
        );
        contract.idempotency = IdempotencyPolicy::Idempotent;
        contract
    }
}

/// Select an item from a confirmed embedding result by its logical key.
/// Multiple pairs may share a positive or negative example.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DiscoveryExampleV1 {
    pub reference_index: u16,
    pub key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DiscoveryPairV1 {
    pub positive: DiscoveryExampleV1,
    pub negative: DiscoveryExampleV1,
}

pub const MAX_DISCOVERY_PAIRS: usize = 8;

/// Discovery searches towards the target while preferring the positive
/// side of each example pair. The examples must be from the same document
/// space and scope, and are read from confirmed receipts, not user vectors.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceDiscoveryV1 {
    pub target: EmbeddingReferenceV1,
    pub examples: Vec<EmbeddingReferenceV1>,
    #[schemars(length(min = 1, max = MAX_DISCOVERY_PAIRS))]
    pub pairs: Vec<DiscoveryPairV1>,
    #[schemars(range(min = 1, max = MAX_SOURCE_HITS))]
    pub limit: u16,
    pub freshness: SourceSearchFreshnessV1,
    /// Logical hit keys to omit, including all their physical copies.
    #[serde(default)]
    pub exclude: Vec<String>,
    /// Optional bounded inspection of exact expected saved sections.
    #[serde(default)]
    pub inspect: Vec<ExpectedSourceSectionV1>,
}

impl SourceDiscoveryV1 {
    pub fn example_identity(
        &self,
        example: &DiscoveryExampleV1,
    ) -> Result<&EmbeddingIdentityV1, EmbeddingFailureV1> {
        self.examples
            .get(usize::from(example.reference_index))
            .and_then(|reference| reference.items.iter().find(|item| item.key == example.key))
            .ok_or(EmbeddingFailureV1::InvalidCorpus)
    }

    pub fn validate(&self, tenant: &str) -> Result<(), EmbeddingFailureV1> {
        use EmbeddingFailureV1 as Failure;
        self.target.validate(tenant)?;
        if self.target.profile.mode != EmbeddingModeV1::Query
            || self.target.items.len() != 1
            || self.target.items[0].source.is_some()
            || self.examples.is_empty()
            || self.examples.len() > MAX_DISCOVERY_PAIRS * 2
            || self.pairs.is_empty()
            || self.pairs.len() > MAX_DISCOVERY_PAIRS
            || !(1..=MAX_SOURCE_HITS).contains(&self.limit)
            || !valid_source_exclusions(&self.exclude)
            || !valid_index_inspection(&self.inspect)
        {
            return Err(Failure::InvalidCorpus);
        }
        let mut origins = BTreeSet::new();
        for reference in &self.examples {
            reference.validate_source(tenant)?;
            if reference.scope != self.target.scope
                || reference.profile.model != self.target.profile.model
                || reference.profile.dimension != self.target.profile.dimension
                || !origins.insert(&reference.origin)
            {
                return Err(Failure::InvalidProfile);
            }
        }
        let mut used = BTreeSet::new();
        let mut pairs = BTreeSet::new();
        let mut positives = BTreeSet::new();
        let mut negatives = BTreeSet::new();
        let profile = EmbeddingProfileV1 {
            mode: EmbeddingModeV1::Document,
            ..self.target.profile
        };
        for pair in &self.pairs {
            let positive = self.example_identity(&pair.positive)?;
            let negative = self.example_identity(&pair.negative)?;
            let positive = source_point_id(&self.target.scope, profile, positive)?;
            let negative = source_point_id(&self.target.scope, profile, negative)?;
            if positive == negative || !pairs.insert((positive.clone(), negative.clone())) {
                return Err(Failure::InvalidCorpus);
            }
            positives.insert(positive);
            negatives.insert(negative);
            used.insert(pair.positive.reference_index);
            used.insert(pair.negative.reference_index);
        }
        if used.len() != self.examples.len() || !positives.is_disjoint(&negatives) {
            return Err(Failure::InvalidCorpus);
        }
        Ok(())
    }

    /// Discovery query identity includes the examples but not the continuation
    /// exclusions. Exact dispatched input is separately attested by History.
    pub fn query_hash(&self) -> Result<String, EmbeddingFailureV1> {
        let mut query = self.clone();
        query.exclude.clear();
        query.inspect.clear();
        let bytes = serde_json::to_vec(&query).map_err(|_| EmbeddingFailureV1::InvalidCorpus)?;
        Ok(blake3::hash(&bytes).to_hex().to_string())
    }
}

pub struct DiscoverSourceVectors;

impl Operation for DiscoverSourceVectors {
    type Input = SourceDiscoveryV1;
    type Output = SourceSearchCandidatesV1;
    type Failure = EmbeddingFailureV1;

    fn contract() -> OperationContract {
        let mut contract = crate::verified_support_contract::contract(
            "knowledge.source_vectors.discover",
            "knowledge_vector",
            &[("input", "knowledge.source_discovery")],
            ("output", "knowledge.source_search_candidates"),
            Some("qdrant.knowledge.source_vectors.discover"),
        );
        contract.idempotency = IdempotencyPolicy::Idempotent;
        contract
    }
}

pub struct SearchSourceVectors;

impl Operation for SearchSourceVectors {
    type Input = SourceVectorSearchReferenceV1;
    type Output = SourceSearchCandidatesV1;
    type Failure = EmbeddingFailureV1;

    fn contract() -> OperationContract {
        let mut contract = crate::verified_support_contract::contract(
            "knowledge.source_vectors.search",
            "knowledge_vector",
            &[
                ("query", "knowledge.embedding_reference"),
                ("policy", "knowledge.source_vector_search_policy"),
            ],
            ("output", "knowledge.source_search_candidates"),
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
        "knowledge_paid_vectors_v1_{}_{}",
        profile.model.id(),
        profile.dimension.size()
    )
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceVectorSearchReferenceV1 {
    pub query: EmbeddingReferenceV1,
    pub policy: SourceVectorSearchPolicyV1,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceVectorSearchV1 {
    pub query: EmbeddingSetV1,
    pub policy: SourceVectorSearchPolicyV1,
}

impl SourceVectorSearchV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), EmbeddingFailureV1> {
        self.query.validate(tenant)?;
        if self.query.profile.mode != EmbeddingModeV1::Query || self.query.items.len() != 1 {
            return Err(EmbeddingFailureV1::InvalidProfile);
        }
        self.policy.validate_query(&self.query.items[0].identity)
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
pub struct SourceSearchCandidatesV1 {
    /// Query embedding identity for semantic/hybrid; absent for lexical.
    pub query: Option<EmbeddingIdentityV1>,
    pub query_hash: String,
    /// The indexed document profile, regardless of query representation.
    pub profile: EmbeddingProfileV1,
    pub scope: KnowledgeScopeV1,
    pub score_kind: SourceVectorScoreKindV1,
    pub freshness: SourceSearchFreshnessV1,
    pub limit: u16,
    /// Exclusions applied to this bounded request, not a coverage claim.
    pub exclude: Vec<String>,
    /// Native count observations, not a transactionally consistent snapshot.
    pub index_observation: Option<SourceIndexObservationV1>,
    /// Ranked candidates, not authoritative evidence or a complete corpus.
    pub hits: Vec<SourceVectorHitV1>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SourceSearchFreshnessV1 {
    CurrentLatest,
    IncludeHistorical,
}

impl SourceSearchCandidatesV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), KnowledgeSchemaFailureV1> {
        use KnowledgeSchemaFailureV1 as Failure;
        let digest = |hash: &str| {
            hash.len() == 64
                && hash
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        };
        let query_profile = EmbeddingProfileV1 {
            mode: EmbeddingModeV1::Query,
            ..self.profile
        };
        if !self.scope.valid_for(tenant)
            || self.profile.mode != EmbeddingModeV1::Document
            || (self.score_kind != SourceVectorScoreKindV1::IndexInspection
                && !(1..=MAX_SOURCE_HITS).contains(&self.limit))
            || self.hits.len() > usize::from(self.limit)
            || !valid_source_exclusions(&self.exclude)
            || self
                .index_observation
                .as_ref()
                .is_some_and(|observation| !observation.valid())
            || !digest(&self.query_hash)
            || match (&self.query, self.score_kind) {
                (None, SourceVectorScoreKindV1::LexicalBm25) => false,
                (None, SourceVectorScoreKindV1::IndexInspection) => {
                    self.limit != 0
                        || !self.exclude.is_empty()
                        || self.index_observation.as_ref().is_none_or(|index| {
                            inspection_hash(index.sections.iter().map(|item| &item.expected))
                                != self.query_hash
                        })
                }
                (Some(query), SourceVectorScoreKindV1::Discovery) => {
                    query.source.is_some() || !query.valid_for_profile(query_profile)
                }
                (
                    Some(query),
                    SourceVectorScoreKindV1::DenseDot
                    | SourceVectorScoreKindV1::ReciprocalRankFusion,
                ) => {
                    query.text_hash != self.query_hash
                        || query.source.is_some()
                        || !query.valid_for_profile(query_profile)
                }
                _ => true,
            }
        {
            return Err(Failure::InvalidInput);
        }
        let mut keys = BTreeSet::new();
        for hit in &self.hits {
            let source = hit.identity.source.as_ref().ok_or(Failure::InvalidInput)?;
            if !hit.identity.valid_for_profile(self.profile)
                || hit.read != exact_source_read(&self.scope, source.clone())
                || source_point_id(&self.scope, self.profile, &hit.identity)
                    .map_err(|_| Failure::InvalidInput)?
                    != hit.identity.key
                || self.exclude.contains(&hit.identity.key)
                || !keys.insert(&hit.identity.key)
                || !hit.score.is_finite()
                || match self.score_kind {
                    SourceVectorScoreKindV1::DenseDot => !(-1.0..=1.0).contains(&hit.score),
                    SourceVectorScoreKindV1::Discovery => false,
                    _ => hit.score < 0.0,
                }
            {
                return Err(Failure::InvalidInput);
            }
        }
        if self.hits.windows(2).any(|pair| {
            pair[0].score < pair[1].score
                || (pair[0].score == pair[1].score && pair[0].identity.key > pair[1].identity.key)
        }) {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SourceSearchExclusionV1 {
    SnapshotMissing,
    SectionMissing,
    TextChanged,
    Withdrawn,
    FutureObservation,
    Superseded,
    AmbiguousLatest,
    Stale,
    PolicyUnknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceSearchAssessmentV1 {
    pub hit: SourceVectorHitV1,
    pub exclusion: Option<SourceSearchExclusionV1>,
    pub freshness: Option<SourceFreshnessV1>,
    pub latest_observed_at_utc_seconds: Option<u64>,
    pub snapshot_observed_at_utc_seconds: Option<u64>,
    pub policy_revision: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceSectionAssessmentV1 {
    pub exclusion: Option<SourceSearchExclusionV1>,
    pub freshness: Option<SourceFreshnessV1>,
    pub latest_observed_at_utc_seconds: Option<u64>,
    pub snapshot_observed_at_utc_seconds: Option<u64>,
    pub policy_revision: Option<u64>,
    /// Exact saved section hash supplied by PostgreSQL, not the caller.
    pub catalog_text_hash: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SourceIndexSectionStateV1 {
    NotEligible,
    NoMatchingPoint,
    AwaitingActivation,
    ActiveMarkerObserved,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewedIndexSectionV1 {
    pub observation: SourceIndexSectionObservationV1,
    pub catalog: SourceSectionAssessmentV1,
    pub state: SourceIndexSectionStateV1,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewedSourceIndexV1 {
    pub collection_present: bool,
    /// Earlier physical count, not a transactionally consistent corpus size.
    pub active_points: u64,
    pub sections: Vec<ReviewedIndexSectionV1>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewedSourceSearchV1 {
    pub scope: KnowledgeScopeV1,
    pub profile: EmbeddingProfileV1,
    pub query_hash: String,
    pub score_kind: SourceVectorScoreKindV1,
    pub selection: SourceSearchFreshnessV1,
    pub assessed_at_utc_seconds: u64,
    pub candidate_limit: u16,
    pub candidate_count: usize,
    pub accepted_count: usize,
    pub continuation: SourceSearchContinuationV1,
    /// Exact catalog assessment paired with earlier Qdrant observations.
    pub index_observation: Option<ReviewedSourceIndexV1>,
    /// Original candidate ordering retained. Excluded entries are diagnostic
    /// locators, not evidence. Review never claims index coverage or refill.
    pub assessments: Vec<SourceSearchAssessmentV1>,
}

/// A new bounded search may omit all previously examined hits, including
/// rejected ones. It is not a snapshot cursor or a global rank guarantee.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceSearchContinuationV1 {
    Retry { exclude: Vec<String> },
    NoNewCandidates,
    ExclusionBudgetReached,
    NotApplicable,
}

impl SourceSearchCandidatesV1 {
    fn continuation(&self) -> SourceSearchContinuationV1 {
        if self.score_kind == SourceVectorScoreKindV1::IndexInspection {
            return SourceSearchContinuationV1::NotApplicable;
        }
        if self.hits.is_empty() {
            return SourceSearchContinuationV1::NoNewCandidates;
        }
        let exclude: BTreeSet<_> = self
            .exclude
            .iter()
            .cloned()
            .chain(self.hits.iter().map(|hit| hit.identity.key.clone()))
            .collect();
        if exclude.len() > MAX_SOURCE_EXCLUSIONS {
            return SourceSearchContinuationV1::ExclusionBudgetReached;
        }
        SourceSearchContinuationV1::Retry {
            exclude: exclude.into_iter().collect(),
        }
    }
}

/// Common source revision eligibility for search and paid rerank preparation.
/// All metadata comes from one stable catalog snapshot, never the vector index.
pub(crate) fn assess_source_revision(
    source: &SourceSnapshotSummaryV1,
    reference: &FactSourceV1,
    newest: &[SourceObservationV1],
    assessed_at: u64,
    freshness: SourceSearchFreshnessV1,
    content_exclusion: Option<SourceSearchExclusionV1>,
) -> Result<Option<SourceSearchExclusionV1>, KnowledgeSchemaFailureV1> {
    use KnowledgeSchemaFailureV1 as Failure;
    use SourceSearchExclusionV1 as Exclusion;
    if assessed_at == 0
        || source.reference.source_key != reference.source_key
        || source.reference.snapshot_ref != reference.snapshot_ref
        || source.assessment.assessed_at_utc_seconds != assessed_at
        || newest.is_empty()
        || newest.len() > 2
        || newest.iter().any(|entry| {
            !entry.reference.valid()
                || entry.reference.source_key != reference.source_key
                || entry.observed_at_utc_seconds == 0
                || entry.recorded_at_utc_seconds == 0
        })
        || newest.windows(2).any(|pair| {
            pair[0].reference == pair[1].reference
                || pair[0].observed_at_utc_seconds < pair[1].observed_at_utc_seconds
                || (pair[0].observed_at_utc_seconds == pair[1].observed_at_utc_seconds
                    && pair[0].reference.snapshot_ref <= pair[1].reference.snapshot_ref)
        })
    {
        return Err(Failure::ReceiptInvalid);
    }
    let latest = &newest[0];
    let observed = source.latest_observed_at_utc_seconds;
    if observed == 0 || latest.observed_at_utc_seconds < observed {
        return Err(Failure::ReceiptInvalid);
    }
    let exclusion = if source.assessment.freshness == SourceFreshnessV1::Withdrawn {
        Some(Exclusion::Withdrawn)
    } else if observed > assessed_at
        || source.assessment.freshness == SourceFreshnessV1::ObservationInFuture
    {
        Some(Exclusion::FutureObservation)
    } else if content_exclusion.is_some() {
        content_exclusion
    } else if freshness == SourceSearchFreshnessV1::IncludeHistorical {
        None
    } else if latest.observed_at_utc_seconds > assessed_at {
        Some(Exclusion::FutureObservation)
    } else if observed < latest.observed_at_utc_seconds {
        Some(Exclusion::Superseded)
    } else if newest
        .get(1)
        .is_some_and(|other| other.observed_at_utc_seconds == latest.observed_at_utc_seconds)
    {
        Some(Exclusion::AmbiguousLatest)
    } else if latest.reference.snapshot_ref != reference.snapshot_ref {
        return Err(Failure::ReceiptInvalid);
    } else {
        match source.assessment.freshness {
            SourceFreshnessV1::Current { .. } => None,
            SourceFreshnessV1::Stale { .. } => Some(Exclusion::Stale),
            SourceFreshnessV1::PolicyUnknown => Some(Exclusion::PolicyUnknown),
            _ => return Err(Failure::ReceiptInvalid),
        }
    };
    Ok(exclusion)
}

impl SourceSearchCandidatesV1 {
    /// Reconcile both ranked hits and requested index observations with the
    /// same authoritative catalog read and assessment time.
    pub fn assessment_requests(&self) -> Vec<SourceCatalogReadV1> {
        let mut requests: Vec<_> = self.hits.iter().map(|hit| hit.read.clone()).collect();
        if let Some(index) = &self.index_observation {
            requests.extend(
                index
                    .sections
                    .iter()
                    .map(|section| exact_source_read(&self.scope, section.expected.source.clone())),
            );
        }
        requests
    }

    fn assess_section(
        &self,
        expected: &ExpectedSourceSectionV1,
        read: &SourceCatalogReadResultV1,
        newest: &[SourceObservationV1],
        assessed_at: u64,
    ) -> Result<SourceSectionAssessmentV1, KnowledgeSchemaFailureV1> {
        use KnowledgeSchemaFailureV1 as Failure;
        use SourceSearchExclusionV1 as Exclusion;
        let reference = &expected.source;
        let (source, text_hash) = match read {
            SourceCatalogReadResultV1::SnapshotNotFound => {
                return Ok(SourceSectionAssessmentV1 {
                    exclusion: Some(Exclusion::SnapshotMissing),
                    freshness: None,
                    latest_observed_at_utc_seconds: None,
                    snapshot_observed_at_utc_seconds: None,
                    policy_revision: None,
                    catalog_text_hash: None,
                });
            }
            SourceCatalogReadResultV1::SectionNotFound { source } => (source, None),
            SourceCatalogReadResultV1::Found {
                source,
                section,
                section_content_hash,
                ..
            } => {
                if section.scope != self.scope
                    || &section.source != reference
                    || blake3::hash(section.text.as_bytes()).to_hex().as_str()
                        != section_content_hash.as_str()
                {
                    return Err(Failure::ReceiptInvalid);
                }
                (source, Some(section_content_hash.as_str()))
            }
            _ => return Err(Failure::ReceiptInvalid),
        };
        let content_exclusion = match text_hash.as_ref() {
            None => Some(Exclusion::SectionMissing),
            Some(hash) if *hash != expected.text_hash => Some(Exclusion::TextChanged),
            _ => None,
        };
        let exclusion = assess_source_revision(
            source,
            reference,
            newest,
            assessed_at,
            self.freshness,
            content_exclusion,
        )?;
        Ok(SourceSectionAssessmentV1 {
            exclusion,
            freshness: Some(source.assessment.freshness),
            latest_observed_at_utc_seconds: Some(newest[0].observed_at_utc_seconds),
            snapshot_observed_at_utc_seconds: Some(source.latest_observed_at_utc_seconds),
            policy_revision: source.assessment.policy.as_ref().map(|p| p.policy.revision),
            catalog_text_hash: text_hash.map(str::to_owned),
        })
    }

    pub fn review(
        &self,
        reads: Vec<(SourceCatalogReadResultV1, Vec<SourceObservationV1>)>,
        assessed_at: u64,
        tenant: &str,
    ) -> Result<ReviewedSourceSearchV1, KnowledgeSchemaFailureV1> {
        self.review_catalog(&reads, assessed_at, tenant)
    }

    pub(crate) fn review_catalog(
        &self,
        reads: &[(SourceCatalogReadResultV1, Vec<SourceObservationV1>)],
        assessed_at: u64,
        tenant: &str,
    ) -> Result<ReviewedSourceSearchV1, KnowledgeSchemaFailureV1> {
        use KnowledgeSchemaFailureV1 as Failure;
        self.validate(tenant)?;
        let inspected = self
            .index_observation
            .as_ref()
            .map_or(0, |index| index.sections.len());
        if assessed_at == 0 || reads.len() != self.hits.len() + inspected {
            return Err(Failure::ReceiptInvalid);
        }
        let mut reads = reads.iter();
        let mut assessments = Vec::with_capacity(self.hits.len());
        for hit in &self.hits {
            let (read, newest) = reads.next().ok_or(Failure::ReceiptInvalid)?;
            let expected = ExpectedSourceSectionV1 {
                source: hit.identity.source.clone().ok_or(Failure::InvalidInput)?,
                text_hash: hit.identity.text_hash.clone(),
            };
            let catalog = self.assess_section(&expected, read, newest, assessed_at)?;
            assessments.push(SourceSearchAssessmentV1 {
                hit: hit.clone(),
                exclusion: catalog.exclusion,
                freshness: catalog.freshness,
                latest_observed_at_utc_seconds: catalog.latest_observed_at_utc_seconds,
                snapshot_observed_at_utc_seconds: catalog.snapshot_observed_at_utc_seconds,
                policy_revision: catalog.policy_revision,
            });
        }
        let index_observation = if let Some(index) = &self.index_observation {
            let mut sections = Vec::with_capacity(index.sections.len());
            for observation in &index.sections {
                let (read, newest) = reads.next().ok_or(Failure::ReceiptInvalid)?;
                let catalog =
                    self.assess_section(&observation.expected, read, newest, assessed_at)?;
                let state = if catalog.exclusion.is_some() {
                    SourceIndexSectionStateV1::NotEligible
                } else if observation.active_points > 0 {
                    SourceIndexSectionStateV1::ActiveMarkerObserved
                } else if observation.inactive_points > 0 {
                    SourceIndexSectionStateV1::AwaitingActivation
                } else {
                    SourceIndexSectionStateV1::NoMatchingPoint
                };
                sections.push(ReviewedIndexSectionV1 {
                    observation: observation.clone(),
                    catalog,
                    state,
                });
            }
            Some(ReviewedSourceIndexV1 {
                collection_present: index.collection_present,
                active_points: index.active_points,
                sections,
            })
        } else {
            None
        };
        Ok(ReviewedSourceSearchV1 {
            scope: self.scope.clone(),
            profile: self.profile,
            query_hash: self.query_hash.clone(),
            score_kind: self.score_kind,
            selection: self.freshness,
            assessed_at_utc_seconds: assessed_at,
            candidate_limit: self.limit,
            candidate_count: assessments.len(),
            accepted_count: assessments
                .iter()
                .filter(|item| item.exclusion.is_none())
                .count(),
            continuation: self.continuation(),
            index_observation,
            assessments,
        })
    }
}

/// Review any semantic, hybrid or lexical candidate set on the existing
/// PostgreSQL reader, independently or as a typed Temporal composition.
pub struct ReviewSourceSearch;

impl Operation for ReviewSourceSearch {
    type Input = SourceSearchCandidatesV1;
    type Output = ReviewedSourceSearchV1;
    type Failure = KnowledgeSchemaFailureV1;

    fn contract() -> OperationContract {
        crate::verified_support_contract::contract(
            "evidence.sources.review_search",
            "postgres_store",
            &[("input", "knowledge.source_search_candidates")],
            ("output", "evidence.reviewed_source_search"),
            Some("postgres.evidence.sources.review_search"),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceVectorIndexReceiptV1 {
    pub scope: KnowledgeScopeV1,
    pub profile: crate::vector_embedding_contract::EmbeddingProfileV1,
    pub point_ids: Vec<String>,
}

pub struct IndexSourceVectors;

impl Operation for IndexSourceVectors {
    type Input = EmbeddingReferenceV1;
    type Output = SourceVectorIndexReceiptV1;
    type Failure = EmbeddingFailureV1;

    fn contract() -> OperationContract {
        let mut contract = crate::verified_support_contract::contract(
            "knowledge.source_vectors.index",
            "knowledge_vector",
            &[("input", "knowledge.embedding_reference")],
            ("output", "knowledge.source_vector_index_receipt"),
            Some("qdrant.knowledge.source_vectors.index"),
        );
        contract.idempotency = IdempotencyPolicy::Idempotent;
        contract
    }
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
    fn preparation_rejects_duplicate_sources_and_foreign_scope() {
        let reference = FactSourceV1 {
            source_key: "authored:one".into(),
            snapshot_ref: "revision-one".into(),
            section_id: "0".into(),
        };
        let mut input = PrepareSourceEmbeddingsV1 {
            scope: KnowledgeScopeV1 {
                tenant_id: "tenant".into(),
                site_key: "catalog".into(),
                topic_key: "tables".into(),
            },
            profile: EmbeddingProfileV1 {
                model: EmbeddingModelV1::VoyageContext4,
                dimension: EmbeddingDimensionV1::D256,
                mode: EmbeddingModeV1::Document,
            },
            documents: vec![SourceEmbeddingDocumentV1 {
                sections: vec![reference.clone()],
            }],
        };
        assert!(input.validate("tenant").is_ok());
        assert!(input.validate("foreign").is_err());
        assert!(input.prepare(Vec::new(), "tenant").is_err());
        input.documents[0].sections.push(reference);
        assert!(input.validate("tenant").is_err());
    }

    #[test]
    fn candidate_identity_requires_the_exact_contextual_profile() {
        use crate::vector_embedding_contract::ContextIdentityV1;

        let scope = KnowledgeScopeV1 {
            tenant_id: "tenant".into(),
            site_key: "catalog".into(),
            topic_key: "tables".into(),
        };
        let profile = EmbeddingProfileV1 {
            model: EmbeddingModelV1::VoyageContext4,
            dimension: EmbeddingDimensionV1::D256,
            mode: EmbeddingModeV1::Document,
        };
        let source = FactSourceV1 {
            source_key: "authored:one".into(),
            snapshot_ref: "revision-one".into(),
            section_id: "section-one".into(),
        };
        let context = ContextIdentityV1 {
            document_key: "document".into(),
            document_hash: "a".repeat(64),
            chunk_order: 1,
        };
        let mut identity = EmbeddingIdentityV1 {
            key: "section".into(),
            text_hash: "b".repeat(64),
            source: Some(source.clone()),
            context: Some(context.clone()),
        };
        identity.key = source_point_id(&scope, profile, &identity).unwrap();
        let query = EmbeddingIdentityV1 {
            key: "query".into(),
            text_hash: "c".repeat(64),
            source: None,
            context: Some(ContextIdentityV1 {
                chunk_order: 0,
                ..context
            }),
        };
        let candidates = SourceSearchCandidatesV1 {
            query_hash: query.text_hash.clone(),
            query: Some(query),
            profile,
            scope: scope.clone(),
            score_kind: SourceVectorScoreKindV1::DenseDot,
            freshness: SourceSearchFreshnessV1::CurrentLatest,
            limit: 1,
            exclude: Vec::new(),
            index_observation: None,
            hits: vec![SourceVectorHitV1 {
                identity,
                score: 0.5,
                read: exact_source_read(&scope, source),
            }],
        };
        assert!(candidates.validate("tenant").is_ok());
        let expected = ExpectedSourceSectionV1 {
            source: candidates.hits[0].identity.source.clone().unwrap(),
            text_hash: candidates.hits[0].identity.text_hash.clone(),
        };
        assert!(valid_index_inspection(std::slice::from_ref(&expected)));
        assert!(!valid_index_inspection(&[
            expected.clone(),
            expected.clone()
        ]));
        let mut bad_hash = expected;
        bad_hash.text_hash = "invalid".into();
        assert!(!valid_index_inspection(&[bad_hash]));
        let SourceSearchContinuationV1::Retry { exclude } = candidates.continuation() else {
            panic!("expected continuation");
        };
        assert_eq!(exclude, vec![candidates.hits[0].identity.key.clone()]);
        let mut repeated = candidates.clone();
        repeated.exclude = exclude;
        assert!(repeated.validate("tenant").is_err());
        repeated.hits.clear();
        assert!(repeated.validate("tenant").is_ok());
        assert_eq!(
            repeated.continuation(),
            SourceSearchContinuationV1::NoNewCandidates
        );
        let mut bounded = candidates.clone();
        bounded.exclude = (0..MAX_SOURCE_EXCLUSIONS)
            .map(|index| uuid::Uuid::from_u128(index as u128).to_string())
            .collect();
        assert!(bounded.validate("tenant").is_ok());
        assert_eq!(
            bounded.continuation(),
            SourceSearchContinuationV1::ExclusionBudgetReached
        );
        bounded
            .exclude
            .push(uuid::Uuid::from_u128(1000).to_string());
        assert!(bounded.validate("tenant").is_err());
        let mut bad = candidates.clone();
        bad.query.as_mut().unwrap().context = None;
        assert!(bad.validate("tenant").is_err());
        let mut bad = candidates.clone();
        bad.query.as_mut().unwrap().key.clear();
        assert!(bad.validate("tenant").is_err());
        let mut bad = candidates.clone();
        let identity = &mut bad.hits[0].identity;
        identity.context = None;
        identity.key = source_point_id(&scope, profile, identity).unwrap();
        assert!(bad.validate("tenant").is_err());
        let mut bad = candidates;
        let identity = &mut bad.hits[0].identity;
        identity.context.as_mut().unwrap().chunk_order = MAX_EMBEDDING_ITEMS;
        identity.key = source_point_id(&scope, profile, identity).unwrap();
        assert!(bad.validate("tenant").is_err());
    }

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
