//! Scoped source vector index and retrieval. No provider calls, database
//! reads, source authenticity claims, or collection creation at query time.
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{ensure, Context, Result};
use truth_domain::knowledge_model::KnowledgeScopeV1;
use truth_domain::operations::FactSourceV1;

use truth_domain::vector_embedding_contract::{
    embedding_result_point_id, ContextIdentityV1, EmbeddingIdentityV1, EmbeddingModeV1,
    EmbeddingProfileV1, EmbeddingReferenceV1,
};
use truth_domain::vector_sources::{
    exact_source_read, source_point_id, ExpectedSourceSectionV1, SourceDiscoveryV1,
    SourceIndexObservationV1, SourceIndexSectionObservationV1, SourceSearchCandidatesV1,
    SourceTextSearchV1, SourceTextSelectionV1, SourceVectorHitV1, SourceVectorIndexReceiptV1,
    SourceVectorScoreKindV1, SourceVectorSearchModeV1, SourceVectorSearchV1,
};
pub use vector_qdrant::connect_qdrant;
use vector_qdrant::{Condition, Filter, Qdrant};

use crate::embedding_storage::{read_embedding_reference, reference_descriptors};

fn partition(scope: &KnowledgeScopeV1, profile: EmbeddingProfileV1) -> BTreeMap<String, String> {
    BTreeMap::from([
        ("kind".into(), "knowledge.paid_embedding.v1".into()),
        ("source_indexed".into(), "true".into()),
        ("tenant_id".into(), scope.tenant_id.clone()),
        ("site_key".into(), scope.site_key.clone()),
        ("topic_key".into(), scope.topic_key.clone()),
        ("model".into(), profile.model.id().into()),
        ("dimension".into(), profile.dimension.size().to_string()),
        ("mode".into(), "document".into()),
    ])
}

/// Activate source search on the already persisted paid points. Only the
/// existing owner can authorize this metadata effect using History and SQL.
pub async fn index_source_vectors(
    client: &Qdrant,
    reference: &EmbeddingReferenceV1,
    tenant: &str,
) -> Result<SourceVectorIndexReceiptV1> {
    reference.validate_source(tenant)?;
    let collection = truth_domain::vector_sources::source_vector_collection(reference.profile);
    let expected = reference_descriptors(reference, tenant)?;
    let stored = read_embedding_reference(client, reference, tenant).await?;
    let unique: Vec<_> = expected
        .iter()
        .cloned()
        .collect::<BTreeMap<_, _>>()
        .into_iter()
        .collect();
    let ids: Vec<_> = unique.iter().map(|(id, _)| id.clone()).collect();
    vector_qdrant::read_source_indexable_dense_vectors(client, &collection, &unique, false).await?;
    vector_qdrant::source_text_search::prepare_source_text_indexes(client, &collection).await?;
    vector_qdrant::mark_source_points_indexed(client, &collection, &ids).await?;
    let vectors =
        vector_qdrant::read_source_indexable_dense_vectors(client, &collection, &unique, true)
            .await?;
    let by_id: BTreeMap<_, _> = ids.iter().cloned().zip(vectors).collect();
    let vectors: Vec<_> = expected.iter().map(|(id, _)| &by_id[id]).collect();
    ensure!(
        vectors
            .iter()
            .zip(&stored.items)
            .all(|(vector, item)| *vector == &item.vector),
        "source index altered paid vectors"
    );
    Ok(SourceVectorIndexReceiptV1 {
        scope: reference.scope.clone(),
        profile: reference.profile,
        point_ids: ids,
    })
}

fn parse_hit(
    scope: &KnowledgeScopeV1,
    profile: EmbeddingProfileV1,
    score_kind: SourceVectorScoreKindV1,
    payload: &BTreeMap<String, String>,
    score: f32,
) -> Result<SourceVectorHitV1> {
    let expected = partition(scope, profile);
    ensure!(
        expected
            .iter()
            .all(|(key, value)| payload.get(key) == Some(value))
            && match score_kind {
                SourceVectorScoreKindV1::DenseDot => (-1.0001..=1.0001).contains(&score),
                SourceVectorScoreKindV1::Discovery => score.is_finite(),
                SourceVectorScoreKindV1::IndexInspection => false,
                SourceVectorScoreKindV1::ReciprocalRankFusion
                | SourceVectorScoreKindV1::LexicalBm25 => {
                    score.is_finite() && score >= 0.0
                }
            },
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
    let text = field(vector_qdrant::source_text_search::SOURCE_TEXT_FIELD)?;
    ensure!(
        vector_qdrant::source_text_search::matches_source_text(&text, &text_hash),
        "source search text hash mismatch"
    );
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
    let context = if profile.model.id() == "voyage-context-4" {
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
        score: match score_kind {
            SourceVectorScoreKindV1::DenseDot => score.clamp(-1.0, 1.0),
            SourceVectorScoreKindV1::Discovery => score,
            SourceVectorScoreKindV1::IndexInspection => anyhow::bail!("inspection has no hits"),
            SourceVectorScoreKindV1::ReciprocalRankFusion
            | SourceVectorScoreKindV1::LexicalBm25 => score,
        },
        read: exact_source_read(scope, source),
    })
}

