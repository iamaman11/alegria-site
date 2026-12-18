//! C07. An unapproved, editable suggestion with immutable evidence bindings.
use crate::{
    cms_content::{
        CmsContentPageV1, ContentBlockBodyV1, ContentBlockV1, ContentEvidenceV1, InlineContentV1,
        PageContentV1,
    },
    editorial_effect_contracts::{
        effect_contract, EditorialEffectFailureV1 as Failure, EditorialProviderV1,
    },
    generation::{EditorialBillingQuoteV1, EditorialUsageV1, OpenAiEditorialTariffV1},
};
use operation_protocol::{owner_content_hash, IdempotencyPolicy, Operation, OperationContract};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceSection {
    pub key: String,
    pub instruction: String,
    pub context_key: String,
    /// Bare source and snapshot keys from an authored import receipt.
    pub source_key: String,
    pub snapshot_key: String,
    pub section_id: u32,
    pub text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AuthorizedDraftBrief {
    pub authorization_id: String,
    pub page: CmsContentPageV1,
    pub locale: String,
    pub brief: String,
    pub model: String,
    pub max_output_tokens: u32,
    pub max_cost_usd_micros: u64,
    #[schemars(length(min = 1, max = 16))]
    pub sections: Vec<SourceSection>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SuggestedPageDocument {
    pub authorization_id: String,
    pub page: CmsContentPageV1,
    pub locale: String,
    pub content: PageContentV1,
    pub model: String,
    pub response_id: String,
    pub billable_input_tokens: u64,
    pub billable_output_tokens: u32,
    pub cost_usd_micros: u64,
}

pub struct SuggestDraft;

impl Operation for SuggestDraft {
    type Input = AuthorizedDraftBrief;
    type Output = SuggestedPageDocument;
    type Failure = Failure;
    fn contract() -> OperationContract {
        let mut op = effect_contract(
            "editorial.draft.suggest",
            "editorial_provider",
            "editorial.authorized_brief",
            "editorial.provider.suggest",
            IdempotencyPolicy::AtMostOnce,
        );
        op.outputs.get_mut(&"output".into()).unwrap().id = "editorial.suggested_page".into();
        op
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProposedBlock {
    pub key: String,
    pub text: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Proposal {
    pub title: String,
    pub blocks: Vec<ProposedBlock>,
}

fn valid(s: &str, n: usize) -> bool {
    !s.trim().is_empty() && s.len() <= n && !s.contains('\0')
}
impl AuthorizedDraftBrief {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !self.page.valid_for(tenant) {
            return Err(Failure::InvalidScope);
        }
        if !(1..=16_384).contains(&self.max_output_tokens)
            || !(1..=10_000_000).contains(&self.max_cost_usd_micros)
        {
            return Err(Failure::InvalidBudget);
        }
        let mut keys = BTreeSet::new();
        let topic = format!("topic|{}|", self.page.site_key);
        if !valid(&self.authorization_id, 128)
            || !valid(&self.locale, 32)
            || !valid(&self.model, 128)
            || !valid(&self.brief, 4096)
            || !(1..=16).contains(&self.sections.len())
            || self.sections.iter().any(|s| {
                !valid(&s.key, 128)
                    || s.key.chars().any(|c| c.is_control() || c.is_whitespace())
                    || !keys.insert(&s.key)
                    || !valid(&s.instruction, 1024)
                    || !s.context_key.starts_with(&topic)
                    || !valid(&s.text, source_section_contracts::MAX_RAW_SECTION_BYTES)
                    || [&s.source_key, &s.snapshot_key]
                        .iter()
                        .any(|k| k.len() != 64 || !k.bytes().all(|c| c.is_ascii_hexdigit()))
            })
        {
            return Err(Failure::InvalidRequest);
        }
        Ok(())
    }

    pub fn check_sources(&self, texts: &[String]) -> Result<(), Failure> {
        if self.sections.len() != texts.len()
            || self.sections.iter().zip(texts).any(|(s, text)| {
                source_section_contracts::raw_section_chunks(text).nth(s.section_id as usize)
                    != Some(s.text.as_str())
            })
        {
            return Err(Failure::InvalidRequest);
        }
        Ok(())
    }

    pub fn quote(
        &self,
        tariff: &OpenAiEditorialTariffV1,
        body: &[u8],
    ) -> Result<EditorialBillingQuoteV1, Failure> {
        self.validate(&self.page.tenant_id)?;
        if body.is_empty()
            || self.model != tariff.model
            || !(1..=10_000_000).contains(&tariff.max_context_tokens)
            || tariff.input_usd_micros_per_million_tokens == 0
            || tariff.output_usd_micros_per_million_tokens == 0
        {
            return Err(Failure::InvalidBudget);
        }
        // The fixed two-message text request uses byte-level tokenization.
        // Count the entire serialized envelope plus framing, even for non-ASCII.
        // Refuse an undersized operator grant before committing its send permit.
        const CHAT_FRAMING_ALLOWANCE: u64 = 128;
        if (body.len() as u64).saturating_add(CHAT_FRAMING_ALLOWANCE) > tariff.max_context_tokens {
            return Err(Failure::InvalidBudget);
        }
        let quote = EditorialBillingQuoteV1 {
            provider: EditorialProviderV1::Openai,
            model: self.model.clone(),
            prompt_hash: owner_content_hash(body),
            max_billable_input_tokens: tariff.max_context_tokens,
            max_billable_output_tokens: self.max_output_tokens,
            input_usd_micros_per_million_tokens: tariff.input_usd_micros_per_million_tokens,
            output_usd_micros_per_million_tokens: tariff.output_usd_micros_per_million_tokens,
            fixed_charge_usd_micros: 0,
        };
        if quote.cost(EditorialUsageV1 {
            billable_input_tokens: tariff.max_context_tokens,
            billable_output_tokens: self.max_output_tokens,
        })? > self.max_cost_usd_micros
        {
            return Err(Failure::InvalidBudget);
        }
        Ok(quote)
    }

    pub(crate) fn bind(
        &self,
        proposal: Proposal,
        response_id: String,
        usage: EditorialUsageV1,
        quote: &EditorialBillingQuoteV1,
    ) -> Result<SuggestedPageDocument, Failure> {
        if usage.billable_input_tokens == 0
            || usage.billable_input_tokens > quote.max_billable_input_tokens
            || usage.billable_output_tokens == 0
            || usage.billable_output_tokens > self.max_output_tokens
        {
            return Err(Failure::OutcomeUnknown);
        }
        if proposal.blocks.len() != self.sections.len() {
            return Err(Failure::InvalidDraft);
        }
        let mut blocks = Vec::new();
        for (src, block) in self.sections.iter().zip(proposal.blocks) {
            if block.key != src.key || !valid(&block.text, 16384) {
                return Err(Failure::InvalidDraft);
            }
            blocks.push(ContentBlockV1 {
                key: src.key.clone(),
                body: ContentBlockBodyV1::Text {
                    runs: vec![InlineContentV1::Text { text: block.text }],
                },
                evidence: vec![ContentEvidenceV1::Source {
                    context_key: src.context_key.clone(),
                    source_key: format!("authored:{}", src.source_key),
                    snapshot_ref: src.snapshot_key.clone(),
                    section_id: src.section_id.to_string(),
                    section_content_hash: owner_content_hash(src.text.as_bytes()),
                }],
            });
        }
        let content = PageContentV1 {
            title: proposal.title,
            meta_description: None,
            blocks,
        };
        content
            .validate_structure()
            .map_err(|_| Failure::InvalidDraft)?;
        Ok(SuggestedPageDocument {
            authorization_id: self.authorization_id.clone(),
            page: self.page.clone(),
            locale: self.locale.clone(),
            content,
            model: self.model.clone(),
            response_id,
            billable_input_tokens: usage.billable_input_tokens,
            billable_output_tokens: usage.billable_output_tokens,
            cost_usd_micros: quote.cost(usage)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operation_owner_schema_json::{suggestion_body, suggestion_result};

    fn brief() -> AuthorizedDraftBrief {
        AuthorizedDraftBrief {
            authorization_id: "private-grant".into(),
            page: CmsContentPageV1 {
                tenant_id: "private-tenant".into(),
                site_key: "shop".into(),
                page_key: "warranty".into(),
            },
            locale: "en".into(),
            model: "fixture-model".into(),
            brief: "Describe warranty".into(),
            max_output_tokens: 512,
            max_cost_usd_micros: 514,
            sections: vec![SourceSection {
                key: "summary".into(),
                instruction: "Explain".into(),
                context_key: "topic|shop|products".into(),
                source_key: "a".repeat(64),
                snapshot_key: "b".repeat(64),
                section_id: 0,
                text: "Warranty lasts five years.".into(),
            }],
        }
    }

    fn tariff() -> OpenAiEditorialTariffV1 {
        OpenAiEditorialTariffV1 {
            model: "fixture-model".into(),
            max_context_tokens: 4096,
            input_usd_micros_per_million_tokens: 300,
            output_usd_micros_per_million_tokens: 1_000_000,
        }
    }

    #[test]
    fn approval_covers_rounded_maximum_and_response_usage() {
        let mut b = brief();
        let body = suggestion_body(&b).unwrap();
        let prompt = std::str::from_utf8(&body).unwrap();
        for secret in [
            &b.authorization_id,
            &b.page.tenant_id,
            &b.sections[0].source_key,
            &b.sections[0].context_key,
        ] {
            assert!(!prompt.contains(secret));
        }
        let quote = b.quote(&tariff(), &body).unwrap();
        let raw=include_bytes!("../../../../../infra/cloudflare/site-architect-mcp/test/acceptance/suggestion-response.json");
        let (_, doc) = suggestion_result(&b, &quote, raw).unwrap();
        assert_eq!(doc.cost_usd_micros, 21);
        b.max_cost_usd_micros -= 1;
        assert!(matches!(
            b.quote(&tariff(), &body),
            Err(Failure::InvalidBudget)
        ));
        b.max_output_tokens = 19;
        assert!(suggestion_result(
            &b,
            &b.quote(&tariff(), &suggestion_body(&b).unwrap()).unwrap(),
            raw
        )
        .is_err());
    }

    #[test]
    fn undersized_input_allowance_is_rejected_before_send() {
        let b = brief();
        let body = suggestion_body(&b).unwrap();
        let mut rates = tariff();
        rates.max_context_tokens = 1;
        assert!(matches!(
            b.quote(&rates, &body),
            Err(Failure::InvalidBudget)
        ));
        rates.max_context_tokens = body.len() as u64 + 127;
        assert!(b.quote(&rates, &body).is_err());
        rates.max_context_tokens += 1;
        b.quote(&rates, &body).unwrap();
    }

    #[test]
    fn rejects_wrong_tenant_duplicate_keys_and_substituted_evidence() {
        let mut b = brief();
        assert!(b.validate("other").is_err());
        assert!(b.check_sources(&["Shorter warranty".into()]).is_err());
        b.check_sources(&[b.sections[0].text.clone()]).unwrap();
        b.sections[0].section_id = 1;
        assert!(b.check_sources(&[b.sections[0].text.clone()]).is_err());
        b.sections.push(b.sections[0].clone());
        assert!(b.validate("private-tenant").is_err());
    }

    #[test]
    fn model_cannot_change_block_bindings_or_return_blank_text() {
        let b = brief();
        let q = b.quote(&tariff(), &suggestion_body(&b).unwrap()).unwrap();
        for key in ["another", "summary"] {
            let p = Proposal {
                title: "Guide".into(),
                blocks: vec![ProposedBlock {
                    key: key.into(),
                    text: if key == "summary" { " " } else { "Answer" }.into(),
                }],
            };
            assert!(matches!(
                b.bind(
                    p,
                    "response".into(),
                    EditorialUsageV1 {
                        billable_input_tokens: 1,
                        billable_output_tokens: 2
                    },
                    &q
                ),
                Err(Failure::InvalidDraft)
            ));
        }
    }
}
