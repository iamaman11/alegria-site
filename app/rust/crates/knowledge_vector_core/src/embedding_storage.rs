//! Exact paid vectors belong to Qdrant. PostgreSQL retains only receipt
//! identity, input/result digests and usage. Dot preserves f32 coordinates;
//! the separately materialized source-search projection uses cosine.
use std::collections::BTreeMap;

use anyhow::{ensure, Result};
use truth_domain::vector_embedding_contract::{
    embedding_result_point_id, EmbeddedItemV1, EmbeddingModeV1, EmbeddingRequestV1, EmbeddingSetV1,
};
use vector_qdrant::{DenseEmbeddingPoint, Distance, Qdrant};

pub use vector_qdrant::connect_qdrant;

fn collection(request: &EmbeddingRequestV1) -> String {
    format!(
        "knowledge_paid_vectors_v1_{}_{}",
        request.profile.model.id(),
        request.profile.dimension.size()
    )
}

fn descriptors(
    request: &EmbeddingRequestV1,
    origin: &str,
    tenant: &str,
) -> Result<Vec<(String, BTreeMap<String, String>)>> {
    request
        .identities(tenant)?
        .into_iter()
        .enumerate()
        .map(|(ordinal, identity)| {
            let mode = match request.profile.mode {
                EmbeddingModeV1::Query => "query",
                EmbeddingModeV1::Document => "document",
                EmbeddingModeV1::Peer => "peer",
            };
            Ok((
                embedding_result_point_id(origin, ordinal)?,
                BTreeMap::from([
                    ("kind".into(), "knowledge.paid_embedding.v1".into()),
                    ("origin".into(), origin.into()),
                    ("ordinal".into(), ordinal.to_string()),
                    ("tenant_id".into(), request.scope.tenant_id.clone()),
                    ("site_key".into(), request.scope.site_key.clone()),
                    ("topic_key".into(), request.scope.topic_key.clone()),
                    ("model".into(), request.profile.model.id().into()),
                    (
                        "dimension".into(),
                        request.profile.dimension.size().to_string(),
                    ),
                    ("mode".into(), mode.into()),
                    ("text_hash".into(), identity.text_hash),
                ]),
            ))
        })
        .collect()
}

/// Read-only check before opening a paid reservation. A missing collection
/// can be created only after the installed policy admits the operation.
pub async fn check_embedding_storage(
    client: &Qdrant,
    request: &EmbeddingRequestV1,
) -> Result<()> {
    let name = collection(request);
    if client.collection_exists(&name).await? {
        vector_qdrant::verify_dense_collection(
            client,
            &name,
            request.profile.dimension.size() as u64,
            Distance::Dot,
        )
        .await?;
    }
    Ok(())
}

pub async fn prepare_embedding_storage(
    client: &Qdrant,
    request: &EmbeddingRequestV1,
) -> Result<()> {
    vector_qdrant::ensure_checked_dense_collection(
        client,
        &collection(request),
        request.profile.dimension.size() as u64,
        Distance::Dot,
    )
    .await
}

pub async fn read_embedding_result(
    client: &Qdrant,
    request: &EmbeddingRequestV1,
    origin: &str,
    tenant: &str,
) -> Result<EmbeddingSetV1> {
    vector_qdrant::verify_dense_collection(
        client,
        &collection(request),
        request.profile.dimension.size() as u64,
        Distance::Dot,
    )
    .await?;
    let expected = descriptors(request, origin, tenant)?;
    let vectors =
        vector_qdrant::read_exact_dense_vectors(client, &collection(request), &expected).await?;
    let result = EmbeddingSetV1 {
        scope: request.scope.clone(),
        profile: request.profile,
        items: request
            .identities(tenant)?
            .into_iter()
            .zip(vectors)
            .map(|(identity, vector)| EmbeddedItemV1 { identity, vector })
            .collect(),
    };
    result.validate_for(request, tenant)?;
    Ok(result)
}

/// Called only by the holder of a fresh committed send permit. A completed
/// upsert alone is not proof: exact readback precedes the SQL confirmation.
pub async fn persist_embedding_result(
    client: &Qdrant,
    request: &EmbeddingRequestV1,
    result: &EmbeddingSetV1,
    origin: &str,
    tenant: &str,
) -> Result<EmbeddingSetV1> {
    result.validate_for(request, tenant)?;
    let collection = collection(request);
    vector_qdrant::verify_dense_collection(
        client,
        &collection,
        request.profile.dimension.size() as u64,
        Distance::Dot,
    )
    .await?;
    let points = descriptors(request, origin, tenant)?
        .into_iter()
        .zip(&result.items)
        .map(|((point_id, payload), item)| DenseEmbeddingPoint {
            point_id,
            payload,
            vector: item.vector.clone(),
        })
        .collect();
    vector_qdrant::upsert_embedding_points(client, &collection, points).await?;
    let stored = read_embedding_result(client, request, origin, tenant).await?;
    ensure!(
        &stored == result
            && stored
                .items
                .iter()
                .zip(&result.items)
                .all(|(stored, sent)| {
                    stored
                        .vector
                        .iter()
                        .zip(&sent.vector)
                        .all(|(a, b)| a.to_bits() == b.to_bits())
                }),
        "paid embedding exact Qdrant readback mismatch"
    );
    Ok(stored)
}