/// Count only the selected source profile and exact expected section hashes.
/// No counts are taken on the usual nonempty search path unless requested.
async fn observe_index(
    client: &Qdrant,
    collection: &str,
    scope: &KnowledgeScopeV1,
    profile: EmbeddingProfileV1,
    expected: &[ExpectedSourceSectionV1],
    empty: bool,
) -> Result<Option<SourceIndexObservationV1>> {
    if !empty && expected.is_empty() {
        return Ok(None);
    }
    let mut base = partition(scope, profile);
    base.remove("source_indexed");
    let base = Filter::must(
        base.into_iter()
            .map(|(key, value)| Condition::matches(key, value))
            .collect::<Vec<_>>(),
    );
    let marker = Condition::matches("source_indexed", "true".to_owned());
    let mut active = base.clone();
    active.must.push(marker.clone());
    let active_points = vector_qdrant::count_filtered_points(client, collection, active).await?;
    let mut sections = Vec::with_capacity(expected.len());
    for item in expected {
        let mut exact = base.clone();
        exact.must.extend([
            Condition::matches("source_key", item.source.source_key.clone()),
            Condition::matches("snapshot_ref", item.source.snapshot_ref.clone()),
            Condition::matches("section_id", item.source.section_id.clone()),
            Condition::matches("text_hash", item.text_hash.clone()),
        ]);
        let mut active = exact.clone();
        active.must.push(marker.clone());
        exact.must_not.push(marker.clone());
        let active_points =
            vector_qdrant::count_filtered_points(client, collection, active).await?;
        let inactive_points =
            vector_qdrant::count_filtered_points(client, collection, exact).await?;
        sections.push(SourceIndexSectionObservationV1 {
            expected: item.clone(),
            active_points,
            inactive_points,
        });
    }
    Ok(Some(SourceIndexObservationV1 {
        collection_present: true,
        active_points,
        sections,
    }))
}

fn exclude_hits(filter: &mut Filter, keys: &[String]) {
    filter.must_not.extend(
        keys.iter()
            .cloned()
            .map(|key| Condition::matches("item_key", key)),
    );
}

/// Supplied only by the authorized owner, never by the search request.
#[derive(Debug, Clone)]
pub struct AdmittedSourceSections {
    pub source_key: String,
    pub snapshot_ref: String,
    pub section_ids: Vec<String>,
}

impl From<(String, String, Vec<String>)> for AdmittedSourceSections {
    fn from((source_key, snapshot_ref, section_ids): (String, String, Vec<String>)) -> Self {
        Self {
            source_key,
            snapshot_ref,
            section_ids,
        }
    }
}

/// Keep each section list paired with its source and revision. Independent match-any predicates
/// would admit the Cartesian product of unrelated catalog entries.
fn restrict_revisions(filter: &mut Filter, revisions: &[AdmittedSourceSections]) -> Result<()> {
    ensure!(revisions.len() <= 1024, "search revision bound exceeded");
    ensure!(
        revisions.iter().all(|r| !r.section_ids.is_empty()),
        "missing admitted sections"
    );
    if revisions.is_empty() {
        // Qdrant treats an empty should list as unrestricted.
        filter
            .must_not
            .push(Condition::matches("source_indexed", "true".to_owned()));
    } else {
        filter.must.push(
            Filter::should(revisions.iter().map(|revision| {
                Condition::from(Filter::must([
                    Condition::matches("source_key", revision.source_key.clone()),
                    Condition::matches("snapshot_ref", revision.snapshot_ref.clone()),
                    Condition::matches("section_id", revision.section_ids.clone()),
                ]))
            }))
            .into(),
        );
    }
    Ok(())
}

