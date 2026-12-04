use anyhow::{anyhow, Result};
use std::collections::BTreeMap;

use infrastructure::adapters::voyage_api_adapter::{
    VoyageClient, VoyageEmbeddingOptions, VoyageInputType, VoyageRerankOptions,
};
use vector_qdrant as qdrant;

#[derive(Debug, Clone, Default)]
pub struct SearchResultRecord {
    pub entity_key: String,
    pub score: f32,
    pub payload: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoyageSearchSurface {
    Standard,
    Contextualized,
}

/// Provider truncation is forbidden for evidence-bearing retrieval. Only the
/// non-authoritative rebuild-neighbor advisory may explicitly opt in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RerankInputPolicy {
    RequireFullInput,
    AdvisoryAllowProviderTruncation,
}

impl RerankInputPolicy {
    fn voyage_options(self, top_k: Option<usize>) -> VoyageRerankOptions {
        VoyageRerankOptions {
            top_k,
            truncation: Some(matches!(self, Self::AdvisoryAllowProviderTruncation)),
            return_documents: false,
        }
    }
}

impl VoyageSearchSurface {
    fn default_model(self) -> &'static str {
        match self {
            Self::Standard => "voyage-4-large",
            Self::Contextualized => "voyage-context-3",
        }
    }
}

pub(super) fn env_voyage_model(surface: VoyageSearchSurface) -> String {
    match surface {
        VoyageSearchSurface::Standard => {
            std::env::var("VOYAGE_MODEL").unwrap_or_else(|_| surface.default_model().to_string())
        }
        VoyageSearchSurface::Contextualized => std::env::var("VOYAGE_CONTEXT_MODEL")
            .unwrap_or_else(|_| surface.default_model().to_string()),
    }
}

pub async fn rerank_records(
    query: &str,
    records: Vec<SearchResultRecord>,
    top_k: Option<usize>,
) -> Result<Vec<SearchResultRecord>> {
    rerank_records_with_input_policy(query, records, top_k, RerankInputPolicy::RequireFullInput)
        .await
}

pub async fn rerank_records_with_input_policy(
    query: &str,
    records: Vec<SearchResultRecord>,
    top_k: Option<usize>,
    input_policy: RerankInputPolicy,
) -> Result<Vec<SearchResultRecord>> {
    if records.len() <= 1 {
        return Ok(records);
    }
    let voyage_api_key =
        std::env::var("VOYAGE_API_KEY").map_err(|_| anyhow!("VOYAGE_API_KEY is not set"))?;
    let voyage = VoyageClient::new(
        voyage_api_key,
        env_voyage_model(VoyageSearchSurface::Standard),
    );
    let candidates = records
        .iter()
        .filter_map(|record| {
            let document = record
                .payload
                .get("retrieval_text")
                .or_else(|| record.payload.get("label_ru"))
                .or_else(|| record.payload.get("aliases"))
                .or_else(|| record.payload.get("heading_path"))
                .or_else(|| record.payload.get("entity_key"))
                .map(String::as_str)
                .unwrap_or("")
                .trim();
            if document.is_empty() {
                None
            } else {
                Some((record.clone(), document))
            }
        })
        .collect::<Vec<_>>();
    if candidates.len() <= 1 {
        return Ok(candidates
            .into_iter()
            .map(|(record, _)| record)
            .collect::<Vec<_>>());
    }
    let documents = candidates
        .iter()
        .map(|(_, document)| *document)
        .collect::<Vec<_>>();
    let options = input_policy.voyage_options(top_k);
    let reranked = voyage.rerank(query, &documents, &options, None).await?;
    if reranked.is_empty() {
        return Err(anyhow!(
            "Voyage rerank returned no records for {} input records",
            records.len()
        ));
    }
    let mut reordered = Vec::with_capacity(reranked.len());
    for entry in reranked {
        if let Some((record, _)) = candidates.get(entry.index) {
            let mut record = record.clone();
            record.score = entry.relevance_score;
            reordered.push(record);
        }
    }
    if reordered.is_empty() {
        Err(anyhow!(
            "Voyage rerank returned only out-of-range indexes for {} input records",
            records.len()
        ))
    } else {
        Ok(reordered)
    }
}

