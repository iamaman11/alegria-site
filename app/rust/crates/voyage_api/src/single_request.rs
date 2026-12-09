//! Single-send Voyage transport for admitted effect owners. The caller
//! must reserve durable provider authority before consuming a request.
use super::{
    decode_metered_contextual_embeddings, decode_metered_embeddings, decode_single_embedding,
    decode_single_rerank, Metered, VoyageInputType, VoyageRequest, VoyageRerankEntry,
    VoyageRerankRequest, VECTOR_DIMENSION,
};
use anyhow::{ensure, Result};
use http_client::SingleJsonPost;
use serde::Serialize;
use std::time::Duration;

const MAX_RESPONSE_BYTES: usize = 1_048_576;
const EMBEDDINGS_URL: &str = "https://api.voyageai.com/v1/embeddings";
const RERANK_URL: &str = "https://api.voyageai.com/v1/rerank";
const CONTEXTUAL_URL: &str = "https://api.voyageai.com/v1/contextualizedembeddings";

// Conservative per-request transport bound, not a document truncation rule.
// The effect owner must additionally reserve the actual model's token budget.
const MAX_EMBEDDING_ITEMS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmbeddingDimension {
    D256,
    D512,
    D1024,
    D2048,
}

impl EmbeddingDimension {
    pub const fn size(self) -> usize {
        match self {
            Self::D256 => 256,
            Self::D512 => 512,
            Self::D1024 => 1024,
            Self::D2048 => 2048,
        }
    }
}

#[derive(Serialize)]
struct ContextualRequest<'a> {
    inputs: &'a [Vec<&'a str>],
    model: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    input_type: Option<&'a str>,
    output_dimension: usize,
    output_dtype: &'static str,
    enable_auto_chunking: bool,
}

fn validate_batch(texts: &[&str]) -> Result<()> {
    ensure!(
        (1..=MAX_EMBEDDING_ITEMS).contains(&texts.len())
            && texts.iter().all(|text| !text.trim().is_empty()),
        "Voyage invalid embedding batch"
    );
    Ok(())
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

    /// One admitted, metered request. Preserve the caller's input order even
    /// if the provider returns embeddings in a different order.
    pub async fn embed_texts(
        &self,
        texts: &[&str],
        input_type: Option<VoyageInputType>,
        dimension: EmbeddingDimension,
    ) -> Result<Metered<Vec<Vec<f32>>>> {
        validate_batch(texts)?;
        ensure!(
            matches!(
                self.embedding_model,
                "voyage-4-large" | "voyage-4" | "voyage-4-lite" | "voyage-code-4"
            ),
            "Voyage text profile requires an active text model"
        );
        let body = serde_json::to_vec(&VoyageRequest {
            input: texts,
            model: self.embedding_model,
            input_type: input_type.map(VoyageInputType::as_str),
            output_dimension: Some(dimension.size() as u32),
            output_dtype: Some("float"),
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
        decode_metered_embeddings(
            &response,
            self.embedding_model,
            texts.len(),
            dimension.size(),
        )
    }

    /// The chunks already have stable application identities. Disable
    /// provider auto-chunking rather than silently changing those identities.
    pub async fn embed_contextual(
        &self,
        documents: &[Vec<&str>],
        input_type: Option<VoyageInputType>,
        dimension: EmbeddingDimension,
    ) -> Result<Metered<Vec<Vec<Vec<f32>>>>> {
        ensure!(
            self.embedding_model == "voyage-context-4"
                && !documents.is_empty()
                && documents.iter().all(|document| !document.is_empty())
                && (input_type != Some(VoyageInputType::Query)
                    || documents.iter().all(|document| document.len() == 1)),
            "Voyage contextual profile requires an active contextual model"
        );
        let chunk_counts: Vec<_> = documents.iter().map(Vec::len).collect();
        let texts: Vec<_> = documents.iter().flatten().copied().collect();
        validate_batch(&texts)?;
        let body = serde_json::to_vec(&ContextualRequest {
            inputs: documents,
            model: self.embedding_model,
            input_type: input_type.map(VoyageInputType::as_str),
            output_dimension: dimension.size(),
            output_dtype: "float",
            enable_auto_chunking: false,
        })?;
        let response = SingleJsonPost::prepare_bearer(
            CONTEXTUAL_URL,
            self.api_key,
            body,
            MAX_RESPONSE_BYTES,
            Duration::from_secs(30),
        )?
        .execute()
        .await?;
        decode_metered_contextual_embeddings(
            &response,
            self.embedding_model,
            &chunk_counts,
            dimension.size(),
        )
    }

    /// Transport only. A durable multimodal monetary reservation and
    /// immutable media verification must precede this single-send effect.
    pub async fn embed_multimodal(
        &self,
        inputs: &[crate::multimodal::MultimodalInput<'_>],
        input_type: Option<VoyageInputType>,
    ) -> Result<crate::multimodal::MeteredMultimodalEmbeddings> {
        use crate::multimodal::{decode_response, prepare_body, ENDPOINT};
        let body = prepare_body(self.embedding_model, inputs, input_type)?;
        let response = SingleJsonPost::prepare_bearer(
            ENDPOINT,
            self.api_key,
            body,
            MAX_RESPONSE_BYTES,
            Duration::from_secs(30),
        )?
        .execute()
        .await?;
        decode_response(&response, inputs)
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
