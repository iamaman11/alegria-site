use anyhow::{Context, Result};
use reqwest::Client;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;

use http_client::new_default_client;

pub mod multimodal;
pub mod single_request;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum VoyageInputType {
    Query,
    Document,
}

impl VoyageInputType {
    fn as_str(self) -> &'static str {
        match self {
            Self::Query => "query",
            Self::Document => "document",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum VoyageOutputDtype {
    Float,
    Int8,
    Uint8,
    Binary,
    Ubinary,
}

impl VoyageOutputDtype {
    fn as_str(self) -> &'static str {
        match self {
            Self::Float => "float",
            Self::Int8 => "int8",
            Self::Uint8 => "uint8",
            Self::Binary => "binary",
            Self::Ubinary => "ubinary",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct VoyageEmbeddingOptions {
    pub input_type: Option<VoyageInputType>,
    pub output_dimension: Option<u32>,
    pub output_dtype: Option<VoyageOutputDtype>,
    pub truncation: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct VoyageRerankOptions {
    pub top_k: Option<usize>,
    pub truncation: Option<bool>,
    pub return_documents: bool,
}

#[derive(Serialize)]
struct VoyageRequest<'a> {
    input: &'a [&'a str],
    model: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    input_type: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_dimension: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_dtype: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    truncation: Option<bool>,
}

#[derive(Serialize)]
struct VoyageContextualizedRequest<'a> {
    inputs: &'a [Vec<&'a str>],
    model: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    input_type: Option<&'a str>,
}

#[derive(Serialize)]
struct VoyageRerankRequest<'a> {
    query: &'a str,
    documents: &'a [&'a str],
    model: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    top_k: Option<usize>,
    return_documents: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    truncation: Option<bool>,
}

#[derive(Deserialize)]
struct VoyageData {
    embedding: Vec<f32>,
}

#[derive(Deserialize)]
struct VoyageResponse {
    data: Vec<VoyageData>,
}

#[derive(Deserialize)]
struct VoyageContextualizedResult {
    #[serde(default)]
    embeddings: Vec<Vec<f32>>,
    #[serde(default)]
    data: Vec<VoyageData>,
    index: usize,
}

#[derive(Deserialize)]
struct VoyageContextualizedResponse {
    #[serde(default)]
    data: Vec<VoyageContextualizedResult>,
    #[serde(default)]
    results: Vec<VoyageContextualizedResult>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct VoyageRerankEntry {
    pub index: usize,
    pub relevance_score: f32,
    #[serde(default)]
    pub document: Option<String>,
}

#[derive(Deserialize)]
struct VoyageRerankResponse {
    data: Vec<VoyageRerankEntry>,
}

pub struct VoyageClient {
    http: Client,
    api_key: String,
    model: String,
    rerank_model: String,
    base_url: String,
    limiter: Arc<Semaphore>,
}

impl VoyageClient {
    pub fn new(api_key: impl Into<String>, model: impl Into<String>) -> Self {
        let base_url = std::env::var("VOYAGE_API_BASE_URL")
            .unwrap_or_else(|_| "https://api.voyageai.com/v1".to_string());
        Self {
            http: new_default_client(30).expect("reqwest client"),
            api_key: api_key.into(),
            model: model.into(),
            rerank_model: std::env::var("VOYAGE_RERANK_MODEL")
                .unwrap_or_else(|_| "rerank-2.5".to_string()),
            base_url,
            limiter: Arc::new(Semaphore::new(5)),
        }
    }

    pub async fn embed_batch(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        self.embed_batch_with_settings(texts, &VoyageEmbeddingOptions::default())
            .await
    }

    pub async fn embed_batch_with_options(
        &self,
        texts: &[&str],
        input_type: Option<VoyageInputType>,
        output_dimension: Option<u32>,
        output_dtype: Option<VoyageOutputDtype>,
    ) -> Result<Vec<Vec<f32>>> {
        self.embed_batch_with_settings(
            texts,
            &VoyageEmbeddingOptions {
                input_type,
                output_dimension,
                output_dtype,
                truncation: None,
            },
        )
        .await
    }

