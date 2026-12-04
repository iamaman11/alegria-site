//! Single-send Voyage transport for admitted effect owners. The caller
//! must reserve durable provider authority before consuming a request.
use super::{
    decode_single_embedding, decode_single_rerank, Metered, VoyageRequest, VoyageRerankEntry,
    VoyageRerankRequest, VECTOR_DIMENSION,
};
use anyhow::{ensure, Result};
use http_client::SingleJsonPost;
use std::time::Duration;

const MAX_RESPONSE_BYTES: usize = 1_048_576;
const EMBEDDINGS_URL: &str = "https://api.voyageai.com/v1/embeddings";
const RERANK_URL: &str = "https://api.voyageai.com/v1/rerank";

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

    pub async fn embed_query(&self, query: &str) -> Result<Metered<Vec<f32>>> {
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
        decode_single_embedding(&response, self.embedding_model)
    }

    pub async fn rerank(
        &self,
        query: &str,
        documents: &[&str],
        top_k: usize,
    ) -> Result<Metered<Vec<VoyageRerankEntry>>> {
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
        decode_single_rerank(&response, documents.len(), top_k, self.rerank_model)
    }
}
