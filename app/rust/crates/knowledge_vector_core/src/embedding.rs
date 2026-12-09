//! V06 text/contextual computation. Called only after the native owner
//! reserves durable send authority. No retries, Qdrant writes or truth promotion.
use anyhow::{ensure, Result};
use truth_domain::vector_embedding_contract::{
    EmbeddedItemV1, EmbeddingCorpusV1, EmbeddingDimensionV1, EmbeddingModeV1, EmbeddingRequestV1,
    EmbeddingSetV1,
};
use voyage_api::single_request::{EmbeddingDimension, SingleRequestVoyage};
use voyage_api::{Metered, VoyageInputType};

use crate::budget::ModelTariff;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbeddingBudget {
    pub tariff: ModelTariff,
    pub max_cost_usd_micros: u64,
}

impl EmbeddingBudget {
    pub fn maximum_cost(&self, request: &EmbeddingRequestV1, tenant: &str) -> Result<u64> {
        request
            .identities(tenant)
            .map_err(|error| anyhow::anyhow!("embedding input: {error:?}"))?;
        ensure!(
            self.tariff.model == request.profile.model.id(),
            "embedding profile differs from installed tariff"
        );
        let cost = self.tariff.cost(self.tariff.max_tokens_per_request)?;
        ensure!(
            cost <= self.max_cost_usd_micros,
            "embedding budget exceeded"
        );
        Ok(cost)
    }
}

pub struct MeteredEmbeddingSet {
    pub embeddings: EmbeddingSetV1,
    pub total_tokens: u64,
    pub cost_usd_micros: u64,
}

fn assemble(
    request: &EmbeddingRequestV1,
    tenant: &str,
    budget: &EmbeddingBudget,
    response: Metered<Vec<Vec<f32>>>,
) -> Result<MeteredEmbeddingSet> {
    budget.maximum_cost(request, tenant)?;
    let identities = request
        .identities(tenant)
        .map_err(|error| anyhow::anyhow!("embedding input: {error:?}"))?;
    ensure!(
        response.value.len() == identities.len(),
        "embedding result count differs"
    );
    let cost = budget.tariff.cost(response.total_tokens)?;
    let embeddings = EmbeddingSetV1 {
        scope: request.scope.clone(),
        profile: request.profile,
        items: identities
            .into_iter()
            .zip(response.value)
            .map(|(identity, vector)| EmbeddedItemV1 { identity, vector })
            .collect(),
    };
    embeddings
        .validate_for(request, tenant)
        .map_err(|error| anyhow::anyhow!("embedding result: {error:?}"))?;
    Ok(MeteredEmbeddingSet {
        embeddings,
        total_tokens: response.total_tokens,
        cost_usd_micros: cost,
    })
}

pub async fn execute_admitted_embedding(
    request: &EmbeddingRequestV1,
    tenant: &str,
    api_key: &str,
    budget: &EmbeddingBudget,
) -> Result<MeteredEmbeddingSet> {
    budget.maximum_cost(request, tenant)?;
    let voyage = SingleRequestVoyage::new(api_key, &budget.tariff.model, "rerank-3")?;
    let mode = match request.profile.mode {
        EmbeddingModeV1::Query => Some(VoyageInputType::Query),
        EmbeddingModeV1::Document => Some(VoyageInputType::Document),
        EmbeddingModeV1::Peer => None,
    };
    let dimension = match request.profile.dimension {
        EmbeddingDimensionV1::D256 => EmbeddingDimension::D256,
        EmbeddingDimensionV1::D512 => EmbeddingDimension::D512,
        EmbeddingDimensionV1::D1024 => EmbeddingDimension::D1024,
        EmbeddingDimensionV1::D2048 => EmbeddingDimension::D2048,
    };
    let response = match &request.corpus {
        EmbeddingCorpusV1::Text { items } => {
            let texts: Vec<_> = items.iter().map(|item| item.text.as_str()).collect();
            voyage.embed_texts(&texts, mode, dimension).await?
        }
        EmbeddingCorpusV1::Contextual { documents } => {
            let texts: Vec<Vec<&str>> = documents
                .iter()
                .map(|document| {
                    document
                        .chunks
                        .iter()
                        .map(|chunk| chunk.text.as_str())
                        .collect()
                })
                .collect();
            let response = voyage.embed_contextual(&texts, mode, dimension).await?;
            Metered {
                value: response.value.into_iter().flatten().collect(),
                total_tokens: response.total_tokens,
            }
        }
    };
    assemble(request, tenant, budget, response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use truth_domain::knowledge_model::KnowledgeScopeV1;
    use truth_domain::vector_embedding_contract::{
        EmbeddingModelV1, EmbeddingProfileV1, EmbeddingTextV1,
    };

    #[test]
    fn exact_profile_input_identity_and_metered_cost() {
        let request = EmbeddingRequestV1 {
            scope: KnowledgeScopeV1 {
                tenant_id: "tenant".into(),
                site_key: "catalog".into(),
                topic_key: "tables".into(),
            },
            profile: EmbeddingProfileV1 {
                model: EmbeddingModelV1::Voyage4Large,
                dimension: EmbeddingDimensionV1::D256,
                mode: EmbeddingModeV1::Peer,
            },
            corpus: EmbeddingCorpusV1::Text {
                items: vec![EmbeddingTextV1 {
                    key: "one".into(),
                    text: "Стол".into(),
                    source: None,
                }],
            },
        };
        let mut budget = EmbeddingBudget {
            tariff: ModelTariff {
                model: "voyage-4-large".into(),
                max_tokens_per_request: 100,
                usd_micros_per_million_tokens: 100_000,
            },
            max_cost_usd_micros: 10,
        };
        let response = |tokens, count| Metered {
            value: vec![vec![0.1; 256]; count],
            total_tokens: tokens,
        };
        assert_eq!(budget.maximum_cost(&request, "tenant").unwrap(), 10);
        let result = assemble(&request, "tenant", &budget, response(7, 1)).unwrap();
        assert_eq!(result.total_tokens, 7);
        assert_eq!(result.cost_usd_micros, 1);
        assert_eq!(result.embeddings.items[0].identity.key, "one");
        assert!(assemble(&request, "tenant", &budget, response(101, 1)).is_err());
        assert!(assemble(&request, "tenant", &budget, response(7, 2)).is_err());
        budget.max_cost_usd_micros = 9;
        assert!(budget.maximum_cost(&request, "tenant").is_err());
        budget.max_cost_usd_micros = 10;
        budget.tariff.model = "voyage-4".into();
        assert!(budget.maximum_cost(&request, "tenant").is_err());
    }
}
