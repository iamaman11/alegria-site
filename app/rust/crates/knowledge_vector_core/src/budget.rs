//! Provider-specific monetary preflight and usage accounting. Rates and the
//! provider-enforced token ceilings are trusted admission inputs, not caller
//! parameters. No estimated tokenizer counts or free-tier assumptions.
use anyhow::{ensure, Context, Result};
use truth_domain::vector_candidates_contract::CandidateQueryV1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelTariff {
    pub model: String,
    pub max_tokens_per_request: u64,
    pub usd_micros_per_million_tokens: u64,
}

impl ModelTariff {
    pub(crate) fn cost(&self, tokens: u64) -> Result<u64> {
        ensure!(
            tokens > 0
                && tokens <= self.max_tokens_per_request
                && self.usd_micros_per_million_tokens > 0,
            "Voyage usage or tariff exceeds admission"
        );
        let micros = u128::from(tokens) * u128::from(self.usd_micros_per_million_tokens);
        Ok(u64::try_from(micros.div_ceil(1_000_000))?)
    }
}

/// Separate text and visual tariffs: total model tokens are a context
/// limit, not the billable text-token count for a multimodal request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MultimodalTariff {
    pub model: String,
    pub max_total_tokens: u64,
    pub max_text_tokens: u64,
    pub max_image_pixels: u64,
    pub max_video_pixels: u64,
    pub usd_micros_per_million_text_tokens: u64,
    pub usd_micros_per_billion_pixels: u64,
}

impl MultimodalTariff {
    fn price(&self, text: u64, images: u64, video: u64) -> Result<u64> {
        // Both components are rounded only after summing exact numerators
        // over their common denominator, using checked wide arithmetic.
        let text = u128::from(text)
            .checked_mul(u128::from(self.usd_micros_per_million_text_tokens))
            .and_then(|n| n.checked_mul(1000))
            .context("Voyage multimodal text cost overflow")?;
        let pixels = (u128::from(images) + u128::from(video))
            .checked_mul(u128::from(self.usd_micros_per_billion_pixels))
            .context("Voyage multimodal pixel cost overflow")?;
        let total = text
            .checked_add(pixels)
            .context("Voyage multimodal total cost overflow")?;
        Ok(u64::try_from(total.div_ceil(1_000_000_000))?)
    }

    pub fn maximum_cost(&self) -> Result<u64> {
        ensure!(
            self.model == voyage_api::multimodal::MODEL
                && (1..=voyage_api::multimodal::MAX_TOTAL_TOKENS).contains(&self.max_total_tokens)
                && self.max_text_tokens <= self.max_total_tokens
                && self.usd_micros_per_million_text_tokens > 0
                && self.usd_micros_per_billion_pixels > 0,
            "Voyage invalid multimodal tariff"
        );
        self.price(
            self.max_text_tokens,
            self.max_image_pixels,
            self.max_video_pixels,
        )
    }

    /// Convert actual provider counters to the exact domain receipt only
    /// after checking both the requested modalities and installed tariff.
    pub fn confirm_request_usage(
        &self,
        request: &truth_domain::vector_multimodal::MultimodalRequestV1,
        tenant: &str,
        usage: voyage_api::multimodal::MultimodalUsage,
        reserved_micros: u64,
    ) -> Result<(truth_domain::vector_multimodal::MultimodalUsageV1, u64)> {
        request.request_digest(tenant)?;
        ensure!(
            self.maximum_cost()? == reserved_micros,
            "Voyage multimodal reservation mismatch"
        );
        let receipt = truth_domain::vector_multimodal::MultimodalUsageV1 {
            text_tokens: usage.text_tokens,
            image_pixels: usage.image_pixels,
            video_pixels: usage.video_pixels,
            total_tokens: usage.total_tokens,
        };
        receipt.validate_for(request)?;
        Ok((receipt, self.verify_usage(usage)?))
    }

    pub fn verify_saved_usage(
        &self,
        request: &truth_domain::vector_multimodal::MultimodalRequestV1,
        tenant: &str,
        usage: truth_domain::vector_multimodal::MultimodalUsageV1,
    ) -> Result<u64> {
        request.request_digest(tenant)?;
        usage.validate_for(request)?;
        self.verify_usage(voyage_api::multimodal::MultimodalUsage {
            text_tokens: usage.text_tokens,
            image_pixels: usage.image_pixels,
            video_pixels: usage.video_pixels,
            total_tokens: usage.total_tokens,
        })
    }

