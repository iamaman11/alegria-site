//! Exact multimodal vectors are a separate Qdrant space. The native
//! owner must admit the request and commit its send permit before a write.
//! No media bytes, document text or provider authority in this adapter.
use std::collections::BTreeMap;

use anyhow::{ensure, Context, Result};
use truth_domain::vector_embedding_contract::EmbeddingModeV1;
use truth_domain::vector_multimodal::{
    MultimodalHitV1, MultimodalReferenceV1, MultimodalRequestV1, MultimodalSearchV1,
};
use vector_qdrant::{Condition, DenseEmbeddingPoint, Distance, Filter, Qdrant};

pub const COLLECTION: &str = "knowledge_multimodal_v1_voyage-multimodal-3.5_1024";
const DIMENSION: u64 = 1024;

fn descriptors(
    reference: &MultimodalReferenceV1,
    tenant: &str,
) -> Result<Vec<(String, BTreeMap<String, String>)>> {
    reference.validate(tenant)?;
    let mode = match reference.profile.mode {
        EmbeddingModeV1::Query => "query",
        EmbeddingModeV1::Document => "document",
        EmbeddingModeV1::Peer => "peer",
    };
    (0..reference.items.len())
        .map(|ordinal| {
            Ok((
                reference.point_id(ordinal)?,
                BTreeMap::from([
                    ("kind".into(), "knowledge.multimodal_embedding.v1".into()),
                    ("tenant_id".into(), reference.scope.tenant_id.clone()),
                    ("site_key".into(), reference.scope.site_key.clone()),
                    ("topic_key".into(), reference.scope.topic_key.clone()),
                    ("model".into(), voyage_api::multimodal::MODEL.into()),
                    ("dimension".into(), DIMENSION.to_string()),
                    ("mode".into(), mode.into()),
                    ("origin".into(), reference.origin.clone()),
                    ("ordinal".into(), ordinal.to_string()),
                    ("request_sha256".into(), reference.request_sha256.clone()),
                    ("result_sha256".into(), reference.result_sha256.clone()),
                    ("item_key".into(), reference.items[ordinal].key.clone()),
                ]),
            ))
        })
        .collect()
}

/// Read-only preflight. An absent collection is not an error and is
/// never created by this check.
pub async fn check_storage(client: &Qdrant) -> Result<()> {
    if client.collection_exists(COLLECTION).await? {
        vector_qdrant::verify_dense_collection(client, COLLECTION, DIMENSION, Distance::Dot)
            .await?;
    }
    Ok(())
}

/// Prepare only after admission. Dot preserves the exact provider
/// coordinates; no cosine normalization at the storage boundary.
pub async fn prepare_storage(client: &Qdrant) -> Result<()> {
    vector_qdrant::ensure_checked_dense_collection(client, COLLECTION, DIMENSION, Distance::Dot)
        .await
}

/// The caller must attest the confirmed receipt in PostgreSQL first.
/// Return the exact coordinates in original order, or an explicit error.
pub async fn read_result(
    client: &Qdrant,
    request: &MultimodalRequestV1,
    reference: &MultimodalReferenceV1,
    tenant: &str,
) -> Result<Vec<Vec<f32>>> {
    let vectors = read_reference(client, reference, tenant).await?;
    reference.verify(request, &vectors, tenant)?;
    Ok(vectors)
}

/// Read only an owner-confirmed manifest; no original text or paid request.
pub async fn read_reference(
    client: &Qdrant,
    reference: &MultimodalReferenceV1,
    tenant: &str,
) -> Result<Vec<Vec<f32>>> {
    let expected = descriptors(reference, tenant)?;
    vector_qdrant::verify_dense_collection(client, COLLECTION, DIMENSION, Distance::Dot).await?;
    let vectors = vector_qdrant::read_exact_dense_vectors(client, COLLECTION, &expected).await?;
    reference.verify_vectors(&vectors, tenant)?;
    Ok(vectors)
}