    pub async fn embed_batch_with_settings(
        &self,
        texts: &[&str],
        options: &VoyageEmbeddingOptions,
    ) -> Result<Vec<Vec<f32>>> {
        if matches!(
            options.output_dtype,
            Some(VoyageOutputDtype::Int8)
                | Some(VoyageOutputDtype::Uint8)
                | Some(VoyageOutputDtype::Binary)
                | Some(VoyageOutputDtype::Ubinary)
        ) {
            anyhow::bail!(
                "non-float Voyage embeddings are not enabled in the primary quality path"
            );
        }
        let _permit = self.limiter.acquire().await?;
        let resp = self
            .post_json::<_, VoyageResponse>(
                "/embeddings",
                &VoyageRequest {
                    input: texts,
                    model: &self.model,
                    input_type: options.input_type.map(VoyageInputType::as_str),
                    output_dimension: options.output_dimension,
                    output_dtype: options.output_dtype.map(VoyageOutputDtype::as_str),
                    truncation: options.truncation,
                },
                "Voyage embeddings",
            )
            .await?;
        Ok(resp.data.into_iter().map(|d| d.embedding).collect())
    }

    pub async fn embed_all(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        self.embed_all_with_settings(texts, &VoyageEmbeddingOptions::default())
            .await
    }

    pub async fn embed_all_with_options(
        &self,
        texts: &[String],
        input_type: Option<VoyageInputType>,
        output_dimension: Option<u32>,
        output_dtype: Option<VoyageOutputDtype>,
    ) -> Result<Vec<Vec<f32>>> {
        self.embed_all_with_settings(
            texts,
            &VoyageEmbeddingOptions {
                input_type,
                output_dimension,
                output_dtype,
                truncation: None,
            },
        )
        .await
    }

    pub async fn embed_all_with_settings(
        &self,
        texts: &[String],
        options: &VoyageEmbeddingOptions,
    ) -> Result<Vec<Vec<f32>>> {
        let mut result = Vec::with_capacity(texts.len());
        for chunk in texts.chunks(128) {
            let refs: Vec<&str> = chunk.iter().map(String::as_str).collect();
            let mut batch = self.embed_batch_with_settings(&refs, options).await?;
            result.append(&mut batch);
        }
        Ok(result)
    }

    pub async fn contextualized_embed(
        &self,
        inputs: &[Vec<&str>],
        options: &VoyageEmbeddingOptions,
        model: Option<&str>,
    ) -> Result<Vec<Vec<Vec<f32>>>> {
        if matches!(
            options.output_dtype,
            Some(VoyageOutputDtype::Int8)
                | Some(VoyageOutputDtype::Uint8)
                | Some(VoyageOutputDtype::Binary)
                | Some(VoyageOutputDtype::Ubinary)
        ) {
            anyhow::bail!(
                "non-float contextualized Voyage embeddings are not enabled in the primary quality path"
            );
        }
        let _permit = self.limiter.acquire().await?;
        let resp = self
            .post_json::<_, VoyageContextualizedResponse>(
                "/contextualizedembeddings",
                &VoyageContextualizedRequest {
                    inputs,
                    model: model.unwrap_or(&self.model),
                    input_type: options.input_type.map(VoyageInputType::as_str),
                },
                "Voyage contextualized embeddings",
            )
            .await?;

        let mut results = vec![Vec::new(); inputs.len()];
        for entry in resp.results.into_iter().chain(resp.data.into_iter()) {
            if entry.index < results.len() {
                results[entry.index] = if entry.embeddings.is_empty() {
                    entry.data.into_iter().map(|item| item.embedding).collect()
                } else {
                    entry.embeddings
                };
            }
        }
        Ok(results)
    }

