//! Native Qdrant 1.20 full-text ranking and reciprocal rank fusion.
//! The caller owns authorization, exact text provenance and the dense space.
//! These functions never create a collection or generate provider embeddings.
use anyhow::{ensure, Context, Result};
use qdrant_client::qdrant::{
    CreateFieldIndexCollectionBuilder, FieldType, Filter, Fusion, PrefetchQueryBuilder, Query,
    QueryPointGroupsBuilder, ScoredPoint, TextIndexParamsBuilder, TokenizerType,
};
use qdrant_client::Qdrant;

pub const SOURCE_TEXT_FIELD: &str = "source_text";
const MAX_HITS: u64 = 32;
const MAX_PREFETCH: u64 = 256;
const MAX_QUERY_BYTES: usize = 16 * 1024;

/// Create the native text index and the exact-filter indexes during an
/// admitted index effect, never as a side effect of search.
pub async fn prepare_source_text_indexes(client: &Qdrant, collection: &str) -> Result<()> {
    for field in [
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
    ] {
        let response = client
            .create_field_index(
                CreateFieldIndexCollectionBuilder::new(collection, field, FieldType::Keyword)
                    .wait(true),
            )
            .await?;
        super::ensure_completed_grpc_update(response)?;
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
            let hit = group.hits.into_iter().next().context("missing source hit")?;
            ensure!(
                hit.score.is_finite() && hit.score >= 0.0,
                "invalid native text search score"
            );
            Ok(hit)
        })
        .collect()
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