/// Called only by the holder of a fresh committed send permit.
/// An acknowledged upsert is not enough to confirm the paid receipt.
pub async fn persist_result(
    client: &Qdrant,
    request: &MultimodalRequestV1,
    reference: &MultimodalReferenceV1,
    vectors: &[Vec<f32>],
    tenant: &str,
) -> Result<()> {
    reference.verify(request, vectors, tenant)?;
    let expected = descriptors(reference, tenant)?;
    vector_qdrant::verify_dense_collection(client, COLLECTION, DIMENSION, Distance::Dot).await?;
    let points = expected
        .into_iter()
        .zip(vectors)
        .map(|((point_id, payload), vector)| DenseEmbeddingPoint {
            point_id,
            payload,
            vector: vector.clone(),
        })
        .collect();
    vector_qdrant::upsert_embedding_points(client, COLLECTION, points).await?;
    let stored = read_result(client, request, reference, tenant).await?;
    ensure!(
        stored.iter().zip(vectors).all(|(stored, sent)| {
            stored
                .iter()
                .zip(sent)
                .all(|(a, b)| a.to_bits() == b.to_bits())
        }),
        "multimodal exact Qdrant readback mismatch"
    );
    Ok(())
}

/// Native Qdrant search over only the selected, owner-attested document
/// points. Check full receipt readback first and validate returned scores
/// and identities. No provider send or collection creation.
pub async fn search_confirmed(
    client: &Qdrant,
    search: &MultimodalSearchV1,
    tenant: &str,
) -> Result<Vec<MultimodalHitV1>> {
    search.validate(tenant)?;
    let query = read_reference(client, &search.query, tenant)
        .await?
        .pop()
        .context("missing multimodal query vector")?;
    let mut candidates = BTreeMap::new();
    for document in &search.documents {
        let vectors = read_reference(client, document, tenant).await?;
        for (ordinal, ((id, payload), vector)) in descriptors(document, tenant)?
            .into_iter()
            .zip(vectors)
            .enumerate()
        {
            if search.selection.includes(&document.items[ordinal]) {
                let score: f64 = query
                    .iter()
                    .zip(&vector)
                    .map(|(&a, &b)| f64::from(a) * f64::from(b))
                    .sum();
                ensure!(score.is_finite(), "invalid multimodal dot score");
                let hit = MultimodalHitV1 {
                    origin: document.origin.clone(),
                    result_sha256: document.result_sha256.clone(),
                    ordinal,
                    identity: document.items[ordinal].clone(),
                    dot_score: score as f32,
                };
                ensure!(
                    candidates.insert(id, (payload, hit)).is_none(),
                    "duplicate multimodal point"
                );
            }
        }
    }
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let mut filter = Filter::must([
        Condition::matches("tenant_id", search.query.scope.tenant_id.clone()),
        Condition::matches("site_key", search.query.scope.site_key.clone()),
        Condition::matches("topic_key", search.query.scope.topic_key.clone()),
        Condition::matches("mode", "document".to_owned()),
        Condition::matches("kind", "knowledge.multimodal_embedding.v1".to_owned()),
    ]);
    filter.must.push(Condition::has_id(
        candidates
            .keys()
            .cloned()
            .map(Into::into)
            .collect::<Vec<_>>(),
    ));
    let limit = (search.limit as usize).min(candidates.len());
    let points =
        vector_qdrant::search_dense(client, COLLECTION, query, limit as u64, Some(filter)).await?;
    ensure!(points.len() == limit, "incomplete multimodal search");
    let mut hits = Vec::with_capacity(points.len());
    for point in points {
        let id = candidates
            .keys()
            .find(|id| point.id == Some((*id).clone().into()))
            .cloned()
            .context("foreign or duplicate multimodal hit")?;
        let (payload, mut hit) = candidates.remove(&id).context("missing multimodal hit")?;
        ensure!(
            payload == vector_qdrant::scored_point_payload_map(&point)
                && point.score.is_finite()
                && (point.score - hit.dot_score).abs() <= 0.0001 * (1.0 + hit.dot_score.abs()),
            "multimodal search identity or score mismatch"
        );
        hit.dot_score = point.score;
        hits.push(hit);
    }
    hits.sort_by(|a, b| {
        b.dot_score
            .total_cmp(&a.dot_score)
            .then_with(|| a.origin.cmp(&b.origin))
            .then_with(|| a.ordinal.cmp(&b.ordinal))
    });
    Ok(hits)
}
