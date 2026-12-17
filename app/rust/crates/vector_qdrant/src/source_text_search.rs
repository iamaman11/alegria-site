//! Native Qdrant 1.20 full-text ranking and reciprocal rank fusion.
//! The caller owns authorization, exact text provenance and the dense space.
//! These functions never create a collection or generate provider embeddings.
use anyhow::{ensure, Context, Result};
use qdrant_client::qdrant::{
    CreateFieldIndexCollectionBuilder, FieldType, Filter, Fusion, PayloadSchemaType,
    PrefetchQueryBuilder, Query, QueryPointGroupsBuilder, ScoredPoint, TextIndexParamsBuilder,
    TokenizerType,
};
use qdrant_client::Qdrant;

pub const SOURCE_TEXT_FIELD: &str = "source_text";
const MAX_HITS: u64 = 32;
const MAX_PREFETCH: u64 = 256;
const MAX_QUERY_BYTES: usize = 16 * 1024;

pub fn matches_source_text(text: &str, digest: &str) -> bool {
    !text.trim().is_empty() && blake3::hash(text.as_bytes()).to_hex().as_str() == digest
}

pub async fn prepare_keyword_indexes<'a>(
    client: &Qdrant,
    collection: &str,
    fields: impl IntoIterator<Item = &'a str>,
) -> Result<()> {
    let schema = client
        .collection_info(collection)
        .await?
        .result
        .context("missing Qdrant source collection")?
        .payload_schema;
    for field in fields {
        if let Some(installed) = schema.get(field) {
            ensure!(
                installed.data_type() == PayloadSchemaType::Keyword,
                "Qdrant source keyword index type mismatch: {field}"
            );
            continue;
        }
        let response = client
            .create_field_index(
                CreateFieldIndexCollectionBuilder::new(collection, field, FieldType::Keyword)
                    .wait(true),
            )
            .await?;
        super::ensure_completed_grpc_update(response)?;
    }
    Ok(())
}

/// Create the native text index and the exact-filter indexes during an
/// admitted index effect, never as a side effect of search.
pub async fn prepare_source_text_indexes(client: &Qdrant, collection: &str) -> Result<()> {
    prepare_keyword_indexes(
        client,
        collection,
        [
            "kind",
            "source_indexed",
            "tenant_id",
            "site_key",
            "topic_key",
            "model",
            "dimension",
            "mode",
            "item_key",
            "source_key",
            "snapshot_ref",
            "section_id",
            "text_hash",
        ],
    )
    .await?;
    let schema = client
        .collection_info(collection)
        .await?
        .result
        .context("missing Qdrant source collection")?
        .payload_schema;
    if let Some(installed) = schema.get(SOURCE_TEXT_FIELD) {
        use qdrant_client::qdrant::payload_index_params::IndexParams;
        ensure!(
            installed.data_type() == PayloadSchemaType::Text,
            "Qdrant source text index type mismatch"
        );
        let Some(IndexParams::TextIndexParams(params)) = installed
            .params
            .as_ref()
            .and_then(|params| params.index_params.as_ref())
        else {
            anyhow::bail!("Qdrant source text index parameters missing");
        };
        ensure!(
            params.tokenizer() == TokenizerType::Word
                && params.lowercase()
                && params.scoring.is_some(),
            "Qdrant source BM25 index profile mismatch"
        );
        return Ok(());
    }
    let response = client
        .create_field_index(
            CreateFieldIndexCollectionBuilder::new(collection, SOURCE_TEXT_FIELD, FieldType::Text)
                .field_index_params(
                    TextIndexParamsBuilder::new(TokenizerType::Word)
                        .lowercase(true)
                        .bm25_scoring()
                        .build(),
                )
                .wait(true),
        )
        .await?;
    super::ensure_completed_grpc_update(response)
}

