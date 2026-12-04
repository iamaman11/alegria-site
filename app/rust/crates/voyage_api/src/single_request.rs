//! Single-send Voyage transport for admitted effect owners. The caller
//! must reserve durable provider authority before consuming a request.
use super::{VoyageRerankRequest, VoyageRerankResponse, VoyageRequest};
use anyhow::{ensure, Result};
use http_client::SingleJsonPost;
use serde::Deserialize;
use std::collections::BTreeSet;
use std::time::Duration;

const VECTOR_DIMENSION: usize = 1024;
const MAX_RESPONSE_BYTES: usize = 1_048_576;
const EMBEDDINGS_URL: &str = "https://api.voyageai.com/v1/embeddings";
const RERANK_URL: &str = "https://api.voyageai.com/v1/rerank";

#[derive(Deserialize)]
struct IndexedEmbedding {
    index: usize,
    embedding: Vec<f32>,
}

#[derive(Deserialize)]
struct EmbeddingResponse {
    data: Vec<IndexedEmbedding>,
}

fn decode_embedding(bytes: &[u8]) -> Result<Vec<f32>> {
    let mut response: EmbeddingResponse = serde_json::from_slice(bytes)
        .map_err(|_| anyhow::anyhow!("Voyage invalid embedding response"))?;
    ensure!(
        response.data.len() == 1 && response.data[0].index == 0,
        "Voyage embedding must match exactly one query"
    );
    let vector = response.data.remove(0).embedding;
    ensure!(
        vector.len() == VECTOR_DIMENSION && vector.iter().all(|value| value.is_finite()),
        "Voyage invalid embedding dimension or component"
    );
    Ok(vector)
}

fn decode_rerank(bytes: &[u8], count: usize, top_k: usize) -> Result<Vec<super::VoyageRerankEntry>> {
    let response: VoyageRerankResponse = serde_json::from_slice(bytes)
        .map_err(|_| anyhow::anyhow!("Voyage invalid rerank response"))?;
    let mut indexes = BTreeSet::new();
    ensure!(
        response.data.len() == top_k
            && response.data.iter().all(|entry| {
                entry.index < count
                    && indexes.insert(entry.index)
                    && (0.0..=1.0).contains(&entry.relevance_score)
            })
            && response
                .data
                .windows(2)
                .all(|pair| pair[0].relevance_score >= pair[1].relevance_score),
        "Voyage rerank result differs from the requested top-k or ranking"
    );
    Ok(response.data)
}

/// Explicit provider configuration, never supplied by an operation artifact.
/// Unlike the legacy client, this path never retries a provider request.
pub struct SingleRequestVoyage<'a> {
    api_key: &'a str,
    embedding_model: &'a str,
    rerank_model: &'a str,
}

impl<'a> SingleRequestVoyage<'a> {
    pub fn new(api_key: &'a str, embedding_model: &'a str, rerank_model: &'a str) -> Result<Self> {
        ensure!(
            !api_key.is_empty()
                && api_key.len() <= 8192
                && !api_key.chars().any(|c| c.is_control() || c.is_whitespace())
                && [embedding_model, rerank_model].iter().all(|model| {
                    !model.is_empty()
                        && model.len() <= 128
                        && !model.chars().any(|c| c.is_control() || c.is_whitespace())
                }),
            "Voyage invalid owner configuration"
        );
        Ok(Self {
            api_key,
            embedding_model,
            rerank_model,
        })
    }

    pub async fn embed_query(&self, query: &str) -> Result<Vec<f32>> {
        ensure!(!query.trim().is_empty(), "Voyage empty query");
        let body = serde_json::to_vec(&VoyageRequest {
            input: &[query],
            model: self.embedding_model,
            input_type: Some("query"),
            output_dimension: Some(VECTOR_DIMENSION as u32),
            output_dtype: None,
            truncation: Some(false),
        })?;
        let response = SingleJsonPost::prepare_bearer(
            EMBEDDINGS_URL,
            self.api_key,
            body,
            MAX_RESPONSE_BYTES,
            Duration::from_secs(30),
        )?
        .execute()
        .await?;
        decode_embedding(&response)
    }

    pub async fn rerank(
        &self,
        query: &str,
        documents: &[&str],
        top_k: usize,
    ) -> Result<Vec<super::VoyageRerankEntry>> {
        ensure!(
            !query.trim().is_empty()
                && (1..=documents.len()).contains(&top_k)
                && documents.iter().all(|doc| !doc.trim().is_empty()),
            "Voyage invalid rerank input"
        );
        let body = serde_json::to_vec(&VoyageRerankRequest {
            query,
            documents,
            model: self.rerank_model,
            top_k: Some(top_k),
            return_documents: false,
            truncation: Some(false),
        })?;
        let response = SingleJsonPost::prepare_bearer(
            RERANK_URL,
            self.api_key,
            body,
            MAX_RESPONSE_BYTES,
            Duration::from_secs(30),
        )?
        .execute()
        .await?;
        decode_rerank(&response, documents.len(), top_k)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_embedding_index_count_and_dimension() {
        let response = |index, dim| {
            serde_json::to_vec(&serde_json::json!({
                "data": [{"index": index, "embedding": vec![0.1_f32; dim]}]
            }))
            .unwrap()
        };
        assert_eq!(
            decode_embedding(&response(0, VECTOR_DIMENSION))
                .unwrap()
                .len(),
            VECTOR_DIMENSION
        );
        assert!(decode_embedding(&response(1, VECTOR_DIMENSION)).is_err());
        assert!(decode_embedding(&response(0, 3)).is_err());
        assert!(decode_embedding(br#"{"data":[]}"#).is_err());
    }

    #[test]
    fn rerank_rejects_missing_duplicate_foreign_and_unordered_results() {
        let response = |pairs: &[(usize, f32)]| {
            let data = pairs
                .iter()
                .map(|(index, score)| {
                    serde_json::json!({"index": index, "relevance_score": score})
                })
                .collect::<Vec<_>>();
            serde_json::to_vec(&serde_json::json!({"data": data})).unwrap()
        };
        assert!(decode_rerank(&response(&[(2, 0.9), (0, 0.7)]), 3, 2).is_ok());
        for invalid in [
            vec![(2, 0.9)],
            vec![(2, 0.9), (2, 0.7)],
            vec![(3, 0.9), (0, 0.7)],
            vec![(2, 0.7), (0, 0.9)],
            vec![(2, 1.1), (0, 0.7)],
        ] {
            assert!(decode_rerank(&response(&invalid), 3, 2).is_err());
        }
    }
}
