use std::collections::BTreeSet;

use anyhow::{ensure, Context, Result};
use truth_domain::{
    scoped_vector_candidates::{
        entity_dictionary_collection, EntityVectorCandidatesV2, EntityVectorHitV2,
        EntityVectorQueryV2,
    },
    vector_candidates_contract::valid_canonical_key,
    vector_embedding_contract::{EmbeddingModeV1, EmbeddingProfileV1},
};
use vector_qdrant::{Condition, Distance, Filter, Qdrant};

pub async fn search_dictionary(
    client: &Qdrant,
    request: &EntityVectorQueryV2,
    tenant: &str,
) -> Result<EntityVectorCandidatesV2> {
    request.validate(tenant)?;
    let scope = &request.query.scope;
    let profile = EmbeddingProfileV1 {
        mode: EmbeddingModeV1::Document,
        ..request.query.profile
    };
    let collection = entity_dictionary_collection(profile);
    let dimension = profile.dimension.size().to_string();
    let partition = [
        ("tenant_id", scope.tenant_id.as_str()),
        ("site_key", scope.site_key.as_str()),
        ("topic_key", scope.topic_key.as_str()),
        ("dictionary_revision", request.dictionary_revision.as_str()),
        ("model", profile.model.id()),
        ("dimension", dimension.as_str()),
        ("mode", "document"),
        ("status", "active"),
    ];
    vector_qdrant::verify_dense_collection(
        client,
        &collection,
        profile.dimension.size() as u64,
        Distance::Cosine,
    )
    .await?;
    vector_qdrant::verify_keyword_indexes(
        client,
        &collection,
        partition
            .iter()
            .map(|(field, _)| *field)
            .chain(["canonical_key"]),
    )
    .await?;
    let query =
        crate::embedding_storage::read_embedding_reference(client, &request.query, tenant).await?;
    let vector = query
        .items
        .into_iter()
        .next()
        .context("missing query vector")?
        .vector;
    let filter = Filter::must(
        partition
            .iter()
            .map(|(key, value)| Condition::matches(*key, String::from(*value)))
            .collect::<Vec<_>>(),
    );
    let points = vector_qdrant::search_dense_grouped(
        client,
        &collection,
        vector,
        u64::from(request.limit),
        "canonical_key",
        filter,
    )
    .await?;
    ensure!(
        points.len() <= usize::from(request.limit),
        "canonical candidate bound exceeded"
    );
    let mut keys = BTreeSet::new();
    let mut hits = Vec::with_capacity(points.len());
    for point in points {
        let payload = vector_qdrant::scored_point_payload_map(&point);
        ensure!(
            partition
                .iter()
                .all(|(field, value)| payload.get(*field).is_some_and(|got| got == value)),
            "canonical hit outside partition"
        );
        let key = payload
            .get("canonical_key")
            .context("missing canonical key")?;
        ensure!(
            valid_canonical_key(key) && keys.insert(key.clone()),
            "invalid canonical hit"
        );
        ensure!(
            point.score.is_finite() && point.score.abs() <= 1.00001,
            "invalid cosine score"
        );
        hits.push(EntityVectorHitV2 {
            canonical_key: key.clone(),
            cosine: point.score.clamp(-1.0, 1.0),
        });
    }
    hits.sort_by(|a, b| {
        b.cosine
            .total_cmp(&a.cosine)
            .then_with(|| a.canonical_key.cmp(&b.canonical_key))
    });
    Ok(EntityVectorCandidatesV2 {
        scope: scope.clone(),
        profile,
        dictionary_revision: request.dictionary_revision.clone(),
        collection,
        candidate_limit: request.limit,
        filled_limit: hits.len() == usize::from(request.limit),
        hits,
    })
}