/// Attach exact derived text without modifying the physical vector or
/// its identity. The caller verifies the admitted source and hashes.
pub async fn store_source_texts(
    client: &Qdrant,
    collection: &str,
    texts: &std::collections::BTreeMap<String, String>,
) -> Result<()> {
    use qdrant_client::qdrant::{PointsIdsList, SetPayloadPointsBuilder};
    use qdrant_client::Payload;
    ensure!(!texts.is_empty(), "empty source text projection");
    for (id, text) in texts {
        ensure!(!text.trim().is_empty(), "empty projected source text");
        let payload: Payload = serde_json::json!({"source_text": text}).try_into()?;
        let response = client
            .set_payload(
                SetPayloadPointsBuilder::new(collection, payload)
                    .points_selector(PointsIdsList {
                        ids: vec![id.clone().into()],
                    })
                    .wait(true),
            )
            .await?;
        super::ensure_completed_grpc_update(response)?;
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub enum SourceTextQuery {
    Lexical {
        text: String,
    },
    Hybrid {
        text: String,
        vector: Vec<f32>,
        prefetch: u64,
    },
}

impl SourceTextQuery {
    fn validate(&self, limit: u64) -> Result<()> {
        ensure!((1..=MAX_HITS).contains(&limit), "invalid source hit limit");
        let text = match self {
            Self::Lexical { text } => text,
            Self::Hybrid {
                text,
                vector,
                prefetch,
            } => {
                super::validate_dense_vector(vector)?;
                ensure!(
                    (limit..=MAX_PREFETCH).contains(prefetch),
                    "invalid source hybrid candidate bound"
                );
                text
            }
        };
        ensure!(
            !text.trim().is_empty() && text.len() <= MAX_QUERY_BYTES,
            "invalid source lexical query"
        );
        Ok(())
    }
}

/// Native BM25 or native RRF on the same collection and same filtered corpus.
/// Both prefetch branches and the final grouping have identical scope.
/// The result keeps provider rank order and its original score semantics.
pub async fn search_source_text_grouped(
    client: &Qdrant,
    collection: &str,
    query: SourceTextQuery,
    limit: u64,
    filter: Filter,
) -> Result<Vec<ScoredPoint>> {
    query.validate(limit)?;
    let base = QueryPointGroupsBuilder::new(collection, "item_key")
        .limit(limit)
        .group_size(1u64)
        .filter(filter.clone())
        .with_payload(true);
    let request = match query {
        SourceTextQuery::Lexical { text } => {
            base.query(Query::new_text(text)).using(SOURCE_TEXT_FIELD)
        }
        SourceTextQuery::Hybrid {
            text,
            vector,
            prefetch,
        } => base.query(Query::new_fusion(Fusion::Rrf)).prefetch(vec![
            PrefetchQueryBuilder::default()
                .query(Query::new_nearest(vector))
                .filter(filter.clone())
                .limit(prefetch)
                .build(),
            PrefetchQueryBuilder::default()
                .query(Query::new_text(text))
                .using(SOURCE_TEXT_FIELD)
                .filter(filter)
                .limit(prefetch)
                .build(),
        ]),
    };
    let result = client
        .query_groups(request)
        .await?
        .result
        .context("missing Qdrant grouped text query result")?;
    ensure!(
        result.groups.len() <= limit as usize,
        "Qdrant source group limit exceeded"
    );
    result
        .groups
        .into_iter()
        .map(|group| {
            ensure!(group.hits.len() == 1, "invalid source group size");
            let hit = group
                .hits
                .into_iter()
                .next()
                .context("missing source hit")?;
            ensure!(
                hit.score.is_finite() && hit.score >= 0.0,
                "invalid native text search score"
            );
            Ok(hit)
        })
        .collect()
}

/// Qdrant 1.20 universal Query API. Discovery uses a target and paired
/// context, not average-vector recommendation or a local scoring formula.
pub async fn discover_source_grouped(
    client: &Qdrant,
    collection: &str,
    target: Vec<f32>,
    pairs: Vec<(Vec<f32>, Vec<f32>)>,
    limit: u64,
    filter: Filter,
) -> Result<Vec<ScoredPoint>> {
    use qdrant_client::qdrant::{ContextInputBuilder, DiscoverInputBuilder};
    super::validate_dense_vector(&target)?;
    ensure!(
        (1..=MAX_HITS).contains(&limit) && (1..=8).contains(&pairs.len()),
        "invalid discovery bounds"
    );
    let mut context = ContextInputBuilder::default();
    for (positive, negative) in pairs {
        super::validate_dense_vector(&positive)?;
        super::validate_dense_vector(&negative)?;
        ensure!(
            positive.len() == target.len()
                && negative.len() == target.len()
                && positive != negative,
            "invalid discovery context pair"
        );
        context = context.add_pair(positive, negative);
    }
    let result = client
        .query_groups(
            QueryPointGroupsBuilder::new(collection, "item_key")
                .query(Query::new_discover(DiscoverInputBuilder::new(
                    target, context,
                )))
                .limit(limit)
                .group_size(1u64)
                .filter(filter)
                .with_payload(true),
        )
        .await?
        .result
        .context("missing Qdrant discovery group result")?;
    ensure!(
        result.groups.len() <= limit as usize,
        "Qdrant discovery group limit exceeded"
    );
    result
        .groups
        .into_iter()
        .map(|group| {
            ensure!(group.hits.len() == 1, "invalid discovery group size");
            let hit = group
                .hits
                .into_iter()
                .next()
                .context("missing discovery hit")?;
            ensure!(hit.score.is_finite(), "invalid native discovery score");
            Ok(hit)
        })
        .collect()
}

/// Full pair matrix for an explicitly selected finite set of points.
/// The server's general matrix endpoint samples points, so restrict the
/// filter by exact IDs, request every neighbor, and reject incomplete or
/// asymmetric responses. Do not pretend a sampled corpus is exhaustive.
pub async fn complete_source_matrix(
    client: &Qdrant,
    collection: &str,
    ids: &[String],
    mut filter: Filter,
) -> Result<Vec<Vec<f64>>> {
    use qdrant_client::qdrant::{Condition, PointId, SearchMatrixPointsBuilder};
    use std::collections::BTreeSet;

    let n = ids.len();
    ensure!((2..=32).contains(&n), "invalid source matrix size");
    ensure!(
        ids.iter().collect::<BTreeSet<_>>().len() == n,
        "duplicate source matrix point"
    );
    let point_ids: Vec<PointId> = ids.iter().cloned().map(Into::into).collect();
    filter.must.push(Condition::has_id(point_ids.clone()));
    let response = client
        .search_matrix_pairs(
            SearchMatrixPointsBuilder::new(collection)
                .filter(filter)
                .sample(n as u64)
                .limit((n - 1) as u64),
        )
        .await?
        .result
        .context("missing Qdrant source matrix result")?;
    ensure!(
        response.pairs.len() == n * (n - 1),
        "incomplete Qdrant source matrix"
    );
    let index = |point: Option<PointId>| -> Result<usize> {
        let point = point.context("missing Qdrant matrix point ID")?;
        point_ids
            .iter()
            .position(|id| id == &point)
            .context("foreign Qdrant matrix point")
    };
    let mut scores = vec![vec![None; n]; n];
    for pair in response.pairs {
        let a = index(pair.a)?;
        let b = index(pair.b)?;
        ensure!(
            a != b && (-1.0001..=1.0001).contains(&pair.score),
            "invalid Qdrant matrix pair"
        );
        ensure!(
            scores[a][b]
                .replace(f64::from(pair.score).clamp(-1.0, 1.0))
                .is_none(),
            "duplicate Qdrant matrix pair"
        );
    }
    let mut complete = vec![vec![1.0; n]; n];
    for a in 0..n {
        for b in a + 1..n {
            let ab = scores[a][b].context("missing Qdrant matrix pair")?;
            let ba = scores[b][a].context("missing reciprocal Qdrant matrix pair")?;
            ensure!((ab - ba).abs() <= 0.0001, "asymmetric Qdrant matrix");
            let score = (ab + ba) / 2.0;
            complete[a][b] = score;
            complete[b][a] = score;
        }
    }
    Ok(complete)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lexical_and_hybrid_bounds_are_explicit() {
        let lexical = SourceTextQuery::Lexical {
            text: "oak warranty".into(),
        };
        assert!(lexical.validate(1).is_ok());
        assert!(lexical.validate(33).is_err());
        assert!(SourceTextQuery::Lexical { text: " ".into() }
            .validate(1)
            .is_err());
        for (vector, prefetch) in [(vec![f32::NAN], 10), (vec![1.0], 1), (vec![1.0], 257)] {
            assert!(SourceTextQuery::Hybrid {
                text: "oak".into(),
                vector,
                prefetch,
            }
            .validate(2)
            .is_err());
        }
    }
}