/// The installed owner supplies the collection. Caller controls only its
/// typed query and bounded hit count, never an arbitrary Qdrant filter.
pub async fn search_source_vectors(
    client: &Qdrant,
    collection: &str,
    query: &SourceVectorSearchV1,
    revisions: &[AdmittedSourceSections],
    tenant: &str,
) -> Result<SourceSearchCandidatesV1> {
    query.validate(tenant)?;
    vector_qdrant::verify_dense_collection(
        client,
        collection,
        query.query.profile.dimension.size() as u64,
        vector_qdrant::Distance::Dot,
    )
    .await?;
    let mut filter = Filter::must(
        partition(&query.query.scope, query.query.profile)
            .into_iter()
            .map(|(key, value)| Condition::matches(key, value))
            .collect::<Vec<_>>(),
    );
    restrict_revisions(&mut filter, revisions)?;
    exclude_hits(&mut filter, &query.policy.exclude);
    let vector = &query.query.items[0].vector;
    let norm = vector
        .iter()
        .map(|&v| f64::from(v).powi(2))
        .sum::<f64>()
        .sqrt();
    ensure!(norm.is_finite() && norm > 0.0, "invalid source query norm");
    let vector = vector
        .iter()
        .map(|&v| (f64::from(v) / norm) as f32)
        .collect();
    let limit = u64::from(query.policy.limit);
    let points = match &query.policy.mode {
        SourceVectorSearchModeV1::Semantic => {
            vector_qdrant::search_dense_grouped(
                client, collection, vector, limit, "item_key", filter,
            )
            .await?
        }
        SourceVectorSearchModeV1::Hybrid { text, prefetch } => {
            use vector_qdrant::source_text_search::{search_source_text_grouped, SourceTextQuery};
            search_source_text_grouped(
                client,
                collection,
                SourceTextQuery::Hybrid {
                    text: text.clone(),
                    vector,
                    prefetch: u64::from(*prefetch),
                },
                limit,
                filter,
            )
            .await?
        }
    };
    let hits = collect_source_hits(
        &query.query.scope,
        query.query.profile,
        query.policy.score_kind(),
        query.policy.limit,
        points,
    )?;
    let result = SourceSearchCandidatesV1 {
        query: Some(query.query.items[0].identity.clone()),
        query_hash: query.query.items[0].identity.text_hash.clone(),
        profile: EmbeddingProfileV1 {
            mode: EmbeddingModeV1::Document,
            ..query.query.profile
        },
        scope: query.query.scope.clone(),
        score_kind: query.policy.score_kind(),
        freshness: query.policy.freshness,
        limit: query.policy.limit,
        exclude: query.policy.exclude.clone(),
        index_observation: observe_index(
            client,
            collection,
            &query.query.scope,
            query.query.profile,
            &query.policy.inspect,
            hits.is_empty(),
        )
        .await?,
        hits,
    };
    result.validate(tenant)?;
    Ok(result)
}

/// Search the indexed corpus with native BM25, without reading any query
/// vector or contacting the embedding/ranking provider.
pub async fn search_source_text(
    client: &Qdrant,
    request: &SourceTextSearchV1,
    revisions: &[AdmittedSourceSections],
    tenant: &str,
) -> Result<SourceSearchCandidatesV1> {
    use vector_qdrant::source_text_search::{search_source_text_grouped, SourceTextQuery};
    request.validate(tenant)?;
    let collection = truth_domain::vector_sources::source_vector_collection(request.profile);
    if request.selection == SourceTextSelectionV1::InspectIndex {
        let index_observation = if client.collection_exists(&collection).await? {
            vector_qdrant::verify_dense_collection(
                client,
                &collection,
                request.profile.dimension.size() as u64,
                vector_qdrant::Distance::Dot,
            )
            .await?;
            observe_index(
                client,
                &collection,
                &request.scope,
                request.profile,
                &request.inspect,
                true,
            )
            .await?
        } else {
            Some(SourceIndexObservationV1 {
                collection_present: false,
                active_points: 0,
                sections: request
                    .inspect
                    .iter()
                    .cloned()
                    .map(|expected| SourceIndexSectionObservationV1 {
                        expected,
                        active_points: 0,
                        inactive_points: 0,
                    })
                    .collect(),
            })
        };
        let result = SourceSearchCandidatesV1 {
            scope: request.scope.clone(),
            profile: request.profile,
            query: None,
            query_hash: request.query_hash(),
            score_kind: SourceVectorScoreKindV1::IndexInspection,
            freshness: request.freshness,
            limit: 0,
            exclude: Vec::new(),
            index_observation,
            hits: Vec::new(),
        };
        result.validate(tenant)?;
        return Ok(result);
    }
    let SourceTextSelectionV1::Lexical {
        text,
        limit,
        exclude,
    } = &request.selection
    else {
        anyhow::bail!("invalid text selection");
    };
    vector_qdrant::verify_dense_collection(
        client,
        &collection,
        request.profile.dimension.size() as u64,
        vector_qdrant::Distance::Dot,
    )
    .await?;
    let mut filter = Filter::must(
        partition(&request.scope, request.profile)
            .into_iter()
            .map(|(key, value)| Condition::matches(key, value))
            .collect::<Vec<_>>(),
    );
    restrict_revisions(&mut filter, revisions)?;
    exclude_hits(&mut filter, exclude);
    let points = search_source_text_grouped(
        client,
        &collection,
        SourceTextQuery::Lexical { text: text.clone() },
        u64::from(*limit),
        filter,
    )
    .await?;
    let hits = collect_source_hits(
        &request.scope,
        request.profile,
        SourceVectorScoreKindV1::LexicalBm25,
        *limit,
        points,
    )?;
    let result = SourceSearchCandidatesV1 {
        scope: request.scope.clone(),
        profile: request.profile,
        query: None,
        query_hash: request.query_hash(),
        score_kind: SourceVectorScoreKindV1::LexicalBm25,
        freshness: request.freshness,
        limit: *limit,
        exclude: exclude.clone(),
        index_observation: observe_index(
            client,
            &collection,
            &request.scope,
            request.profile,
            &request.inspect,
            hits.is_empty(),
        )
        .await?,
        hits,
    };
    result.validate(tenant)?;
    Ok(result)
}

