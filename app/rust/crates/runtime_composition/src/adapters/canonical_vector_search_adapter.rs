//! Qdrant/Voyage retrieval implementation for canonical concept suggestions.
//! It discovers candidates; it does not assign mappings or verify Truth.

use async_trait::async_trait;
use primitives::errors::DomainError;
use seo_domain::canonical_mapping::CanonicalVectorCandidate;
use seo_domain::knowledge_operations::{
    CandidateGroupV1, CandidateHitV1, CandidateMatchesV1, CandidateQueryV1, CandidateRankingV1,
    MAX_CANONICAL_CANDIDATES,
};
use seo_ports::{knowledge::CanonicalVectorLookup, CanonicalVectorSearchPort};

use super::semantic_search_adapter::{self, SearchResultRecord, VoyageSearchSurface};

pub struct CanonicalVectorSearchAdapter;

fn env_flag(name: &str) -> bool {
    std::env::var(name).ok().is_some_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

fn canonical_candidate_text(record: &SearchResultRecord) -> String {
    ["label_ru", "aliases", "concept_key", "entity_key"]
        .into_iter()
        .filter_map(|key| record.payload.get(key))
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(" ")
}

fn canonical_candidate(record: SearchResultRecord) -> CanonicalVectorCandidate {
    let key = record
        .payload
        .get("concept_key")
        .or_else(|| record.payload.get("entity_key"))
        .cloned()
        .filter(|key| !key.trim().is_empty());
    CanonicalVectorCandidate {
        canonical_key: key,
        score: record.score,
    }
}

/// Strict provider implementation for the new operation. The caller must own
/// the separate Temporal admission and provider budget before invoking this
/// method. This never changes the legacy optional retrieval contract.
impl CanonicalVectorSearchAdapter {
    pub async fn execute_candidate_search(
        &self,
        query: &CandidateQueryV1,
    ) -> Result<CandidateMatchesV1, DomainError> {
        query
            .validate()
            .map_err(|error| DomainError::ValidationFailure {
                message: error.to_string(),
            })?;
        let collection = std::env::var("VOYAGE_CANONICAL_COLLECTION")
            .unwrap_or_else(|_| "kb_canonical_4".to_string());
        let embedding_model =
            semantic_search_adapter::env_voyage_model(VoyageSearchSurface::Standard);
        let mut output = CandidateMatchesV1 {
            collection,
            embedding_model,
            groups: Vec::new(),
        };
        output
            .validate()
            .map_err(|error| DomainError::ValidationFailure {
                message: error.to_string(),
            })?;
        for text in &query.texts {
            let mut records = semantic_search_adapter::search_by_text_with_model(
                text,
                &output.collection,
                MAX_CANONICAL_CANDIDATES as u64,
                VoyageSearchSurface::Standard,
                output.embedding_model.clone(),
            )
            .await
            .map_err(|error| DomainError::InfraUnavailable {
                message: format!("knowledge.vector_candidates.search stage=dense: {error}"),
            })?;
            let ranking = if records.len() > 1 {
                for record in &mut records {
                    if record
                        .payload
                        .get("retrieval_text")
                        .is_none_or(|value| value.trim().is_empty())
                    {
                        let value = canonical_candidate_text(record);
                        if value.trim().is_empty() {
                            return Err(DomainError::ContractViolation {
                                message: "knowledge candidate lacks rerank text".into(),
                            });
                        }
                        record.payload.insert("retrieval_text".into(), value);
                    }
                }
                let expected = records.len().min(3);
                records = semantic_search_adapter::rerank_records(text, records, Some(3))
                    .await
                    .map_err(|error| DomainError::InfraUnavailable {
                        message: format!(
                            "knowledge.vector_candidates.search stage=rerank: {error}"
                        ),
                    })?;
                if records.len() != expected {
                    return Err(DomainError::ContractViolation {
                        message: "knowledge rerank result count differs from the requested top-k"
                            .into(),
                    });
                }
                CandidateRankingV1::Reranked
            } else {
                CandidateRankingV1::Dense
            };
            output
                .groups
                .push(strict_candidate_group(text, ranking, records)?);
        }
        output
            .validate_for(query)
            .map_err(|error| DomainError::ContractViolation {
                message: error.to_string(),
            })?;
        Ok(output)
    }
}

fn strict_candidate_group(
    text: &str,
    ranking: CandidateRankingV1,
    records: Vec<SearchResultRecord>,
) -> Result<CandidateGroupV1, DomainError> {
    let candidates = records
        .into_iter()
        .map(|record| {
            let candidate = canonical_candidate(record);
            let canonical_key =
                candidate
                    .canonical_key
                    .ok_or_else(|| DomainError::ContractViolation {
                        message: "knowledge candidate has no canonical identity".into(),
                    })?;
            Ok(CandidateHitV1 {
                canonical_key,
                score: candidate.score,
            })
        })
        .collect::<Result<Vec<_>, DomainError>>()?;
    Ok(CandidateGroupV1 {
        text: text.to_owned(),
        ranking,
        candidates,
    })
}

#[async_trait]
impl CanonicalVectorSearchPort for CanonicalVectorSearchAdapter {
    async fn search_canonical_concepts(
        &self,
        raw_text: &str,
    ) -> Result<CanonicalVectorLookup, DomainError> {
        let canonical_required = env_flag("CANONICAL_VECTOR_RETRIEVAL_REQUIRED");
        let rerank_required = env_flag("VOYAGE_RERANK_REQUIRED");
        if std::env::var("VOYAGE_API_KEY").is_err() {
            if canonical_required {
                return Err(DomainError::InfraUnavailable {
                    message:
                        "canonical vector retrieval is required, but VOYAGE_API_KEY is not set"
                            .to_string(),
                });
            }
            return Ok(CanonicalVectorLookup::Unavailable);
        }
        let collection = std::env::var("VOYAGE_CANONICAL_COLLECTION")
            .unwrap_or_else(|_| "kb_canonical_4".to_string());
        let mut results = match semantic_search_adapter::search_by_text_with_surface(
            raw_text,
            &collection,
            5,
            VoyageSearchSurface::Standard,
        )
        .await
        {
            Ok(results) => results,
            Err(err) if canonical_required => {
                return Err(DomainError::InfraUnavailable {
                    message: format!(
                        "canonical vector retrieval is required, but `{collection}` search failed: {err}"
                    ),
                });
            }
            Err(_) => return Ok(CanonicalVectorLookup::Unavailable),
        };
        if results.is_empty() {
            return Ok(CanonicalVectorLookup::Candidates(Vec::new()));
        }
        for record in &mut results {
            if !record.payload.contains_key("retrieval_text") {
                let text = canonical_candidate_text(record);
                if !text.trim().is_empty() {
                    record.payload.insert("retrieval_text".to_string(), text);
                }
            }
        }
        let candidates =
            match semantic_search_adapter::rerank_records(raw_text, results.clone(), Some(3)).await
            {
                Ok(reranked) if !reranked.is_empty() => reranked,
                Err(err) if rerank_required => {
                    return Err(DomainError::InfraUnavailable {
                        message: format!(
                            "canonical vector retrieval requires rerank, but rerank failed: {err}"
                        ),
                    });
                }
                _ => results,
            };
        Ok(CanonicalVectorLookup::Candidates(
            candidates.into_iter().map(canonical_candidate).collect(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn strict_candidate_group_never_converts_missing_identity_to_empty_search() {
        let missing = SearchResultRecord {
            entity_key: "point".into(),
            score: 0.99,
            payload: BTreeMap::new(),
        };
        assert!(strict_candidate_group("query", CandidateRankingV1::Dense, vec![missing]).is_err());
        assert!(
            strict_candidate_group("query", CandidateRankingV1::Dense, Vec::new())
                .unwrap()
                .candidates
                .is_empty()
        );
    }

    #[test]
    fn vector_candidate_keeps_identity_and_score_without_truth_status() {
        let record = SearchResultRecord {
            entity_key: "qdrant-point".into(),
            score: 0.93,
            payload: BTreeMap::from([
                ("concept_key".into(), "canonical:passport".into()),
                ("label_ru".into(), "Паспорт".into()),
            ]),
        };
        assert_eq!(
            canonical_candidate(record),
            CanonicalVectorCandidate {
                canonical_key: Some("canonical:passport".into()),
                score: 0.93,
            }
        );
    }
}
