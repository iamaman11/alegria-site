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

    /// Build a pinned single-request OpenAI envelope. Tariff and maximum
    /// context size must come from an independent operator configuration,
    /// not from the untrusted generation DTO or the response.
    pub fn prepare_openai_chat(
        &self,
        tariff: &OpenAiEditorialTariffV1,
    ) -> Result<PreparedOpenAiEditorialRequest, Failure> {
        if self.input.provider != EditorialProviderV1::Openai
            || self.input.model != tariff.model
            || tariff.max_context_tokens == 0
            || tariff.max_context_tokens > 10_000_000
            || tariff.input_usd_micros_per_million_tokens == 0
            || tariff.output_usd_micros_per_million_tokens == 0
        {
            return Err(Failure::InvalidBudget);
        }
        let quote = EditorialBillingQuoteV1 {
            provider: self.input.provider,
            model: self.input.model.clone(),
            prompt_hash: self.prompt_hash(),
            // The independently pinned model context limit is a conservative
            // ceiling on the entire billable input, including API framing.
            // Do not infer token counts from characters or prompt bytes.
            max_billable_input_tokens: tariff.max_context_tokens,
            max_billable_output_tokens: self.input.max_output_tokens,
            input_usd_micros_per_million_tokens: tariff.input_usd_micros_per_million_tokens,
            output_usd_micros_per_million_tokens: tariff.output_usd_micros_per_million_tokens,
            fixed_charge_usd_micros: 0,
        };
        let maximum_cost = quote.maximum_cost(self)?;
        let body = crate::operation_owner_schema_json::encode_openai_editorial_request(
            self.prompt(),
            &self.input.model,
            self.input.max_output_tokens,
        )?;
        Ok(PreparedOpenAiEditorialRequest {
            quote,
            body,
            maximum_cost,
        })
    }

    pub fn prepare(
        input: GenerateEditorialDraftInputV1,
        scope: &RunScope,
    ) -> Result<Self, Failure> {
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
                    section_templates: brief
                        .sections
                        .iter()
                        .map(|section| SectionTemplateBinding {
                            section_role: section.role.clone(),
                            heading: section.heading.clone(),
                            required: section.required
                                || (section.role == "related_pages"
                                    && !brief.required_link_targets.is_empty()),
                            ..Default::default()
                        })
                        .collect(),
                    verified_support: input
                        .assembly
                        .candidate_support
                        .iter()
                        .map(|support| SeoVerifiedFactSupportState {
                            support_ref: support.support_ref.clone(),
                            role_type: support.role_type.clone(),
                            freshness_class: support.freshness_class.clone(),
                            fragment_text: support.fragment_text.clone(),
                            source_url: support.source_url.clone(),
                            ..Default::default()
                        })
                        .collect(),
                    required_links: brief
                        .required_link_targets
                        .iter()
                        .map(|target| LinkRecommendationState {
                            target_page_key: target.clone(),
                            source_page_key: brief.page_node_key.clone(),
                            required_flag: true,
                            ..Default::default()
                        })
                        .collect(),
                    ..Default::default()
                }),
            }),
        };
        let prompt = prompt_from_input(&payload).map_err(|_| Failure::InvalidAssembly)?;
        if prompt.is_empty() || prompt.len() > operation_protocol::DAG_MAX_INPUT_BYTES {
            return Err(Failure::InvalidRequest);
        }
        Ok(Self {
            input,
            payload,
            prompt,
        })
    }

    /// Render only the strict response of the selected provider/model.
    /// No fallback generation, no automatic retry, no proof of authenticity.
    pub fn render_response(&self, bytes: &[u8]) -> Result<(Vec<u8>, String), Failure> {
        let response = decode_native_editorial_response(bytes)?;
        let provider = self.input.provider.provider_key();
        let model = &self.input.model;
        let candidate =
            candidate_from_typed_provider_response(&self.payload, provider, model, &response)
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
    pub(crate) fn cost(&self, usage: EditorialUsageV1) -> Result<u64, Failure> {
        rounded_charge(
            usage.billable_input_tokens,
            self.input_usd_micros_per_million_tokens,
        )?
        .checked_add(rounded_charge(
            u64::from(usage.billable_output_tokens),
            self.output_usd_micros_per_million_tokens,
        )?)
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
    pub fn reconcile(
        &self,
        prepared: &PreparedEditorialGeneration,
        usage: EditorialUsageV1,
    ) -> Result<u64, Failure> {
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

/// Only standard, single-choice Chat Completions without tools, images,
/// audio, priority processing or service-tier fallback is supported here.
/// Cached input is conservatively priced at the full input rate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenAiEditorialTariffV1 {
    pub model: String,
    pub max_context_tokens: u64,
    pub input_usd_micros_per_million_tokens: u64,
    pub output_usd_micros_per_million_tokens: u64,
}

/// Immutable exact request and maximum cost. Creating this value is NOT
/// permission to send; the native owner must compare these bytes and
/// independently issued quote before the durable SQL send preclaim.
pub struct PreparedOpenAiEditorialRequest {
    quote: EditorialBillingQuoteV1,
    body: Vec<u8>,
    maximum_cost: u64,
}

pub const OPENAI_EDITORIAL_CHAT_ENDPOINT: &str = "https://api.openai.com/v1/chat/completions";

impl PreparedOpenAiEditorialRequest {
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    pub fn body_hash(&self) -> String {
        owner_content_hash(&self.body)
    }

    pub fn quote(&self) -> &EditorialBillingQuoteV1 {
        &self.quote
    }

    pub fn maximum_cost(&self) -> u64 {
        self.maximum_cost
    }

    pub fn validate_response(
        &self,
        prepared: &PreparedEditorialGeneration,
        raw: &[u8],
    ) -> Result<ValidatedOpenAiEditorialResult, Failure> {
        let expected_body = crate::operation_owner_schema_json::encode_openai_editorial_request(
            prepared.prompt(),
            &prepared.input().model,
            prepared.input().max_output_tokens,
        )?;
        if expected_body != self.body || self.quote.maximum_cost(prepared)? != self.maximum_cost {
            return Err(Failure::AdmissionRequired);
        }
        let (response_id, content, usage) =
            crate::operation_owner_schema_json::decode_openai_editorial_response(
                raw,
                &self.quote.model,
            )?;
        let actual_cost_usd_micros = self.quote.reconcile(prepared, usage)?;
        let (draft_bytes, draft_content_hash) = prepared.render_response(content.as_bytes())?;
        Ok(ValidatedOpenAiEditorialResult {
            response_id,
            response_content_hash: owner_content_hash(raw),
            usage,
            actual_cost_usd_micros,
            draft_bytes,
            draft_content_hash,
        })
    }
}

/// Usage is a conservative computed charge from the authoritative provider
/// report, not a claim that the actual invoice has been read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedOpenAiEditorialResult {
    pub response_id: String,
    pub response_content_hash: String,
    pub usage: EditorialUsageV1,
    pub actual_cost_usd_micros: u64,
    pub draft_bytes: Vec<u8>,
    pub draft_content_hash: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editorial_effect_contracts::EditorialEffectScopeV1;
    use crate::operation_owner_schema_json::decode_editorial_draft_result;
    use crate::owner_pure_operations::{
        AssembleEditorialDraft, EditorialAssemblyBriefV1, EditorialAssemblyInputV1,
        EditorialAssemblySectionV1, EditorialQualityPolicyV1, OwnerPureOperation,
    };
    use editorial_domain::draft_quality::operations::VerifiedSupportInput;

    fn prepared() -> PreparedEditorialGeneration {
        let scope = RunScope {
            tenant_id: "tenant-1".into(),
            run_id: "run-1".into(),
        };
        let assembly = AssembleEditorialDraft::evaluate(&EditorialAssemblyInputV1 {
            policy: EditorialQualityPolicyV1::ExistingTypedEditorial,
            brief: EditorialAssemblyBriefV1 {
                page_node_key: "test-page".into(),
                title: "Сроки рассмотрения заявления".into(),
                locale: "ru".into(),
                target_audience: "Applicants".into(),
                expertise_goal: "Explain official timing".into(),
                sections: vec![EditorialAssemblySectionV1 {
                    role: "timing".into(),
                    heading: "Сроки".into(),
                    required: true,
                }],
                required_link_targets: Vec::new(),
            },
            support: vec![VerifiedSupportInput {
                support_ref: "rule1".into(),
                role_type: "timeline_item".into(),
                freshness_class: "fresh".into(),
                fragment_text: "The decision normally takes 15 days.".into(),
                source_url: "https://example.org/official".into(),
            }],
        })
        .unwrap();
        PreparedEditorialGeneration::prepare(
            GenerateEditorialDraftInputV1 {
                scope: EditorialEffectScopeV1 {
                    tenant_id: scope.tenant_id.clone(),
                    run_id: scope.run_id.clone(),
                },
                request_id: "request-1".into(),
                truth_snapshot_ref: "snapshot-1".into(),
                assembly,
                provider: EditorialProviderV1::Openai,
                model: "configured-model".into(),
                max_output_tokens: 1000,
                max_cost_usd_micros: 10_000,
            },
            &scope,
        )
        .unwrap()
    }

    fn quote(prepared: &PreparedEditorialGeneration) -> EditorialBillingQuoteV1 {
        EditorialBillingQuoteV1 {
            provider: prepared.input().provider,
            model: prepared.input().model.clone(),
            prompt_hash: prepared.prompt_hash(),
            max_billable_input_tokens: 2000,
            max_billable_output_tokens: 1000,
            input_usd_micros_per_million_tokens: 1_000_000,
            output_usd_micros_per_million_tokens: 2_000_000,
            fixed_charge_usd_micros: 1,
        }
    }

    #[test]
    fn exact_prompt_and_provider_response_share_canonical_draft_renderer() {
        let prepared = prepared();
        assert!(prepared.prompt().contains("ALLOWED_CLAIMS_JSON:"));
        assert!(prepared.prompt().contains("rule1"));
        assert!(prepared.prompt().contains("15 days"));
        let response = r#"{"claims":{"timing":[{"support_ref":"rule1","text":"Обычно решение принимается за 15 дней."}]},"metadata":{"title":"Сроки рассмотрения заявления","description":"Официальные сведения о порядке и сроках рассмотрения заявлений."}}"#;
        let (bytes, hash) = prepared.render_response(response.as_bytes()).unwrap();
        let draft = decode_editorial_draft_result(&bytes, &hash).unwrap();
        assert_eq!(draft.page_node_key, "test-page");
        assert_eq!(draft.draft.truth_snapshot_ref, "snapshot-1");
        assert!(draft.draft.body_markdown.contains("15"));
        assert_eq!(
            prepared.render_response(response.as_bytes()).unwrap(),
            (bytes, hash)
        );
        let invented = response.replace("15 дней", "16 дней");
        assert!(prepared.render_response(invented.as_bytes()).is_err());
        let duplicate = response.replace("\"timing\":[", "\"timing\":[],\"timing\":[");
        assert!(prepared.render_response(duplicate.as_bytes()).is_err());
        assert!(prepared
            .render_response(br#"{"sections":{"timing":"free prose"}}"#)
            .is_err());
    }

    #[test]
    fn budget_uses_exact_prompt_and_checked_integer_microdollars() {
        let prepared = prepared();
        let quote = quote(&prepared);
        assert_eq!(quote.maximum_cost(&prepared), Ok(4001));
        assert_eq!(
            quote.reconcile(
                &prepared,
                EditorialUsageV1 {
                    billable_input_tokens: 123,
                    billable_output_tokens: 456,
                }
            ),
            Ok(1036)
        );
        assert_eq!(
            quote.reconcile(
                &prepared,
                EditorialUsageV1 {
                    billable_input_tokens: 2001,
                    billable_output_tokens: 0,
                }
            ),
            Err(Failure::OutcomeUnknown)
        );
        let mut invalid = quote.clone();
        invalid.prompt_hash = "0".repeat(64);
        assert_eq!(invalid.maximum_cost(&prepared), Err(Failure::InvalidBudget));
        invalid = quote.clone();
        invalid.model = "another-model".into();
        assert_eq!(invalid.maximum_cost(&prepared), Err(Failure::InvalidBudget));
        invalid = quote.clone();
        invalid.max_billable_output_tokens = 999;
        assert_eq!(invalid.maximum_cost(&prepared), Err(Failure::InvalidBudget));
        invalid = quote.clone();
        invalid.output_usd_micros_per_million_tokens = 10_000_000;
        assert_eq!(invalid.maximum_cost(&prepared), Err(Failure::InvalidBudget));
        invalid.max_billable_input_tokens = u64::MAX;
        invalid.input_usd_micros_per_million_tokens = u64::MAX;
        assert_eq!(invalid.maximum_cost(&prepared), Err(Failure::InvalidBudget));
        assert_eq!(rounded_charge(1, 1), Ok(1));
    }

    #[test]
    fn openai_request_pins_model_body_and_conservative_budget() {
        let prepared = prepared();
        let tariff = OpenAiEditorialTariffV1 {
            model: prepared.input().model.clone(),
            max_context_tokens: 2000,
            input_usd_micros_per_million_tokens: 1_000_000,
            output_usd_micros_per_million_tokens: 2_000_000,
        };
        let request = prepared.prepare_openai_chat(&tariff).unwrap();
        assert_eq!(request.maximum_cost(), 4000);
        assert_eq!(request.body_hash(), owner_content_hash(request.body()));
        assert_eq!(request.quote().max_billable_output_tokens, 1000);
        let mut unbounded = tariff.clone();
        unbounded.max_context_tokens = 20_000;
        assert!(prepared.prepare_openai_chat(&unbounded).is_err());
        let mut wrong = tariff.clone();
        wrong.model = "not-the-approved-model".into();
        assert!(prepared.prepare_openai_chat(&wrong).is_err());

        let response = r#"{"id":"chatcmpl-fixture","object":"chat.completion","model":"configured-model","service_tier":"default","choices":[{"index":0,"finish_reason":"stop","message":{"role":"assistant","content":"{\"claims\":{\"timing\":[{\"support_ref\":\"rule1\",\"text\":\"Обычно решение принимается за 15 дней.\"}]},\"metadata\":{\"title\":\"Сроки рассмотрения заявления\",\"description\":\"Официальные сведения о порядке и сроках рассмотрения заявлений.\"}}"}}],"usage":{"prompt_tokens":123,"completion_tokens":456,"total_tokens":579}}"#;
        let result = request
            .validate_response(&prepared, response.as_bytes())
            .unwrap();
        assert_eq!(result.actual_cost_usd_micros, 1035);
        assert_eq!(
            result.response_content_hash,
            owner_content_hash(response.as_bytes())
        );
        assert_eq!(
            decode_editorial_draft_result(&result.draft_bytes, &result.draft_content_hash)
                .unwrap()
                .draft
                .truth_snapshot_ref,
            "snapshot-1"
        );
        for (old, bad) in [
            ("configured-model", "other-model"),
            ("\"default\"", "\"priority\""),
            ("\"stop\"", "\"length\""),
            ("\"prompt_tokens\":123", "\"prompt_tokens\":2001"),
            ("\"total_tokens\":579", "\"total_tokens\":580"),
            (
                "\"completion_tokens\":456",
                "\"completion_tokens\":456,\"completion_tokens\":1",
            ),
            ("15 дней", "16 дней"),
        ] {
            let altered = response.replace(old, bad);
            assert!(request
                .validate_response(&prepared, altered.as_bytes())
                .is_err());
        }
    }

    #[test]
    fn independent_evidence_binds_exact_source_scope_and_tariff() {
        use crate::admission::{
            prepare_editorial_admission, EditorialEvidenceObservationV1, EditorialObservedLinkV1,
            EditorialObservedSupportV1,
        };
        let original = prepared();
        let mut input = original.input().clone();
        let scope = RunScope {
            tenant_id: input.scope.tenant_id.clone(),
            run_id: input.scope.run_id.clone(),
        };
        let mut evidence = EditorialEvidenceObservationV1 {
            tenant_id: scope.tenant_id.clone(),
            context_key: "context-1".into(),
            page_node_key: input.assembly.brief.page_node_key.clone(),
            locale: input.assembly.brief.locale.clone(),
            target_audience: input.assembly.brief.target_audience.clone(),
            support: input
                .assembly
                .candidate_support
                .iter()
                .cloned()
                .map(|support| EditorialObservedSupportV1 {
                    support,
                    provenance_hash: "a".repeat(64),
                })
                .collect(),
            required_links: vec![],
        };
        let mut extra = evidence.support[0].clone();
        extra.support.support_ref = "another-rule".into();
        extra.provenance_hash = "b".repeat(64);
        evidence.support.push(extra);
        let reference = evidence.snapshot_ref().unwrap();
        evidence.support.reverse();
        assert_eq!(evidence.snapshot_ref().unwrap(), reference);
        input.truth_snapshot_ref = reference.clone();
        let tariff = OpenAiEditorialTariffV1 {
            model: input.model.clone(),
            max_context_tokens: 2000,
            input_usd_micros_per_million_tokens: 1_000_000,
            output_usd_micros_per_million_tokens: 2_000_000,
        };
        let bytes =
            crate::operation_owner_schema_json::encode_generation_admission_input(&input).unwrap();
        let source_hash = owner_content_hash(&bytes);
        let command_hash = owner_content_hash(b"{}");
        let admit = |observed: &EditorialEvidenceObservationV1,
                     expected_context: &str,
                     expected_hash: &str,
                     tariff: &OpenAiEditorialTariffV1| {
            prepare_editorial_admission(
                &bytes,
                b"{}",
                &scope,
                expected_context,
                expected_hash,
                &command_hash,
                observed,
                tariff,
            )
        };
        let admission = admit(&evidence, "context-1", &source_hash, &tariff).unwrap();
        assert_eq!(admission.evidence_ref, reference);
        assert_eq!(admission.request.maximum_cost(), 4000);
        assert_eq!(admission.source_hash, source_hash);
        assert!(admit(&evidence, "other-context", &source_hash, &tariff).is_err());
        assert!(admit(&evidence, "context-1", &"f".repeat(64), &tariff).is_err());
        let mut wrong_tariff = tariff.clone();
        wrong_tariff.model = "other-model".into();
        assert!(admit(&evidence, "context-1", &source_hash, &wrong_tariff).is_err());
        for mutation in 0..6 {
            let mut changed = evidence.clone();
            match mutation {
                0 => changed.tenant_id = "other-tenant".into(),
                1 => changed.support[0].support.fragment_text = "fake fact".into(),
                2 => changed.support[0].provenance_hash = "c".repeat(64),
                3 => changed.support.push(changed.support[0].clone()),
                4 => changed.required_links.push(EditorialObservedLinkV1 {
                    target_page_key: "other-page".into(),
                    provenance_hash: "d".repeat(64),
                }),
                _ => changed.support[0].support.freshness_class = "stale".into(),
            }
            assert!(admit(&changed, "context-1", &source_hash, &tariff).is_err());
        }
        // Even a freshly recomputed snapshot hash cannot relabel a forged
        // request as matching the independently observed support row.
        let mut wrong = evidence.clone();
        let row = wrong
            .support
            .iter_mut()
            .find(|row| row.support.support_ref == "rule1")
            .unwrap();
        row.support.fragment_text = "The decision normally takes 16 days.".into();
        input.truth_snapshot_ref = wrong.snapshot_ref().unwrap();
        let altered =
            crate::operation_owner_schema_json::encode_generation_admission_input(&input).unwrap();
        assert!(prepare_editorial_admission(
            &altered,
            b"{}",
            &scope,
            "context-1",
            &owner_content_hash(&altered),
            &command_hash,
            &wrong,
            &tariff
        )
        .is_err());
    }
}
