//! Provider-independent validation and exact identity of multimodal inputs.
//! A media address is a claim until the authorized media reader verifies
//! the physical bytes. No HTTP, filesystem, database or Start authority.
use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::knowledge_model::KnowledgeScopeV1;
use crate::vector_embedding_contract::{
    embedding_result_point_id, embedding_result_sha256, EmbeddingDimensionV1, EmbeddingFailureV1,
    EmbeddingModeV1, MAX_EMBEDDING_ITEMS, MAX_EMBEDDING_TEXT_BYTES,
};

use EmbeddingFailureV1 as Failure;

pub const MAX_MULTIMODAL_MEDIA_BYTES: u64 = 20_000_000;
pub const MAX_MULTIMODAL_PARTS: usize = 128;
// Decoded bytes plus text; leave room for base64 expansion and JSON wire.
pub const MAX_MULTIMODAL_BATCH_MEDIA_BYTES: u64 = 20_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum MultimodalModelV1 {
    #[serde(rename = "voyage-multimodal-3.5")]
    VoyageMultimodal35,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MultimodalProfileV1 {
    pub model: MultimodalModelV1,
    pub dimension: EmbeddingDimensionV1,
    pub mode: EmbeddingModeV1,
}

impl MultimodalProfileV1 {
    pub fn valid(self) -> bool {
        self.dimension == EmbeddingDimensionV1::D1024
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MultimodalMediaFormatV1 {
    Png,
    Jpeg,
    Webp,
    Gif,
    Mp4,
}

/// Exact content address in the authenticated scope's materialized-media
/// namespace. The media owner derives its private path; no URL or path here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MultimodalMediaRefV1 {
    pub content_hash: String,
    pub byte_length: u64,
    pub format: MultimodalMediaFormatV1,
}

fn digest_valid(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl MultimodalMediaRefV1 {
    pub fn valid(&self) -> bool {
        digest_valid(&self.content_hash)
            && (1..=MAX_MULTIMODAL_MEDIA_BYTES).contains(&self.byte_length)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MultimodalContentV1 {
    Text { text: String },
    Media { asset: MultimodalMediaRefV1 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MultimodalItemV1 {
    pub key: String,
    pub content: Vec<MultimodalContentV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MultimodalRequestV1 {
    pub scope: KnowledgeScopeV1,
    pub profile: MultimodalProfileV1,
    pub items: Vec<MultimodalItemV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MultimodalPartIdentityV1 {
    Text { text_hash: String },
    Media { asset: MultimodalMediaRefV1 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MultimodalIdentityV1 {
    pub key: String,
    pub parts: Vec<MultimodalPartIdentityV1>,
}

impl MultimodalRequestV1 {
    pub fn identities(&self, tenant: &str) -> Result<Vec<MultimodalIdentityV1>, Failure> {
        if !self.scope.valid_for(tenant) {
            return Err(Failure::InvalidScope);
        }
        if !self.profile.valid() {
            return Err(Failure::InvalidProfile);
        }
        if self.items.is_empty() || self.items.len() > MAX_EMBEDDING_ITEMS {
            return Err(Failure::InvalidCorpus);
        }
        let mut keys = BTreeSet::new();
        let mut parts = 0usize;
        let mut text_bytes = 0usize;
        let mut media_bytes = 0u64;
        let mut identities = Vec::with_capacity(self.items.len());
        for item in &self.items {
            if item.key.is_empty()
                || item.key.len() > 128
                || item.key.trim() != item.key
                || item.key.chars().any(char::is_control)
                || !keys.insert(&item.key)
                || item.content.is_empty()
            {
                return Err(Failure::InvalidCorpus);
            }
            parts = parts
                .checked_add(item.content.len())
                .ok_or(Failure::BudgetExceeded)?;
            if parts > MAX_MULTIMODAL_PARTS {
                return Err(Failure::BudgetExceeded);
            }
            let mut identity = MultimodalIdentityV1 {
                key: item.key.clone(),
                parts: Vec::with_capacity(item.content.len()),
            };
            for part in &item.content {
                let part = match part {
                    MultimodalContentV1::Text { text } => {
                        if text.trim().is_empty() || text.contains('\0') {
                            return Err(Failure::InvalidCorpus);
                        }
                        text_bytes = text_bytes
                            .checked_add(text.len())
                            .ok_or(Failure::BudgetExceeded)?;
                        MultimodalPartIdentityV1::Text {
                            text_hash: blake3::hash(text.as_bytes()).to_hex().to_string(),
                        }
                    }
                    MultimodalContentV1::Media { asset } => {
                        if !asset.valid() {
                            return Err(Failure::InvalidCorpus);
                        }
                        // Repeated assets are charged for each occurrence,
                        // even if the resolver can reuse the same local bytes.
                        media_bytes = media_bytes
                            .checked_add(asset.byte_length)
                            .ok_or(Failure::BudgetExceeded)?;
                        MultimodalPartIdentityV1::Media {
                            asset: asset.clone(),
                        }
                    }
                };
                if text_bytes > MAX_EMBEDDING_TEXT_BYTES
                    || media_bytes > MAX_MULTIMODAL_BATCH_MEDIA_BYTES
                {
                    return Err(Failure::BudgetExceeded);
                }
                identity.parts.push(part);
            }
            identities.push(identity);
        }
        Ok(identities)
    }

    pub fn request_digest(&self, tenant: &str) -> Result<String, Failure> {
        self.identities(tenant)?;
        let bytes = serde_json::to_vec(self).map_err(|_| Failure::InvalidCorpus)?;
        if bytes.len() > operation_protocol::DAG_MAX_INPUT_BYTES / 2 {
            return Err(Failure::BudgetExceeded);
        }
        Ok(embedding_result_sha256(&bytes))
    }
}

/// Provider counters, not a local estimate of the invoice. The trusted
/// tariff and reservation are independently checked by the paid owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MultimodalUsageV1 {
    pub text_tokens: u64,
    pub image_pixels: u64,
    pub video_pixels: u64,
    pub total_tokens: u64,
}

impl MultimodalUsageV1 {
    pub fn validate_for(&self, request: &MultimodalRequestV1) -> Result<(), Failure> {
        let mut text = false;
        let mut image = false;
        let mut video = false;
        for part in request.items.iter().flat_map(|item| &item.content) {
            match part {
                MultimodalContentV1::Text { .. } => text = true,
                MultimodalContentV1::Media { asset } => {
                    if asset.format == MultimodalMediaFormatV1::Mp4 {
                        video = true;
                    } else {
                        image = true;
                    }
                }
            }
        }
        if !(1..=320_000).contains(&self.total_tokens)
            || self.text_tokens > self.total_tokens
            || (self.text_tokens > 0) != text
            || (self.image_pixels > 0) != image
            || (self.video_pixels > 0) != video
        {
            return Err(Failure::ReceiptInvalid);
        }
        Ok(())
    }
}

/// The vector reference never carries media bytes or vector coordinates.
/// It identifies exact ordered contents and the original physical dispatch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MultimodalReferenceV1 {
    pub scope: KnowledgeScopeV1,
    pub profile: MultimodalProfileV1,
    pub origin: String,
    pub request_sha256: String,
    pub result_sha256: String,
    pub items: Vec<MultimodalIdentityV1>,
    pub usage: MultimodalUsageV1,
}

impl MultimodalReferenceV1 {
    pub fn from_result(
        request: &MultimodalRequestV1,
        origin: &str,
        vectors: &[Vec<f32>],
        usage: MultimodalUsageV1,
        tenant: &str,
    ) -> Result<Self, Failure> {
        let items = request.identities(tenant)?;
        usage.validate_for(request)?;
        if !digest_valid(origin)
            || vectors.len() != items.len()
            || vectors.iter().any(|vector| {
                vector.len() != request.profile.dimension.size()
                    || !vector.iter().all(|value| value.is_finite())
                    || !vector.iter().any(|value| *value != 0.0)
            })
        {
            return Err(Failure::ReceiptInvalid);
        }
        let request_sha256 = request.request_digest(tenant)?;
        // Bind the multimodal profile, ordered content, dispatch and actual
        // usage to the exact vector result. Never hash it as a text embedding.
        let bytes = serde_json::to_vec(&(
            "multimodal-result-v1",
            &request.scope,
            request.profile,
            origin,
            &request_sha256,
            &items,
            usage,
            vectors,
        ))
        .map_err(|_| Failure::ReceiptInvalid)?;
        Ok(Self {
            scope: request.scope.clone(),
            profile: request.profile,
            origin: origin.into(),
            request_sha256,
            result_sha256: embedding_result_sha256(&bytes),
            items,
            usage,
        })
    }

    pub fn verify(
        &self,
        request: &MultimodalRequestV1,
        vectors: &[Vec<f32>],
        tenant: &str,
    ) -> Result<(), Failure> {
        if Self::from_result(request, &self.origin, vectors, self.usage, tenant)? != *self {
            return Err(Failure::ReceiptInvalid);
        }
        Ok(())
    }

    pub fn point_id(&self, ordinal: usize) -> Result<String, Failure> {
        if ordinal >= self.items.len() {
            return Err(Failure::ReceiptInvalid);
        }
        embedding_result_point_id(&self.origin, ordinal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> MultimodalRequestV1 {
        MultimodalRequestV1 {
            scope: KnowledgeScopeV1 {
                tenant_id: "tenant".into(),
                site_key: "catalog".into(),
                topic_key: "furniture".into(),
            },
            profile: MultimodalProfileV1 {
                model: MultimodalModelV1::VoyageMultimodal35,
                dimension: EmbeddingDimensionV1::D1024,
                mode: EmbeddingModeV1::Document,
            },
            items: vec![MultimodalItemV1 {
                key: "table".into(),
                content: vec![
                    MultimodalContentV1::Text {
                        text: "oak table".into(),
                    },
                    MultimodalContentV1::Media {
                        asset: MultimodalMediaRefV1 {
                            content_hash: "a".repeat(64),
                            byte_length: 128,
                            format: MultimodalMediaFormatV1::Png,
                        },
                    },
                ],
            }],
        }
    }

    #[test]
    fn exact_result_binds_content_order_scope_usage_and_vectors() {
        let request = request();
        let usage = MultimodalUsageV1 {
            text_tokens: 4,
            image_pixels: 560,
            video_pixels: 0,
            total_tokens: 5,
        };
        let mut vector = vec![0.0; 1024];
        vector[0] = 1.0;
        let vectors = vec![vector];
        let reference = MultimodalReferenceV1::from_result(
            &request,
            &"b".repeat(64),
            &vectors,
            usage,
            "tenant",
        )
        .unwrap();
        reference.verify(&request, &vectors, "tenant").unwrap();
        assert!(reference.point_id(0).is_ok());
        assert!(reference.point_id(1).is_err());
        let mut changed = request.clone();
        changed.items[0].content.reverse();
        assert!(reference.verify(&changed, &vectors, "tenant").is_err());
        changed = request.clone();
        changed.scope.topic_key = "other".into();
        assert!(reference.verify(&changed, &vectors, "tenant").is_err());
        assert!(reference.verify(&request, &vectors, "other").is_err());
        let mut changed = reference.clone();
        changed.usage.image_pixels += 1;
        assert!(changed.verify(&request, &vectors, "tenant").is_err());
        let mut changed_vectors = vectors;
        changed_vectors[0][0] = 0.5;
        assert!(reference
            .verify(&request, &changed_vectors, "tenant")
            .is_err());
    }

    #[test]
    fn refuses_invalid_media_identity_profile_and_repeated_media_budget() {
        let mut request = request();
        request.profile.dimension = EmbeddingDimensionV1::D256;
        assert_eq!(request.identities("tenant"), Err(Failure::InvalidProfile));
        request.profile.dimension = EmbeddingDimensionV1::D1024;
        let MultimodalContentV1::Media { asset } = &mut request.items[0].content[1] else {
            panic!("expected media");
        };
        asset.content_hash = "../outside".into();
        assert_eq!(request.identities("tenant"), Err(Failure::InvalidCorpus));
        let MultimodalContentV1::Media { asset } = &mut request.items[0].content[1] else {
            panic!("expected media");
        };
        asset.content_hash = "a".repeat(64);
        asset.byte_length = MAX_MULTIMODAL_MEDIA_BYTES;
        let repeated = request.items[0].content[1].clone();
        request.items[0].content.push(repeated);
        assert_eq!(request.identities("tenant"), Err(Failure::BudgetExceeded));
    }

    #[test]
    fn usage_must_match_the_actual_requested_modalities() {
        let request = request();
        let usage = MultimodalUsageV1 {
            text_tokens: 4,
            image_pixels: 560,
            video_pixels: 0,
            total_tokens: 5,
        };
        assert!(usage.validate_for(&request).is_ok());
        assert!(MultimodalUsageV1 {
            video_pixels: 1,
            ..usage
        }
        .validate_for(&request)
        .is_err());
        assert!(MultimodalUsageV1 {
            image_pixels: 0,
            ..usage
        }
        .validate_for(&request)
        .is_err());
    }
}