    pub fn verify_usage(&self, usage: voyage_api::multimodal::MultimodalUsage) -> Result<u64> {
        let reserved = self.maximum_cost()?;
        ensure!(
            (1..=self.max_total_tokens).contains(&usage.total_tokens)
                && usage.text_tokens <= self.max_text_tokens
                && usage.text_tokens <= usage.total_tokens
                && usage.image_pixels <= self.max_image_pixels
                && usage.video_pixels <= self.max_video_pixels,
            "Voyage multimodal usage exceeds admission"
        );
        let cost = self.price(usage.text_tokens, usage.image_pixels, usage.video_pixels)?;
        ensure!(
            cost <= reserved,
            "Voyage multimodal cost exceeds reservation"
        );
        Ok(cost)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchBudget {
    pub embedding: ModelTariff,
    pub rerank: ModelTariff,
    pub max_provider_requests: u32,
    pub max_cost_usd_micros: u64,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct SearchUsage {
    pub embedding_requests: u32,
    pub embedding_tokens: u64,
    pub rerank_requests: u32,
    pub rerank_tokens: u64,
    pub cost_usd_micros: u64,
    pub embedding_call_tokens: Vec<u64>,
    pub rerank_call_tokens: Vec<u64>,
}

pub(crate) struct SearchMeter<'a> {
    budget: &'a SearchBudget,
    texts: u32,
    usage: SearchUsage,
    pending: Option<Call>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Call {
    Embedding,
    Rerank,
}

impl SearchBudget {
    pub fn maximum_cost(&self, query: &CandidateQueryV1) -> Result<u64> {
        let calls = query.max_paid_requests()?;
        ensure!(
            calls <= self.max_provider_requests,
            "Voyage request ceiling exceeded"
        );
        let embedding = self.embedding.cost(self.embedding.max_tokens_per_request)?;
        let rerank = self.rerank.cost(self.rerank.max_tokens_per_request)?;
        let cost = embedding
            .checked_add(rerank)
            .and_then(|value| value.checked_mul(query.texts.len() as u64))
            .context("Voyage maximum cost overflow")?;
        ensure!(
            cost <= self.max_cost_usd_micros,
            "Voyage monetary ceiling exceeded"
        );
        Ok(cost)
    }

    /// Recalculate a committed receipt from each call rather than trusting
    /// aggregated token counts or a caller-provided total.
    pub fn verify_usage(
        &self,
        query: &CandidateQueryV1,
        embedding_tokens: &[u64],
        rerank_tokens: &[u64],
        expected_rerank_count: usize,
        expected_cost: u64,
    ) -> Result<SearchUsage> {
        ensure!(
            embedding_tokens.len() == query.texts.len()
                && rerank_tokens.len() == expected_rerank_count
                && rerank_tokens.len() <= query.texts.len(),
            "Voyage receipt call count differs"
        );
        let mut meter = self.prepare(query, &self.embedding.model, &self.rerank.model)?;
        for tokens in embedding_tokens {
            meter.before_embedding()?;
            meter.record_embedding(*tokens)?;
        }
        for tokens in rerank_tokens {
            meter.before_rerank()?;
            meter.record_rerank(*tokens)?;
        }
        let usage = meter.finish()?;
        ensure!(
            usage.cost_usd_micros == expected_cost,
            "Voyage receipt cost differs"
        );
        Ok(usage)
    }

    pub(crate) fn prepare(
        &self,
        query: &CandidateQueryV1,
        embedding_model: &str,
        rerank_model: &str,
    ) -> Result<SearchMeter<'_>> {
        ensure!(
            self.embedding.model == embedding_model && self.rerank.model == rerank_model,
            "Voyage model differs from admission"
        );
        self.maximum_cost(query)?;
        Ok(SearchMeter {
            budget: self,
            texts: query.texts.len() as u32,
            usage: SearchUsage::default(),
            pending: None,
        })
    }
}

impl SearchMeter<'_> {
    fn begin(&mut self, call: Call) -> Result<()> {
        ensure!(self.pending.is_none(), "Voyage previous outcome unknown");
        let (count, tariff) = match call {
            Call::Embedding => (self.usage.embedding_requests, &self.budget.embedding),
            Call::Rerank => (self.usage.rerank_requests, &self.budget.rerank),
        };
        ensure!(count < self.texts, "Voyage stage request ceiling exceeded");
        let next_cost = self
            .usage
            .cost_usd_micros
            .checked_add(tariff.cost(tariff.max_tokens_per_request)?)
            .context("Voyage cost overflow")?;
        ensure!(
            next_cost <= self.budget.max_cost_usd_micros,
            "Voyage remaining budget insufficient"
        );
        self.pending = Some(call);
        Ok(())
    }

    fn record(&mut self, call: Call, tokens: u64) -> Result<()> {
        ensure!(
            self.pending == Some(call),
            "Voyage unexpected usage receipt"
        );
        let tariff = match call {
            Call::Embedding => &self.budget.embedding,
            Call::Rerank => &self.budget.rerank,
        };
        let cost = self
            .usage
            .cost_usd_micros
            .checked_add(tariff.cost(tokens)?)
            .context("Voyage cost overflow")?;
        ensure!(
            cost <= self.budget.max_cost_usd_micros,
            "Voyage actual cost exceeds admission"
        );
        let (count, total) = match call {
            Call::Embedding => (
                &mut self.usage.embedding_requests,
                &mut self.usage.embedding_tokens,
            ),
            Call::Rerank => (
                &mut self.usage.rerank_requests,
                &mut self.usage.rerank_tokens,
            ),
        };
        *total = total.checked_add(tokens).context("Voyage token overflow")?;
        *count += 1;
        match call {
            Call::Embedding => self.usage.embedding_call_tokens.push(tokens),
            Call::Rerank => self.usage.rerank_call_tokens.push(tokens),
        }
        self.usage.cost_usd_micros = cost;
        self.pending = None;
        Ok(())
    }

    pub(crate) fn before_embedding(&mut self) -> Result<()> {
        self.begin(Call::Embedding)
    }

    pub(crate) fn record_embedding(&mut self, tokens: u64) -> Result<()> {
        self.record(Call::Embedding, tokens)
    }

    pub(crate) fn before_rerank(&mut self) -> Result<()> {
        self.begin(Call::Rerank)
    }

    pub(crate) fn record_rerank(&mut self, tokens: u64) -> Result<()> {
        self.record(Call::Rerank, tokens)
    }

    pub(crate) fn finish(self) -> Result<SearchUsage> {
        ensure!(
            self.pending.is_none() && self.usage.embedding_requests == self.texts,
            "Voyage execution incomplete"
        );
        Ok(self.usage)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn budget() -> SearchBudget {
        SearchBudget {
            embedding: ModelTariff {
                model: "embedding".into(),
                max_tokens_per_request: 100,
                usd_micros_per_million_tokens: 100_000,
            },
            rerank: ModelTariff {
                model: "rerank".into(),
                max_tokens_per_request: 200,
                usd_micros_per_million_tokens: 200_000,
            },
            max_provider_requests: 2,
            max_cost_usd_micros: 50,
        }
    }

    fn query() -> CandidateQueryV1 {
        CandidateQueryV1 {
            texts: vec!["passport".into()],
        }
    }

    #[test]
    fn exact_ceiling_and_usage() {
        let budget = budget();
        assert_eq!(budget.maximum_cost(&query()).unwrap(), 50);
        let mut meter = budget.prepare(&query(), "embedding", "rerank").unwrap();
        meter.before_embedding().unwrap();
        meter.record_embedding(7).unwrap();
        meter.before_rerank().unwrap();
        meter.record_rerank(12).unwrap();
        let usage = meter.finish().unwrap();
        assert_eq!(usage.cost_usd_micros, 4);
        assert_eq!(usage.embedding_call_tokens, vec![7]);
        assert_eq!(usage.rerank_call_tokens, vec![12]);
        assert_eq!(
            budget.verify_usage(&query(), &[7], &[12], 1, 4).unwrap(),
            usage
        );
        assert!(budget.verify_usage(&query(), &[7], &[12], 0, 4).is_err());
        assert!(budget.verify_usage(&query(), &[7], &[12], 1, 5).is_err());
    }

    #[test]
    fn deny_unapproved_model_budget_and_unknown_outcome() {
        let mut budget = budget();
        assert!(budget.prepare(&query(), "other", "rerank").is_err());
        budget.max_cost_usd_micros = 49;
        assert!(budget.maximum_cost(&query()).is_err());
        budget.max_cost_usd_micros = 50;
        let mut meter = budget.prepare(&query(), "embedding", "rerank").unwrap();
        meter.before_embedding().unwrap();
        assert!(meter.before_embedding().is_err());
        assert!(meter.record_embedding(101).is_err());
        assert!(meter.before_rerank().is_err());
        assert!(meter.finish().is_err());
    }
}

#[cfg(test)]
mod multimodal_tariff_tests {
    use super::*;
    use voyage_api::multimodal::MultimodalUsage;

    #[test]
    fn charges_separate_text_and_visual_usage_and_rejects_excess() {
        let tariff = MultimodalTariff {
            model: voyage_api::multimodal::MODEL.into(),
            max_total_tokens: 320_000,
            max_text_tokens: 100_000,
            max_image_pixels: 2_000_000,
            max_video_pixels: 4_000_000,
            usd_micros_per_million_text_tokens: 120_000,
            usd_micros_per_billion_pixels: 600_000,
        };
        assert_eq!(tariff.maximum_cost().unwrap(), 15_600);
        let usage = MultimodalUsage {
            text_tokens: 1000,
            image_pixels: 1_000_000,
            video_pixels: 2_000_000,
            total_tokens: 5000,
        };
        assert_eq!(tariff.verify_usage(usage).unwrap(), 1920);
        assert!(tariff
            .verify_usage(MultimodalUsage {
                video_pixels: 4_000_001,
                ..usage
            })
            .is_err());
        assert!(tariff
            .verify_usage(MultimodalUsage {
                total_tokens: 320_001,
                ..usage
            })
            .is_err());
    }
}
