//! Exact multimodal vectors are a separate Qdrant space. The native
//! owner must admit the request and commit its send permit before a write.
//! No media bytes, document text or provider authority in this adapter.
use std::collections::BTreeMap;

use anyhow::{ensure, Result};
use truth_domain::vector_embedding_contract::EmbeddingModeV1;
use truth_domain::vector_multimodal::{MultimodalReferenceV1, MultimodalRequestV1};
use vector_qdrant::{DenseEmbeddingPoint, Distance, Qdrant};

pub const COLLECTION: &str = "knowledge_multimodal_v1_voyage-multimodal-3.5_1024";
const DIMENSION: u64 = 1024;

fn descriptors(
    request: &MultimodalRequestV1,
    reference: &MultimodalReferenceV1,
    tenant: &str,
) -> Result<Vec<(String, BTreeMap<String, String>)>> {
    ensure!(
        request.scope == reference.scope
            && request.profile == reference.profile
            && request.request_digest(tenant)? == reference.request_sha256
            && request.identities(tenant)? == reference.items,
        "multimodal request identity mismatch"
    );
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
    let expected = descriptors(request, reference, tenant)?;
    vector_qdrant::verify_dense_collection(client, COLLECTION, DIMENSION, Distance::Dot).await?;
    let vectors = vector_qdrant::read_exact_dense_vectors(client, COLLECTION, &expected).await?;
    reference.verify(request, &vectors, tenant)?;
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
    let expected = descriptors(request, reference, tenant)?;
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
