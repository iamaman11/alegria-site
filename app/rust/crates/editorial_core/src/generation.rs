//! Provider-neutral preparation and cost accounting for native ED-02.
//! This is not a network client, a trusted price source or admission authority.
use contracts::generated::alegria::temporal::v1::{
    EditorialBrief, EditorialDraftGenerateInputPayload, LinkRecommendationState, LlmDraftRequest,
    SectionTemplateBinding, SeoVerifiedFactSupportState,
};
use operation_protocol::{owner_content_hash, RunScope};
use serde::{Deserialize, Serialize};

use crate::editorial_effect_contracts::{
    validate_generation_parameters, EditorialEffectFailureV1 as Failure, EditorialProviderV1,
    GenerateEditorialDraftInputV1,
};
use crate::editorial_renderer::candidate_from_typed_provider_response;
use crate::editorial_wire::native_draft_from_candidate;
use crate::operation_owner_schema_json::{
    decode_native_editorial_response, encode_editorial_draft_result, prompt_from_input,
};

/// The only canonical generation payload. No implicit provider/model or
/// fabricated Truth snapshot. Admission must bind the actual snapshot.
pub struct PreparedEditorialGeneration {
    input: GenerateEditorialDraftInputV1,
    payload: EditorialDraftGenerateInputPayload,
    prompt: String,
}

impl PreparedEditorialGeneration {
    pub fn input(&self) -> &GenerateEditorialDraftInputV1 {
        &self.input
    }

    pub fn prompt(&self) -> &str {
        &self.prompt
    }

    pub fn prompt_hash(&self) -> String {
        owner_content_hash(self.prompt.as_bytes())
    }

    pub fn prepare(input: GenerateEditorialDraftInputV1, scope: &RunScope) -> Result<Self, Failure> {
        validate_generation_parameters(&input, scope)?;
        let brief = &input.assembly.brief;
        let provider = input.provider.provider_key();
        let payload = EditorialDraftGenerateInputPayload {
            run_id: scope.run_id.clone(),
            provider_policy: provider.into(),
            request: Some(LlmDraftRequest {
                // A request ID is scoped to the exact tenant and run.
                request_key: primitives::hash::artifact_key(
                    "editorial_generation",
                    &[&scope.tenant_id, &scope.run_id, &input.request_id],
                ),
                run_id: scope.run_id.clone(),
                output_contract: "llm_draft_candidate@2".into(),
                provider_policy: provider.into(),
                prompt_version: "seo_editorial_prompt@2".into(),
                editorial_brief: Some(EditorialBrief {
                    page_node_key: brief.page_node_key.clone(),
                    locale_code: brief.locale.clone(),
                    target_audience: brief.target_audience.clone(),
                    expertise_goal: brief.expertise_goal.clone(),
                    truth_snapshot_ref: input.truth_snapshot_ref.clone(),
                    section_templates: brief.sections.iter().map(|section| SectionTemplateBinding {
                        section_role: section.role.clone(),
                        heading: section.heading.clone(),
                        required: section.required
                            || (section.role == "related_pages" && !brief.required_link_targets.is_empty()),
                        ..Default::default()
                    }).collect(),
                    verified_support: input.assembly.candidate_support.iter().map(|support| SeoVerifiedFactSupportState {
                        support_ref: support.support_ref.clone(),
                        role_type: support.role_type.clone(),
                        freshness_class: support.freshness_class.clone(),
                        fragment_text: support.fragment_text.clone(),
                        source_url: support.source_url.clone(),
                        ..Default::default()
                    }).collect(),
                    required_links: brief.required_link_targets.iter().map(|target| LinkRecommendationState {
                        target_page_key: target.clone(),
                        source_page_key: brief.page_node_key.clone(),
                        required_flag: true,
                        ..Default::default()
                    }).collect(),
                    ..Default::default()
                }),
            }),
        };
        let prompt = prompt_from_input(&payload).map_err(|_| Failure::InvalidAssembly)?;
        if prompt.is_empty() || prompt.len() > operation_protocol::DAG_MAX_INPUT_BYTES {
            return Err(Failure::InvalidRequest);
        }
        Ok(Self { input, payload, prompt })
    }

