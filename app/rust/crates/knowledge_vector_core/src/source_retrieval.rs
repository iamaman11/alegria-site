//! Scoped source vector index and retrieval. No provider calls, database
//! reads, source authenticity claims, or collection creation at query time.
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{ensure, Context, Result};
use truth_domain::knowledge_model::{EvidenceSectionV1, KnowledgeScopeV1};
use truth_domain::operations::FactSourceV1;
use truth_domain::vector_embedding_contract::{
    ContextIdentityV1, EmbeddingIdentityV1, EmbeddingModeV1, EmbeddingProfileV1,
    EmbeddingRequestV1, EmbeddingSetV1,
};
use truth_domain::vector_sources::{
    exact_source_read, source_point_id, verify_source_projection, SourceVectorHitV1,
    SourceVectorIndexReceiptV1, SourceVectorMatchesV1, SourceVectorSearchV1,
};
pub use vector_qdrant::connect_qdrant;
use vector_qdrant::{Condition, DenseEmbeddingPoint, Filter, Qdrant};

fn partition(scope: &KnowledgeScopeV1, profile: EmbeddingProfileV1) -> BTreeMap<String, String> {
    BTreeMap::from([
        ("kind".into(), "knowledge.source_vector.v1".into()),
        ("tenant_id".into(), scope.tenant_id.clone()),
        ("site_key".into(), scope.site_key.clone()),
        ("topic_key".into(), scope.topic_key.clone()),
        ("model".into(), profile.model.id().into()),
        ("dimension".into(), profile.dimension.size().to_string()),
        ("mode".into(), "document".into()),
    ])
}

/// Prepare deterministic upserts only from exact independently checked
/// material and its embedding result. Never copy a source body into Qdrant.
pub fn source_projection_points(
    request: &EmbeddingRequestV1,
    embeddings: &EmbeddingSetV1,
    sections: &[EvidenceSectionV1],
    tenant: &str,
) -> Result<Vec<DenseEmbeddingPoint>> {
    verify_source_projection(request, embeddings, sections, tenant)?;
    embeddings
        .items
        .iter()
        .map(|item| {
            let identity = &item.identity;
            let source = identity
                .source
                .as_ref()
                .context("missing source identity")?;
            let point_id = source_point_id(&embeddings.scope, embeddings.profile, identity)?;
            let mut payload = partition(&embeddings.scope, embeddings.profile);
            payload.extend([
                ("item_key".into(), point_id.clone()),
                ("text_hash".into(), identity.text_hash.clone()),
                ("source_key".into(), source.source_key.clone()),
                ("snapshot_ref".into(), source.snapshot_ref.clone()),
                ("section_id".into(), source.section_id.clone()),
            ]);
            if let Some(context) = &identity.context {
                payload.extend([
                    ("document_key".into(), context.document_key.clone()),
                    ("document_hash".into(), context.document_hash.clone()),
                    ("chunk_order".into(), context.chunk_order.to_string()),
                ]);
            }
            Ok(DenseEmbeddingPoint {
                point_id,
                vector: item.vector.clone(),
                payload,
            })
        })
        .collect()
}

/// Materialize a checked source projection using only its existing vectors.
/// An actual provider readback, not the upsert acknowledgement, completes it.
/// The Temporal caller must independently verify provenance and admission.
pub async fn index_source_vectors(
    client: &Qdrant,
    request: &EmbeddingRequestV1,
    embeddings: &EmbeddingSetV1,
    sections: &[EvidenceSectionV1],
    tenant: &str,
) -> Result<SourceVectorIndexReceiptV1> {
    let points = source_projection_points(request, embeddings, sections, tenant)?;
    let collection = truth_domain::vector_sources::source_vector_collection(embeddings.profile);
    vector_qdrant::ensure_checked_dense_collection(
        client,
        &collection,
        embeddings.profile.dimension.size() as u64,
        vector_qdrant::Distance::Cosine,
    )
    .await?;
    if !vector_qdrant::verify_dense_embedding_points(client, &collection, &points).await? {
        vector_qdrant::upsert_embedding_points(client, &collection, points.clone()).await?;
        ensure!(
            vector_qdrant::verify_dense_embedding_points(client, &collection, &points).await?,
            "source vector readback mismatch"
        );
    }
    Ok(SourceVectorIndexReceiptV1 {
        scope: embeddings.scope.clone(),
        profile: embeddings.profile,
        point_ids: points.into_iter().map(|point| point.point_id).collect(),
    })
}