/// Resolve only confirmed example references. Exclude all example identities
/// from results, including alternate physical copies of the same source.
pub async fn discover_source_vectors(
    client: &Qdrant,
    request: &SourceDiscoveryV1,
    tenant: &str,
) -> Result<SourceSearchCandidatesV1> {
    use truth_domain::vector_embedding_contract::EmbeddingSetV1;
    use truth_domain::vector_sources::DiscoveryExampleV1;
    request.validate(tenant)?;
    let target = read_embedding_reference(client, &request.target, tenant).await?;
    let profile = EmbeddingProfileV1 {
        mode: EmbeddingModeV1::Document,
        ..request.target.profile
    };
    let collection = truth_domain::vector_sources::source_vector_collection(profile);
    let mut examples: Vec<EmbeddingSetV1> = Vec::with_capacity(request.examples.len());
    for reference in &request.examples {
        examples.push(read_embedding_reference(client, reference, tenant).await?);
    }
    let vector = |example: &DiscoveryExampleV1| -> Result<Vec<f32>> {
        let set = &examples[usize::from(example.reference_index)];
        let item = set
            .items
            .iter()
            .find(|item| item.identity.key == example.key)
            .context("confirmed discovery example missing")?;
        Ok(item.vector.clone())
    };
    let mut pairs = Vec::with_capacity(request.pairs.len());
    let mut excluded: BTreeSet<_> = request.exclude.iter().cloned().collect();
    for pair in &request.pairs {
        pairs.push((vector(&pair.positive)?, vector(&pair.negative)?));
        for example in [&pair.positive, &pair.negative] {
            excluded.insert(source_point_id(
                &request.target.scope,
                profile,
                request.example_identity(example)?,
            )?);
        }
    }
    let mut filter = Filter::must(
        partition(&request.target.scope, profile)
            .into_iter()
            .map(|(key, value)| Condition::matches(key, value))
            .collect::<Vec<_>>(),
    );
    filter.must_not.extend(
        excluded
            .iter()
            .cloned()
            .map(|key| Condition::matches("item_key", key)),
    );
    let points = vector_qdrant::source_text_search::discover_source_grouped(
        client,
        &collection,
        target.items[0].vector.clone(),
        pairs,
        u64::from(request.limit),
        filter,
    )
    .await?;
    let hits = collect_source_hits(
        &request.target.scope,
        profile,
        SourceVectorScoreKindV1::Discovery,
        request.limit,
        points,
    )?;
    ensure!(
        hits.iter().all(|hit| !excluded.contains(&hit.identity.key)),
        "discovery returned excluded example"
    );
    let result = SourceSearchCandidatesV1 {
        scope: request.target.scope.clone(),
        profile,
        query: Some(request.target.items[0].clone()),
        query_hash: request.query_hash()?,
        score_kind: SourceVectorScoreKindV1::Discovery,
        freshness: request.freshness,
        limit: request.limit,
        exclude: request.exclude.clone(),
        index_observation: observe_index(
            client,
            &collection,
            &request.target.scope,
            profile,
            &request.inspect,
            hits.is_empty(),
        )
        .await?,
        hits,
    };
    result.validate(tenant)?;
    Ok(result)
}