    /// Render only the strict response of the selected provider/model.
    /// No fallback generation, no automatic retry, no proof of authenticity.
    pub fn render_response(&self, bytes: &[u8]) -> Result<(Vec<u8>, String), Failure> {
        let response = decode_native_editorial_response(bytes)?;
        let provider = self.input.provider.provider_key();
        let model = &self.input.model;
        let candidate = candidate_from_typed_provider_response(&self.payload, provider, model, &response)
            .map_err(|_| Failure::InvalidDraft)?;
        let draft = native_draft_from_candidate(&self.payload, &candidate, provider, model)?;
        encode_editorial_draft_result(&draft)
    }
}

/// Independently supplied, operator-configured worst-case billing envelope.
/// The caller cannot select its own prices or token count. The transport
/// must enforce the same model, prompt, request envelope and output cap.
/// A provider that cannot bound billable tokens is not eligible for paid
/// execution. These calculations alone authorize no call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditorialBillingQuoteV1 {
    pub provider: EditorialProviderV1,
    pub model: String,
    pub prompt_hash: String,
    pub max_billable_input_tokens: u64,
    pub max_billable_output_tokens: u32,
    pub input_usd_micros_per_million_tokens: u64,
    pub output_usd_micros_per_million_tokens: u64,
    pub fixed_charge_usd_micros: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditorialUsageV1 {
    pub billable_input_tokens: u64,
    pub billable_output_tokens: u32,
}

fn rounded_charge(tokens: u64, rate: u64) -> Result<u64, Failure> {
    let micros = u128::from(tokens) * u128::from(rate);
    let rounded = micros.div_ceil(1_000_000);
    u64::try_from(rounded).map_err(|_| Failure::InvalidBudget)
}

impl EditorialBillingQuoteV1 {
    fn cost(&self, usage: EditorialUsageV1) -> Result<u64, Failure> {
        rounded_charge(usage.billable_input_tokens, self.input_usd_micros_per_million_tokens)?
            .checked_add(rounded_charge(u64::from(usage.billable_output_tokens),
                self.output_usd_micros_per_million_tokens)?)
            .and_then(|total| total.checked_add(self.fixed_charge_usd_micros))
            .ok_or(Failure::InvalidBudget)
    }

    pub fn maximum_cost(&self, prepared: &PreparedEditorialGeneration) -> Result<u64, Failure> {
        let input = prepared.input();
        if self.provider != input.provider
            || self.model != input.model
            || self.prompt_hash != prepared.prompt_hash()
            || self.max_billable_input_tokens == 0
            || self.max_billable_output_tokens != input.max_output_tokens
        {
            return Err(Failure::InvalidBudget);
        }
        let maximum = self.cost(EditorialUsageV1 {
            billable_input_tokens: self.max_billable_input_tokens,
            billable_output_tokens: self.max_billable_output_tokens,
        })?;
        if maximum > input.max_cost_usd_micros {
            return Err(Failure::InvalidBudget);
        }
        Ok(maximum)
    }

    /// Reconcile authoritative provider usage after the single call. A
    /// missing/mismatched report must never be treated as zero charge.
    pub fn reconcile(&self, prepared: &PreparedEditorialGeneration, usage: EditorialUsageV1)
        -> Result<u64, Failure>
    {
        let maximum = self.maximum_cost(prepared)?;
        if usage.billable_input_tokens == 0
            || usage.billable_input_tokens > self.max_billable_input_tokens
            || usage.billable_output_tokens > self.max_billable_output_tokens
        {
            return Err(Failure::OutcomeUnknown);
        }
        let cost = self.cost(usage)?;
        if cost > maximum {
            return Err(Failure::OutcomeUnknown);
        }
        Ok(cost)
    }
}