    pub async fn rerank(
        &self,
        query: &str,
        documents: &[&str],
        options: &VoyageRerankOptions,
        model: Option<&str>,
    ) -> Result<Vec<VoyageRerankEntry>> {
        if documents.is_empty() {
            return Ok(Vec::new());
        }
        let _permit = self.limiter.acquire().await?;
        let resp = self
            .post_json::<_, VoyageRerankResponse>(
                "/rerank",
                &VoyageRerankRequest {
                    query,
                    documents,
                    model: model.unwrap_or(&self.rerank_model),
                    top_k: options.top_k,
                    return_documents: options.return_documents,
                    truncation: options.truncation,
                },
                "Voyage rerank",
            )
            .await?;
        Ok(resp.data)
    }

    async fn post_json<B, T>(&self, path: &str, body: &B, operation: &str) -> Result<T>
    where
        B: Serialize + ?Sized,
        T: DeserializeOwned,
    {
        let url = format!("{}{}", self.base_url, path);
        let mut last_error = String::new();
        for attempt in 0..=3 {
            let response = self
                .http
                .post(&url)
                .bearer_auth(&self.api_key)
                .json(body)
                .send()
                .await;
            match response {
                Ok(response) => {
                    let status = response.status();
                    let text = response.text().await.with_context(|| {
                        format!("{operation} response body read failed from {url}")
                    })?;
                    if status.is_success() {
                        return serde_json::from_str::<T>(&text).with_context(|| {
                            format!("{operation} response parse error from {url}: {text}")
                        });
                    }
                    last_error = format!(
                        "{operation} HTTP status={} from {} body={}",
                        status, url, text
                    );
                    if !(status.as_u16() == 429 || status.is_server_error()) {
                        break;
                    }
                }
                Err(error) => {
                    last_error = format!("{operation} request error from {url}: {error:?}");
                }
            }
            if attempt < 3 {
                tokio::time::sleep(Duration::from_secs(20 * (attempt + 1))).await;
            }
        }
        anyhow::bail!("{last_error}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_type_and_dtype_serialize_lowercase() {
        let payload = serde_json::to_value(VoyageEmbeddingOptions {
            input_type: Some(VoyageInputType::Document),
            output_dimension: Some(1024),
            output_dtype: Some(VoyageOutputDtype::Float),
            truncation: Some(false),
        })
        .unwrap();
        assert_eq!(payload["input_type"], "document");
        assert_eq!(payload["output_dtype"], "float");
        assert_eq!(payload["truncation"], false);
    }
}

const VECTOR_DIMENSION: usize = 1024;

#[derive(Deserialize)]
struct IndexedEmbedding {
    index: usize,
    embedding: Vec<f32>,
}

#[derive(Deserialize)]
struct EmbeddingResponse {
    data: Vec<IndexedEmbedding>,
    model: String,
    usage: SingleRequestUsage,
}

#[derive(Deserialize)]
struct SingleRequestUsage {
    total_tokens: u64,
}

#[derive(Deserialize)]
struct SingleRerankResponse {
    data: Vec<VoyageRerankEntry>,
    model: String,
    usage: SingleRequestUsage,
}

/// Provider-reported usage; zero, missing or mismatched usage is not a receipt.
pub struct Metered<T> {
    pub value: T,
    pub total_tokens: u64,
}

fn validate_single_usage(model: &str, expected: &str, tokens: u64) -> Result<()> {
    anyhow::ensure!(
        model == expected && tokens > 0,
        "Voyage response model or usage invalid"
    );
    Ok(())
}

fn ordered_embeddings(
    data: Vec<IndexedEmbedding>,
    count: usize,
    dimension: usize,
) -> Result<Vec<Vec<f32>>> {
    anyhow::ensure!(data.len() == count, "Voyage embedding count differs");
    let mut ordered = vec![None; count];
    for item in data {
        anyhow::ensure!(
            item.index < count
                && ordered[item.index].is_none()
                && item.embedding.len() == dimension
                && item.embedding.iter().all(|value| value.is_finite()),
            "Voyage invalid embedding index, dimension or component"
        );
        ordered[item.index] = Some(item.embedding);
    }
    ordered
        .into_iter()
        .map(|vector| vector.context("Voyage missing embedding"))
        .collect()
}

fn decode_metered_embeddings(
    bytes: &[u8],
    model: &str,
    count: usize,
    dimension: usize,
) -> Result<Metered<Vec<Vec<f32>>>> {
    let response: EmbeddingResponse = serde_json::from_slice(bytes)
        .map_err(|_| anyhow::anyhow!("Voyage invalid embedding response"))?;
    validate_single_usage(&response.model, model, response.usage.total_tokens)?;
    Ok(Metered {
        value: ordered_embeddings(response.data, count, dimension)?,
        total_tokens: response.usage.total_tokens,
    })
}

fn decode_single_embedding(bytes: &[u8], model: &str) -> Result<Metered<Vec<f32>>> {
    let mut batch = decode_metered_embeddings(bytes, model, 1, VECTOR_DIMENSION)?;
    Ok(Metered {
        value: batch.value.remove(0),
        total_tokens: batch.total_tokens,
    })
}

#[derive(Deserialize)]
struct IndexedContextualDocument {
    index: usize,
    data: Vec<IndexedEmbedding>,
}

#[derive(Deserialize)]
struct MeteredContextualResponse {
    data: Vec<IndexedContextualDocument>,
    model: String,
    usage: SingleRequestUsage,
}

fn decode_metered_contextual_embeddings(
    bytes: &[u8],
    model: &str,
    chunk_counts: &[usize],
    dimension: usize,
) -> Result<Metered<Vec<Vec<Vec<f32>>>>> {
    let response: MeteredContextualResponse = serde_json::from_slice(bytes)
        .map_err(|_| anyhow::anyhow!("Voyage invalid contextual embedding response"))?;
    validate_single_usage(&response.model, model, response.usage.total_tokens)?;
    anyhow::ensure!(
        response.data.len() == chunk_counts.len(),
        "Voyage contextual document count differs"
    );
    let mut ordered = vec![None; chunk_counts.len()];
    for document in response.data {
        anyhow::ensure!(
            document.index < ordered.len() && ordered[document.index].is_none(),
            "Voyage contextual document index invalid"
        );
        ordered[document.index] = Some(ordered_embeddings(
            document.data,
            chunk_counts[document.index],
            dimension,
        )?);
    }
    Ok(Metered {
        value: ordered
            .into_iter()
            .map(|document| document.context("Voyage missing contextual document"))
            .collect::<Result<_>>()?,
        total_tokens: response.usage.total_tokens,
    })
}

fn decode_single_rerank(
    bytes: &[u8],
    count: usize,
    top_k: usize,
    model: &str,
) -> Result<Metered<Vec<VoyageRerankEntry>>> {
    let response: SingleRerankResponse = serde_json::from_slice(bytes)
        .map_err(|_| anyhow::anyhow!("Voyage invalid rerank response"))?;
    validate_single_usage(&response.model, model, response.usage.total_tokens)?;
    let mut indexes = std::collections::BTreeSet::new();
    anyhow::ensure!(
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
    Ok(Metered {
        value: response.data,
        total_tokens: response.usage.total_tokens,
    })
}

#[cfg(test)]
mod single_request_wire_tests {
    use super::*;

    #[test]
    fn exact_embedding_index_count_and_dimension() {
        let response = |index, dim| {
            serde_json::to_vec(&serde_json::json!({
                "data": [{"index": index, "embedding": vec![0.1_f32; dim]}],
                "model": "voyage-4-large",
                "usage": {"total_tokens": 9}
            }))
            .unwrap()
        };
        assert_eq!(
            decode_single_embedding(&response(0, VECTOR_DIMENSION), "voyage-4-large")
                .unwrap()
                .value
                .len(),
            VECTOR_DIMENSION
        );
        assert!(decode_single_embedding(&response(1, VECTOR_DIMENSION), "voyage-4-large").is_err());
        assert!(decode_single_embedding(&response(0, 3), "voyage-4-large").is_err());
        assert!(decode_single_embedding(br#"{"data":[]}"#, "voyage-4-large").is_err());
        assert!(decode_single_embedding(&response(0, VECTOR_DIMENSION), "other").is_err());
        assert!(validate_single_usage("voyage-4-large", "voyage-4-large", 0).is_err());
    }

    #[test]
    fn metered_batch_preserves_input_identity_and_rejects_duplicates() {
        let response = |indices: &[usize]| {
            serde_json::to_vec(&serde_json::json!({
                "data": indices.iter().map(|index| serde_json::json!({
                    "index": index,
                    "embedding": vec![*index as f32; 256]
                })).collect::<Vec<_>>(),
                "model": "voyage-4-large",
                "usage": {"total_tokens": 12}
            }))
            .unwrap()
        };
        let result =
            decode_metered_embeddings(&response(&[1, 0]), "voyage-4-large", 2, 256).unwrap();
        assert_eq!(result.total_tokens, 12);
        assert_eq!(result.value, vec![vec![0.0; 256], vec![1.0; 256]]);
        for invalid in [vec![0], vec![0, 0], vec![0, 2]] {
            assert!(
                decode_metered_embeddings(&response(&invalid), "voyage-4-large", 2, 256).is_err()
            );
        }
    }

    #[test]
    fn metered_contextual_response_checks_both_identity_levels() {
        let document = |index, chunks: &[usize]| {
            serde_json::json!({
                "index": index,
                "data": chunks.iter().map(|chunk| serde_json::json!({
                    "index": chunk,
                    "embedding": vec![*chunk as f32; 256]
                })).collect::<Vec<_>>()
            })
        };
        let response = |data: Vec<serde_json::Value>| {
            serde_json::to_vec(&serde_json::json!({
                "data": data,
                "model": "voyage-context-4",
                "usage": {"total_tokens": 20}
            }))
            .unwrap()
        };
        let valid = response(vec![document(1, &[0]), document(0, &[1, 0])]);
        let result =
            decode_metered_contextual_embeddings(&valid, "voyage-context-4", &[2, 1], 256).unwrap();
        assert_eq!(result.total_tokens, 20);
        assert_eq!(result.value[0], vec![vec![0.0; 256], vec![1.0; 256]]);
        assert_eq!(result.value[1], vec![vec![0.0; 256]]);
        assert!(
            decode_metered_contextual_embeddings(&valid, "voyage-context-3", &[2, 1], 256).is_err()
        );
        for invalid in [
            vec![document(0, &[0, 1])],
            vec![document(0, &[0, 1]), document(0, &[0])],
            vec![document(0, &[0, 0]), document(1, &[0])],
            vec![document(0, &[0, 2]), document(1, &[0])],
        ] {
            assert!(decode_metered_contextual_embeddings(
                &response(invalid),
                "voyage-context-4",
                &[2, 1],
                256
            )
            .is_err());
        }
    }

    #[test]
    fn rerank_rejects_missing_duplicate_foreign_and_unordered_results() {
        let response = |pairs: &[(usize, f32)]| {
            let data = pairs
                .iter()
                .map(|(index, score)| serde_json::json!({"index": index, "relevance_score": score}))
                .collect::<Vec<_>>();
            serde_json::to_vec(&serde_json::json!({
                "data": data,
                "model": "rerank-2.5",
                "usage": {"total_tokens": 18}
            }))
            .unwrap()
        };
        let valid = response(&[(2, 0.9), (0, 0.7)]);
        let metered = decode_single_rerank(&valid, 3, 2, "rerank-2.5").unwrap();
        assert_eq!(metered.total_tokens, 18);
        assert!(decode_single_rerank(&valid, 3, 2, "other").is_err());
        for invalid in [
            vec![(2, 0.9)],
            vec![(2, 0.9), (2, 0.7)],
            vec![(3, 0.9), (0, 0.7)],
            vec![(2, 0.7), (0, 0.9)],
            vec![(2, 1.1), (0, 0.7)],
        ] {
            assert!(decode_single_rerank(&response(&invalid), 3, 2, "rerank-2.5").is_err());
        }
    }
}

#[derive(Deserialize)]
struct MultimodalResponse {
    data: Vec<IndexedEmbedding>,
    model: String,
    usage: multimodal::MultimodalUsage,
}

fn decode_multimodal_response(
    bytes: &[u8],
    count: usize,
) -> Result<(String, Vec<Vec<f32>>, multimodal::MultimodalUsage)> {
    let response: MultimodalResponse = serde_json::from_slice(bytes)
        .map_err(|_| anyhow::anyhow!("Voyage invalid multimodal response"))?;
    Ok((
        response.model,
        ordered_embeddings(response.data, count, multimodal::DIMENSION)?,
        response.usage,
    ))
}

#[cfg(test)]
mod multimodal_wire_tests {
    use super::multimodal::*;
    use super::VoyageInputType;
    use serde_json::json;

    #[test]
    fn exact_ordered_media_wire_without_truncation_or_remote_urls() {
        let content = [
            MultimodalPart::Text { text: "oak table" },
            MultimodalPart::ImageBase64 {
                image_base64: "data:image/png;base64,YQ==",
            },
            MultimodalPart::VideoBase64 {
                video_base64: "data:video/mp4;base64,Yg==",
            },
        ];
        let inputs = [MultimodalInput { content: &content }];
        let body = prepare_body(MODEL, &inputs, Some(VoyageInputType::Document)).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            value,
            json!({
                "inputs":[{"content":[
                    {"type":"text","text":"oak table"},
                    {"type":"image_base64","image_base64":"data:image/png;base64,YQ=="},
                    {"type":"video_base64","video_base64":"data:video/mp4;base64,Yg=="}
                ]}],
                "model":MODEL,
                "input_type":"document",
                "truncation":false
            })
        );
        assert!(prepare_body("voyage-4", &inputs, None).is_err());
        assert!(prepare_body(MODEL, &[], None).is_err());
        for invalid in [
            "https://example.com/image.png",
            "data:image/svg+xml;base64,YQ==",
            "data:image/png;base64,!!!!",
            "data:image/png;base64,YQ=",
        ] {
            let content = [MultimodalPart::ImageBase64 {
                image_base64: invalid,
            }];
            assert!(prepare_body(MODEL, &[MultimodalInput { content: &content }], None).is_err());
        }
    }

    #[test]
    fn preserves_provider_pixel_counters_and_checks_every_vector() {
        let text = [MultimodalPart::Text { text: "table" }];
        let image = [MultimodalPart::ImageBase64 {
            image_base64: "data:image/jpeg;base64,YQ==",
        }];
        let video = [MultimodalPart::VideoBase64 {
            video_base64: "data:video/mp4;base64,YQ==",
        }];
        let inputs = [
            MultimodalInput { content: &text },
            MultimodalInput { content: &image },
            MultimodalInput { content: &video },
        ];
        let response = |indices: &[usize], dimension, pixels| {
            serde_json::to_vec(&json!({
                "model":MODEL,
                "data":indices.iter().map(|&index| json!({
                    "index":index,"embedding":vec![index as f32;dimension]
                })).collect::<Vec<_>>(),
                "usage":{"text_tokens":5,"image_pixels":560,
                    "video_pixels":pixels,"total_tokens":8}
            }))
            .unwrap()
        };
        let report = decode_response(&response(&[2, 0, 1], DIMENSION, 2240), &inputs).unwrap();
        assert_eq!(report.vectors[2], vec![2.0; DIMENSION]);
        assert_eq!(report.usage.text_tokens, 5);
        assert_eq!(report.usage.image_pixels, 560);
        assert_eq!(report.usage.video_pixels, 2240);
        assert!(decode_response(&response(&[0, 0, 2], DIMENSION, 2240), &inputs).is_err());
        assert!(decode_response(&response(&[0, 1, 2], 256, 2240), &inputs).is_err());
        assert!(decode_response(&response(&[0, 1, 2], DIMENSION, 0), &inputs).is_err());
    }
}