/// Analyze all pairs among explicit confirmed document or peer references.
/// Native Search Matrix runs over exact point IDs, never an arbitrary sample.
/// Readback authenticates the coordinates and the matrix must agree with
/// their dot products within floating-point tolerance.
pub async fn analyze_source_matrix(
    client: &Qdrant,
    request: &truth_domain::vector_similarity::SourceMatrixRequestV1,
    tenant: &str,
) -> Result<truth_domain::vector_similarity::SourceMatrixReportV1> {
    request.validate(tenant)?;
    let first = &request.references[0];
    let collection = truth_domain::vector_sources::source_vector_collection(first.profile);
    let document = first.profile.mode == EmbeddingModeV1::Document;
    let mut ids = Vec::new();
    let mut vectors: Vec<Vec<f32>> = Vec::new();
    let mut positions: BTreeMap<String, usize> = BTreeMap::new();
    let mut logical_positions = Vec::new();
    for reference in &request.references {
        let set = read_embedding_reference(client, reference, tenant).await?;
        let expected = reference_descriptors(reference, tenant)?;
        if document {
            let indexed = vector_qdrant::read_source_indexable_dense_vectors(
                client,
                &collection,
                &expected,
                true,
            )
            .await?;
            ensure!(
                indexed.len() == set.items.len()
                    && indexed.iter().zip(&set.items).all(|(a, b)| a == &b.vector),
                "source matrix vector changed"
            );
        }
        for ((id, _), item) in expected.into_iter().zip(set.items) {
            let position = if let Some(&position) = positions.get(&id) {
                ensure!(
                    vectors[position] == item.vector,
                    "reused matrix vector changed"
                );
                position
            } else {
                let position = ids.len();
                positions.insert(id.clone(), position);
                ids.push(id);
                vectors.push(item.vector);
                position
            };
            logical_positions.push(position);
        }
    }
    let mut scope = partition(&first.scope, first.profile);
    if !document {
        scope.remove("source_indexed");
        scope.insert("mode".into(), "peer".into());
    }
    let filter = Filter::must(
        scope
            .into_iter()
            .map(|(key, value)| Condition::matches(key, value))
            .collect::<Vec<_>>(),
    );
    let matrix = if ids.len() == 1 {
        vec![vec![1.0]]
    } else {
        vector_qdrant::source_text_search::complete_source_matrix(client, &collection, &ids, filter)
            .await?
    };
    for (i, left) in vectors.iter().enumerate() {
        for (j, right) in vectors.iter().enumerate().skip(i + 1) {
            let dot: f64 = left
                .iter()
                .zip(right)
                .map(|(&a, &b)| f64::from(a) * f64::from(b))
                .sum();
            ensure!(
                (matrix[i][j] - dot).abs() <= 0.0002,
                "Qdrant matrix disagrees with confirmed vectors"
            );
        }
    }
    let logical_matrix: Vec<Vec<f64>> = logical_positions
        .iter()
        .map(|&i| logical_positions.iter().map(|&j| matrix[i][j]).collect())
        .collect();
    Ok(request.report(&logical_matrix, tenant)?)
}

fn collect_source_hits(
    scope: &KnowledgeScopeV1,
    mut profile: EmbeddingProfileV1,
    score_kind: SourceVectorScoreKindV1,
    limit: u16,
    points: Vec<vector_qdrant::ScoredPoint>,
) -> Result<Vec<SourceVectorHitV1>> {
    ensure!(
        points.len() <= usize::from(limit),
        "source hit limit exceeded"
    );
    let mut hits = Vec::new();
    let mut seen = BTreeSet::new();
    profile.mode = EmbeddingModeV1::Document;
    for point in points {
        let payload = vector_qdrant::scored_point_payload_map(&point);
        let hit = parse_hit(scope, profile, score_kind, &payload, point.score)?;
        let key = source_point_id(scope, profile, &hit.identity)?;
        let origin = payload.get("origin").context("missing paid dispatch")?;
        let ordinal: usize = payload
            .get("ordinal")
            .context("missing paid ordinal")?
            .parse()?;
        let point_id = embedding_result_point_id(origin, ordinal)?;
        ensure!(
            hit.identity.key == key && point.id == Some(point_id.into()) && seen.insert(key),
            "foreign or duplicate source vector point identity"
        );
        hits.push(hit);
    }
    hits.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.identity.key.cmp(&b.identity.key))
    });
    Ok(hits)
}
