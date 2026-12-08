//! Independent metered relevance ordering. Admission and durable confirmation
//! belong to the native effect owner; this adapter never retries or reads Qdrant.
use anyhow::{ensure, Result};
use truth_domain::vector_rerank::{RerankRequestV1, RerankResultV1};
use voyage_api::single_request::SingleRequestVoyage;
use voyage_api::{Metered, VoyageRerankEntry};

use crate::budget::ModelTariff;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RerankBudget {
    pub tariff: ModelTariff,
    pub max_cost_usd_micros: u64,
}

impl RerankBudget {
    pub fn maximum_cost(&self, request: &RerankRequestV1, tenant: &str) -> Result<u64> {
        request.validate(tenant)?;
        ensure!(
            request.model.id() == self.tariff.model,
            "rerank model differs from installed tariff"
        );
        let cost = self.tariff.cost(self.tariff.max_tokens_per_request)?;
        ensure!(cost <= self.max_cost_usd_micros, "rerank budget exceeded");
        Ok(cost)
    }
}

pub struct MeteredRerank {
    pub ranking: RerankResultV1,
    pub total_tokens: u64,
    pub cost_usd_micros: u64,
}

fn assemble(
    request: &RerankRequestV1,
    tenant: &str,
    budget: &RerankBudget,
    response: Metered<Vec<VoyageRerankEntry>>,
) -> Result<MeteredRerank> {
    budget.maximum_cost(request, tenant)?;
    let cost = budget.tariff.cost(response.total_tokens)?;
    let scores = response
        .value
        .into_iter()
        .map(|entry| (entry.index, entry.relevance_score))
        .collect::<Vec<_>>();
    Ok(MeteredRerank {
        ranking: request.rank(&scores, tenant)?,
        total_tokens: response.total_tokens,
        cost_usd_micros: cost,
    })
}

pub async fn execute_admitted_rerank(
    request: &RerankRequestV1,
    tenant: &str,
    api_key: &str,
    budget: &RerankBudget,
) -> Result<MeteredRerank> {
    budget.maximum_cost(request, tenant)?;
    let voyage = SingleRequestVoyage::new(api_key, "voyage-4", request.model.id())?;
    let documents = request
        .documents
        .iter()
        .map(|doc| doc.text.as_str())
        .collect::<Vec<_>>();
    let response = voyage
        .rerank(&request.query, &documents, documents.len())
        .await?;
    assemble(request, tenant, budget, response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use truth_domain::knowledge_model::KnowledgeScopeV1;
    use truth_domain::vector_rerank::{RerankDocumentV1, RerankModelV1};

    #[test]
    fn metering_and_provider_indexes_are_checked_against_exact_request() {
        let request = RerankRequestV1 {
            scope: KnowledgeScopeV1 {
                tenant_id: "tenant".into(),
                site_key: "catalog".into(),
                topic_key: "chairs".into(),
            },
            model: RerankModelV1::Rerank3Lite,
            query: "Chair warranty".into(),
            documents: vec![RerankDocumentV1 {
                key: "manual".into(),
                text: "Two years".into(),
                source: None,
            }],
        };
        let mut budget = RerankBudget {
            tariff: ModelTariff {
                model: "rerank-3-lite".into(),
                max_tokens_per_request: 100,
                usd_micros_per_million_tokens: 100_000,
            },
            max_cost_usd_micros: 10,
        };
        let response = |tokens, index| Metered {
            total_tokens: tokens,
            value: vec![VoyageRerankEntry {
                index,
                relevance_score: 0.8,
                document: None,
            }],
        };
        let result = assemble(&request, "tenant", &budget, response(7, 0)).unwrap();
        assert_eq!(result.total_tokens, 7);
        assert_eq!(result.cost_usd_micros, 1);
        assert_eq!(result.ranking.ranked[0].key, "manual");
        assert!(assemble(&request, "tenant", &budget, response(101, 0)).is_err());
        assert!(assemble(&request, "tenant", &budget, response(7, 1)).is_err());
        budget.max_cost_usd_micros = 9;
        assert!(budget.maximum_cost(&request, "tenant").is_err());
        budget.max_cost_usd_micros = 10;
        budget.tariff.model = "rerank-3".into();
        assert!(budget.maximum_cost(&request, "tenant").is_err());
    }
}