// Synthetic readiness probes and untyped payloads cannot become semantic
// evidence or canonical mapping candidates, even if old collections still
// contain them. Bootstrap also deletes legacy probes on the next run.
fn admissible_retrieval_payload(payload: &BTreeMap<String, String>) -> bool {
    payload
        .get("entity_key")
        .is_some_and(|key| !key.trim().is_empty())
        && payload
            .get("entity_type")
            .is_some_and(|kind| !kind.trim().is_empty() && kind != "retrieval_contract_probe")
}

pub async fn search_by_text(
    query: &str,
    collection: &str,
    limit: u64,
) -> Result<Vec<SearchResultRecord>> {
    search_by_text_with_surface(query, collection, limit, VoyageSearchSurface::Standard).await
}

pub async fn search_by_text_with_surface(
    query: &str,
    collection: &str,
    limit: u64,
    surface: VoyageSearchSurface,
) -> Result<Vec<SearchResultRecord>> {
    search_by_text_with_model(query, collection, limit, surface, env_voyage_model(surface)).await
}

/// Explicit model identity for the new independent Knowledge owner. The
/// legacy callers still use their original environment-selected model.
pub(super) async fn search_by_text_with_model(
    query: &str,
    collection: &str,
    limit: u64,
    surface: VoyageSearchSurface,
    voyage_model: String,
) -> Result<Vec<SearchResultRecord>> {
    let qdrant_url =
        std::env::var("QDRANT_URL").unwrap_or_else(|_| "http://localhost:6334".to_string());
    let voyage_api_key =
        std::env::var("VOYAGE_API_KEY").map_err(|_| anyhow!("VOYAGE_API_KEY is not set"))?;

    let client = qdrant::connect_qdrant(&qdrant_url).await?;
    let voyage = VoyageClient::new(voyage_api_key, voyage_model);

    let vector = match surface {
        VoyageSearchSurface::Standard => voyage
            .embed_batch_with_settings(
                &[query],
                &VoyageEmbeddingOptions {
                    input_type: Some(VoyageInputType::Query),
                    output_dimension: Some(1024),
                    output_dtype: None,
                    truncation: Some(false),
                },
            )
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| anyhow!("empty embedding from Voyage"))?,
        VoyageSearchSurface::Contextualized => voyage
            .contextualized_embed(
                &[vec![query]],
                &VoyageEmbeddingOptions {
                    input_type: Some(VoyageInputType::Query),
                    output_dimension: Some(1024),
                    output_dtype: None,
                    truncation: Some(false),
                },
                None,
            )
            .await?
            .into_iter()
            .next()
            .and_then(|group| group.into_iter().next())
            .ok_or_else(|| anyhow!("empty contextualized embedding from Voyage"))?,
    };

    let points = qdrant::search_dense(&client, collection, vector, limit, None).await?;
    let mut out = Vec::with_capacity(points.len());
    for p in points {
        let payload = qdrant::scored_point_payload_map(&p);
        if !admissible_retrieval_payload(&payload) {
            continue;
        }
        let entity_key = payload.get("entity_key").cloned().unwrap_or_default();
        out.push(SearchResultRecord {
            entity_key,
            score: p.score,
            payload,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod retrieval_payload_policy_tests {
    use super::*;

    #[test]
    fn rerank_requires_full_input_unless_advisory_policy_explicitly_opts_in() {
        let strict = RerankInputPolicy::RequireFullInput.voyage_options(Some(8));
        assert_eq!(strict.top_k, Some(8));
        assert_eq!(strict.truncation, Some(false));
        assert!(!strict.return_documents);

        let advisory = RerankInputPolicy::AdvisoryAllowProviderTruncation.voyage_options(Some(8));
        assert_eq!(advisory.top_k, Some(8));
        assert_eq!(advisory.truncation, Some(true));
        assert!(!advisory.return_documents);
    }

    #[test]
    fn synthetic_probe_or_missing_identity_never_becomes_search_evidence() {
        let actual = BTreeMap::from([
            ("entity_type".to_string(), "raw_section".to_string()),
            ("entity_key".to_string(), "raw_section:42".to_string()),
        ]);
        assert!(admissible_retrieval_payload(&actual));

        let mut synthetic = actual.clone();
        synthetic.insert(
            "entity_type".to_string(),
            "retrieval_contract_probe".to_string(),
        );
        assert!(!admissible_retrieval_payload(&synthetic));

        let mut no_key = actual.clone();
        no_key.remove("entity_key");
        assert!(!admissible_retrieval_payload(&no_key));

        let mut no_type = actual;
        no_type.remove("entity_type");
        assert!(!admissible_retrieval_payload(&no_type));
    }
}