fn parse_hit(
    query: &SourceVectorSearchV1,
    payload: &BTreeMap<String, String>,
    score: f32,
) -> Result<SourceVectorHitV1> {
    let expected = partition(&query.query.scope, query.query.profile);
    ensure!(
        expected
            .iter()
            .all(|(key, value)| payload.get(key) == Some(value))
            && (-1.0..=1.0).contains(&score),
        "source search returned a foreign partition or invalid score"
    );
    let field = |key: &str| -> Result<String> {
        payload
            .get(key)
            .cloned()
            .with_context(|| format!("missing source field {key}"))
    };
    let source = FactSourceV1 {
        source_key: field("source_key")?,
        snapshot_ref: field("snapshot_ref")?,
        section_id: field("section_id")?,
    };
    let digest_valid = |value: &str| {
        value.len() == 64
            && value
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    };
    let text_hash = field("text_hash")?;
    let key = field("item_key")?;
    ensure!(
        source.reference_valid()
            && digest_valid(&text_hash)
            && !key.trim().is_empty()
            && key.len() <= 128
            && key.trim() == key
            && !key.chars().any(char::is_control),
        "invalid source vector identity"
    );
    let context = if query.query.profile.model.id() == "voyage-context-4" {
        let document_key = field("document_key")?;
        let document_hash = field("document_hash")?;
        let chunk_order: usize = field("chunk_order")?.parse()?;
        ensure!(
            digest_valid(&document_hash)
                && !document_key.trim().is_empty()
                && document_key.len() <= 128
                && document_key.trim() == document_key
                && !document_key.chars().any(char::is_control)
                && chunk_order < truth_domain::vector_embedding_contract::MAX_EMBEDDING_ITEMS,
            "invalid contextual source identity"
        );
        Some(ContextIdentityV1 {
            document_key,
            document_hash,
            chunk_order,
        })
    } else {
        ensure!(
            ["document_key", "document_hash", "chunk_order"]
                .iter()
                .all(|key| !payload.contains_key(*key)),
            "unexpected contextual identity"
        );
        None
    };
    Ok(SourceVectorHitV1 {
        identity: EmbeddingIdentityV1 {
            key,
            text_hash,
            source: Some(source.clone()),
            context,
        },
        score,
        read: exact_source_read(&query.query.scope, source),
    })
}

/// The installed owner supplies the collection. Caller controls only its
/// typed query and bounded hit count, never an arbitrary Qdrant filter.
pub async fn search_source_vectors(
    client: &Qdrant,
    collection: &str,
    query: &SourceVectorSearchV1,
    tenant: &str,
) -> Result<SourceVectorMatchesV1> {
    query.validate(tenant)?;
    vector_qdrant::verify_dense_collection(
        client,
        collection,
        query.query.profile.dimension.size() as u64,
        vector_qdrant::Distance::Cosine,
    )
    .await?;
    let filter = Filter::must(
        partition(&query.query.scope, query.query.profile)
            .into_iter()
            .map(|(key, value)| Condition::matches(key, value))
            .collect::<Vec<_>>(),
    );
    let points = vector_qdrant::search_dense(
        client,
        collection,
        query.query.items[0].vector.clone(),
        u64::from(query.limit),
        Some(filter),
    )
    .await?;
    ensure!(
        points.len() <= usize::from(query.limit),
        "source hit limit exceeded"
    );
    let mut hits = Vec::new();
    let mut seen = BTreeSet::new();
    let mut profile = query.query.profile;
    profile.mode = EmbeddingModeV1::Document;
    for point in points {
        let hit = parse_hit(
            query,
            &vector_qdrant::scored_point_payload_map(&point),
            point.score,
        )?;
        let key = source_point_id(&query.query.scope, profile, &hit.identity)?;
        ensure!(
            point.id == Some(key.clone().into()) && seen.insert(key),
            "foreign or duplicate source vector point identity"
        );
        hits.push(hit);
    }
    hits.sort_by(|a, b| b.score.total_cmp(&a.score));
    Ok(SourceVectorMatchesV1 {
        query: query.query.items[0].identity.clone(),
        profile: query.query.profile,
        scope: query.query.scope.clone(),
        hits,
    })
}
