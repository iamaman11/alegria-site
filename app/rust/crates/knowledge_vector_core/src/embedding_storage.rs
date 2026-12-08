//! Exact paid vectors belong to Qdrant. PostgreSQL retains only receipt
//! identity, input/result digests and usage. Unit Voyage vectors in a Dot
//! collection preserve coordinates and support source search on the same points.
use std::collections::BTreeMap;

use anyhow::{ensure, Result};
use truth_domain::vector_embedding_contract::{
    embedding_result_point_id, EmbeddedItemV1, EmbeddingModeV1, EmbeddingRequestV1, EmbeddingSetV1,
};
use truth_domain::vector_sources::{source_point_id, source_vector_collection};
use vector_qdrant::{DenseEmbeddingPoint, Distance, Qdrant};

pub use vector_qdrant::connect_qdrant;

fn collection(request: &EmbeddingRequestV1) -> String {
    source_vector_collection(request.profile)
}

pub(super) fn descriptors(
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
            let point_id = embedding_result_point_id(origin, ordinal)?;
            let mut payload = BTreeMap::from([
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
                ("text_hash".into(), identity.text_hash.clone()),
            ]);
            if let Some(source) = identity
                .source
                .as_ref()
                .filter(|_| request.profile.mode == EmbeddingModeV1::Document)
            {
                payload.extend([
                    (
                        "item_key".into(),
                        source_point_id(&request.scope, request.profile, &identity)?,
                    ),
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
            }
            Ok((point_id, payload))
        })
        .collect()
}

/// Read-only check before opening a paid reservation. A missing collection
/// can be created only after the installed policy admits the operation.
pub async fn check_embedding_storage(client: &Qdrant, request: &EmbeddingRequestV1) -> Result<()> {
    let name = collection(request);
    if client.collection_exists(name.as_str()).await? {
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
        vector_qdrant::read_indexable_dense_vectors(client, &collection(request), &expected, false)
            .await?;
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
    validate_unit_embeddings(&result)?;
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
    validate_unit_embeddings(result)?;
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

/// Voyage documents unit length embeddings. Dot and cosine rankings are
/// equivalent on unit vectors; reject unexpected provider norms rather than
/// alter paid coordinates. Keep the tolerance explicit for float32 rounding.
fn validate_unit_embeddings(result: &EmbeddingSetV1) -> Result<()> {
    for item in &result.items {
        let norm_squared: f64 = item.vector.iter().map(|&v| f64::from(v).powi(2)).sum();
        ensure!(
            norm_squared.is_finite() && (norm_squared - 1.0).abs() <= 0.0001,
            "Voyage embedding is not unit length"
        );
    }
    Ok(())
}
