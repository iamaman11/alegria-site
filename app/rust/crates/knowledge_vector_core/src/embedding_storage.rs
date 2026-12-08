//! Exact paid vectors belong to Qdrant. PostgreSQL retains only receipt
//! identity, input/result digests and usage. Unit Voyage vectors in a Dot
//! collection preserve coordinates and support source search on the same points.
use std::collections::BTreeMap;

use anyhow::{ensure, Result};
use truth_domain::knowledge_model::KnowledgeScopeV1;
use truth_domain::vector_embedding_contract::{
    embedding_result_point_id, EmbeddedItemV1, EmbeddingCorpusV1, EmbeddingIdentityV1,
    EmbeddingModeV1,
    EmbeddingPointAddressV1, EmbeddingProfileV1, EmbeddingReferenceV1, EmbeddingRequestV1,
    EmbeddingSetV1,
};
use truth_domain::vector_sources::{source_point_id, source_vector_collection};
use vector_qdrant::{DenseEmbeddingPoint, Distance, Qdrant};

pub use vector_qdrant::connect_qdrant;

fn collection(request: &EmbeddingRequestV1) -> String {
    source_vector_collection(request.profile)
}

fn descriptors_for_identities(
    scope: &KnowledgeScopeV1,
    profile: EmbeddingProfileV1,
    items: &[EmbeddingIdentityV1],
    addresses: &[EmbeddingPointAddressV1],
) -> Result<Vec<(String, BTreeMap<String, String>)>> {
    ensure!(
        items.len() == addresses.len(),
        "embedding address count mismatch"
    );
    items
        .iter()
        .zip(addresses)
        .map(|(identity, address)| {
            let origin = address.origin.as_str();
            let ordinal = address.ordinal;
            let mode = match profile.mode {
                EmbeddingModeV1::Query => "query",
                EmbeddingModeV1::Document => "document",
                EmbeddingModeV1::Peer => "peer",
            };
            let point_id = embedding_result_point_id(origin, ordinal)?;
            let mut payload = BTreeMap::from([
                ("kind".into(), "knowledge.paid_embedding.v1".into()),
                ("origin".into(), origin.into()),
                ("ordinal".into(), ordinal.to_string()),
                ("tenant_id".into(), scope.tenant_id.clone()),
                ("site_key".into(), scope.site_key.clone()),
                ("topic_key".into(), scope.topic_key.clone()),
                ("model".into(), profile.model.id().into()),
                ("dimension".into(), profile.dimension.size().to_string()),
                ("mode".into(), mode.into()),
                ("text_hash".into(), identity.text_hash.clone()),
            ]);
            if let Some(source) = identity
                .source
                .as_ref()
                .filter(|_| profile.mode == EmbeddingModeV1::Document)
            {
                payload.extend([
                    (
                        "item_key".into(),
                        source_point_id(scope, profile, identity)?,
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

fn descriptors(
    request: &EmbeddingRequestV1,
    origin: &str,
    tenant: &str,
) -> Result<Vec<(String, BTreeMap<String, String>)>> {
    let identities = request.identities(tenant)?;
    let addresses: Vec<_> = (0..identities.len())
        .map(|ordinal| EmbeddingPointAddressV1 {
            origin: origin.into(),
            ordinal,
        })
        .collect();
    descriptors_for_identities(&request.scope, request.profile, &identities, &addresses)
}

pub(super) fn reference_descriptors(
    reference: &EmbeddingReferenceV1,
    tenant: &str,
) -> Result<Vec<(String, BTreeMap<String, String>)>> {
    reference.validate(tenant)?;
    descriptors_for_identities(
        &reference.scope,
        reference.profile,
        &reference.items,
        &reference.points,
    )
}

/// Resolve only immutable addressed points; the caller checks the SQL receipt
/// in the same scope before this read. Recompute the exact full result digest.
pub async fn read_embedding_reference(
    client: &Qdrant,
    reference: &EmbeddingReferenceV1,
    tenant: &str,
) -> Result<EmbeddingSetV1> {
    let name = source_vector_collection(reference.profile);
    vector_qdrant::verify_dense_collection(
        client,
        &name,
        reference.profile.dimension.size() as u64,
        Distance::Dot,
    )
    .await?;
    let expected = reference_descriptors(reference, tenant)?;
    // Qdrant gets each physical point only once, even when several logical
    // input slots intentionally refer to the same vector.
    let mut unique = BTreeMap::new();
    for (id, payload) in &expected {
        if let Some(prior) = unique.insert(id.clone(), payload.clone()) {
            ensure!(prior == *payload, "conflicting physical embedding identity");
        }
    }
    let unique: Vec<_> = unique.into_iter().collect();
    let vectors =
        vector_qdrant::read_indexable_dense_vectors(client, &name, &unique, false).await?;
    let vectors: BTreeMap<_, _> = unique.into_iter().map(|(id, _)| id).zip(vectors).collect();
    let vectors = expected
        .iter()
        .map(|(id, _)| vectors[id].clone())
        .collect::<Vec<_>>();
    let result = EmbeddingSetV1 {
        scope: reference.scope.clone(),
        profile: reference.profile,
        items: reference
            .items
            .iter()
            .cloned()
            .zip(vectors)
            .map(|(identity, vector)| EmbeddedItemV1 { identity, vector })
            .collect(),
    };
    reference.verify(&result, tenant)?;
    validate_unit_embeddings(&result)?;
    Ok(result)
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

/// Store only newly addressed points. Reused physical points are read, never
/// upserted. A different source revision may require its own searchable point;
/// its coordinates are copied from the verified result, not recomputed.
pub async fn persist_addressed_embedding_result(
    client: &Qdrant,
    request: &EmbeddingRequestV1,
    result: &EmbeddingSetV1,
    reference: &EmbeddingReferenceV1,
    tenant: &str,
) -> Result<EmbeddingSetV1> {
    result.validate_for(request, tenant)?;
    reference.verify(result, tenant)?;
    validate_unit_embeddings(result)?;
    let collection = collection(request);
    vector_qdrant::verify_dense_collection(
        client,
        &collection,
        request.profile.dimension.size() as u64,
        Distance::Dot,
    )
    .await?;
    let points = reference_descriptors(reference, tenant)?
        .into_iter()
        .zip(&result.items)
        .zip(&reference.points)
        .enumerate()
        .filter_map(|(ordinal, (((point_id, payload), item), address))| {
            (address.origin == reference.origin && address.ordinal == ordinal).then(|| {
                DenseEmbeddingPoint {
                    point_id,
                    payload,
                    vector: item.vector.clone(),
                }
            })
        })
        .collect::<Vec<_>>();
    if !points.is_empty() {
        vector_qdrant::upsert_embedding_points(client, &collection, points).await?;
    }
    let stored = read_embedding_reference(client, reference, tenant).await?;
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
        "addressed embedding exact Qdrant readback mismatch"
    );
    Ok(stored)
}

/// Preserve the exact source text on the same addressed Qdrant points.
/// Only the worker holding an attested PostgreSQL-produced request invokes
/// this function. Text is a derived search projection, never source truth.
pub async fn publish_source_texts(
    client: &Qdrant,
    request: &EmbeddingRequestV1,
    reference: &EmbeddingReferenceV1,
    tenant: &str,
) -> Result<()> {
    reference.validate_source(tenant)?;
    ensure!(
        request.scope == reference.scope
            && request.profile == reference.profile
            && request.identities(tenant)? == reference.items,
        "source text request identity mismatch"
    );
    let collection = source_vector_collection(reference.profile);
    let expected = reference_descriptors(reference, tenant)?;
    // Verify the canonical result before any payload mutation.
    let stored = read_embedding_reference(client, reference, tenant).await?;
    let texts = match &request.corpus {
        EmbeddingCorpusV1::Text { items } => items.iter().collect::<Vec<_>>(),
        EmbeddingCorpusV1::Contextual { documents } => {
            documents.iter().flat_map(|doc| doc.chunks.iter()).collect()
        }
    };
    ensure!(texts.len() == expected.len(), "source text count mismatch");
    let mut projection = BTreeMap::new();
    for ((id, _), item) in expected.iter().zip(texts) {
        if let Some(prior) = projection.insert(id.clone(), item.text.clone()) {
            ensure!(prior == item.text, "conflicting physical source text");
        }
    }
    let unique = expected.iter().cloned().collect::<BTreeMap<_, _>>();
    let unique = unique.into_iter().collect::<Vec<_>>();
    vector_qdrant::source_text_search::store_source_texts(client, &collection, &projection).await?;
    let vectors =
        vector_qdrant::read_source_indexable_dense_vectors(client, &collection, &unique, false)
            .await?;
    let vectors: BTreeMap<_, _> = unique.into_iter().map(|(id, _)| id).zip(vectors).collect();
    ensure!(
        expected
            .iter()
            .zip(&stored.items)
            .all(|((id, _), item)| vectors[id] == item.vector),
        "source text publication altered paid vectors"
    );
    Ok(())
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
