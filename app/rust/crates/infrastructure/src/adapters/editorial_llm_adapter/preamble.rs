use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use super::vertex_gemini_runtime;
use contracts::generated::alegria::temporal::v1::{
    EditorialDraftGenerateInputPayload, EditorialDraftGenerateOutputPayload, LlmDraftCandidate,
    LlmDraftRequest,
};
use primitives::errors::DomainError;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE};
use seo_steps::editorial_wire::block_plan as planned_content_blocks;
use seo_steps::page_wire::supports_for_role;
use seo_domain::editorial::factual_role;
use serde_json::{json, Value};

type ClientFuture<'a> =
    Pin<Box<dyn Future<Output = Result<LlmDraftCandidate, DomainError>> + Send + 'a>>;

const OPENAI_CHAT_COMPLETIONS_URL: &str = "https://api.openai.com/v1/chat/completions";
const ANTHROPIC_MESSAGES_URL: &str = "https://api.anthropic.com/v1/messages";
const GEMINI_GENERATE_URL_PREFIX: &str = "https://generativelanguage.googleapis.com/v1beta/models/";
const DEFAULT_TIMEOUT_SECS: u64 = 45;
const DEFAULT_MAX_RETRIES: usize = 2;

pub trait EditorialLlmClient {
    fn provider_key(&self) -> &'static str;
    fn model_key(&self) -> String;
    fn is_configured(&self) -> bool;
    fn generate<'a>(&'a self, input: &'a EditorialDraftGenerateInputPayload) -> ClientFuture<'a>;
}

pub struct OpenAiEditorialClient;
pub struct AnthropicEditorialClient;
pub struct VertexGeminiEditorialClient;
pub struct GeminiEditorialClient;
pub struct LocalCompatibleEditorialClient;
pub struct DeterministicEditorialClient;

pub use seo_steps::editorial_renderer::{
    render_native_manual_draft, EditorialMetadata, GeneratedEditorialClaim, TypedEditorialResponse,
};
pub(super) use seo_steps::editorial_renderer::candidate_from_typed_manual_response;
use seo_steps::editorial_renderer::{
    build_deterministic_candidate, overlay_typed_claims, validated_metadata_field, GeneratedSections,
};
