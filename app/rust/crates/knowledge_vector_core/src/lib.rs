//! Narrow independent Knowledge retrieval effect. No SEO runtime, database,
//! Temporal SDK or provider retries. The native caller must own admission,
//! the worst-case provider budget and the durable one-dispatch fence.
use std::collections::BTreeMap;

use anyhow::{ensure, Context, Result};
use truth_domain::vector_candidates_contract::{
    valid_canonical_key, CandidateGroupV1, CandidateHitV1, CandidateMatchesV1, CandidateQueryV1,
    CandidateRankingV1, MAX_CANONICAL_CANDIDATES,
};
use voyage_api::single_request::SingleRequestVoyage;

pub mod budget;
pub mod embedding;
pub mod embedding_reuse;
pub mod embedding_storage;
pub mod entity_retrieval;
pub mod multimodal_compute;
pub mod multimodal_storage;
pub mod rerank;
pub mod source_retrieval;

pub struct SearchConfig<'a> {
    pub qdrant_url: &'a str,
    pub collection: &'a str,
    pub embedding_model: &'a str,
    pub rerank_model: &'a str,
    pub voyage_api_key: &'a str,
}

struct Candidate {
    hit: CandidateHitV1,
    document: String,
}

fn candidate_from_payload(
    payload: &BTreeMap<String, String>,
    score: f32,
) -> Result<Option<Candidate>> {
    // The historical readiness probe is not a canonical candidate.
    if payload.get("entity_type").map(String::as_str) == Some("retrieval_contract_probe") {
        return Ok(None);
    }
    let entity_key = payload.get("entity_key").context("missing entity key")?;
    ensure!(
        !entity_key.trim().is_empty()
            && payload
                .get("entity_type")
                .is_some_and(|kind| !kind.trim().is_empty()),
        "knowledge candidate lacks typed identity"
    );
    let canonical_key = payload.get("concept_key").unwrap_or(entity_key).clone();
    ensure!(
        valid_canonical_key(&canonical_key) && (0.0..=1.0).contains(&score),
        "knowledge candidate has invalid identity or score"
    );
    let document = payload
        .get("retrieval_text")
        .filter(|text| !text.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| {
            ["label_ru", "aliases", "concept_key", "entity_key"]
                .into_iter()
                .filter_map(|key| payload.get(key).map(String::as_str))
                .collect::<Vec<_>>()
                .join(" ")
        });
    Ok(Some(Candidate {
        hit: CandidateHitV1 {
            canonical_key,
            score,
        },
        document,
    }))
}

/// At most one embedding and one rerank per input text. The Qdrant read
/// is separate; this bound counts paid Voyage requests only.
pub fn max_paid_requests(query: &CandidateQueryV1) -> Result<u32> {
    Ok(query.max_paid_requests()?)
}

/// Metered result for durable owner receipt. Never returned on incomplete
/// retrieval, unknown provider outcome or exceeded authorized ceiling.
pub struct MeteredSearch {
    pub matches: CandidateMatchesV1,
    pub usage: budget::SearchUsage,
}

pub async fn execute_admitted_search(
    query: &CandidateQueryV1,
    config: &SearchConfig<'_>,
    admission: &budget::SearchBudget,
) -> Result<MeteredSearch> {
    let mut meter = admission.prepare(query, config.embedding_model, config.rerank_model)?;
    let mut output = CandidateMatchesV1 {
        collection: config.collection.to_owned(),
        embedding_model: config.embedding_model.to_owned(),
        groups: Vec::new(),
    };
    output.validate()?;
    let voyage = SingleRequestVoyage::new(
        config.voyage_api_key,
        config.embedding_model,
        config.rerank_model,
    )?;
    let qdrant = vector_qdrant::connect_qdrant(config.qdrant_url)
        .await
        .map_err(|_| anyhow::anyhow!("knowledge Qdrant connection failed"))?;
    for text in &query.texts {
        meter.before_embedding()?;
        let embedding = voyage
            .embed_query(text)
            .await
            .context("knowledge embedding")?;
        meter.record_embedding(embedding.total_tokens)?;
        let points = vector_qdrant::search_dense(
            &qdrant,
            config.collection,
            embedding.value,
            MAX_CANONICAL_CANDIDATES as u64,
            None,
        )
        .await
        .map_err(|_| anyhow::anyhow!("knowledge Qdrant search failed"))?;
        ensure!(
            points.len() <= MAX_CANONICAL_CANDIDATES,
            "knowledge dense result exceeds requested limit"
        );
        let mut candidates = Vec::new();
        for point in points {
            if let Some(candidate) = candidate_from_payload(
                &vector_qdrant::scored_point_payload_map(&point),
                point.score,
            )? {
                candidates.push(candidate);
            }
        }
        let dense = CandidateGroupV1 {
            text: text.clone(),
            ranking: CandidateRankingV1::Dense,
            candidates: candidates
                .iter()
                .map(|candidate| candidate.hit.clone())
                .collect(),
        };
        // Validate ALL dense candidates before paid rerank, including those
        // which would otherwise be silently dropped from the returned top-k.
        let mut preflight = output.clone();
        preflight.groups.push(dense.clone());
        preflight.validate()?;
        let group = if candidates.len() > 1 {
            let documents = candidates
                .iter()
                .map(|candidate| candidate.document.as_str())
                .collect::<Vec<_>>();
            meter.before_rerank()?;
            let entries = voyage
                .rerank(text, &documents, candidates.len().min(3))
                .await
                .context("knowledge rerank")?;
            meter.record_rerank(entries.total_tokens)?;
            CandidateGroupV1 {
                text: text.clone(),
                ranking: CandidateRankingV1::Reranked,
                candidates: entries
                    .value
                    .into_iter()
                    .map(|entry| CandidateHitV1 {
                        canonical_key: candidates[entry.index].hit.canonical_key.clone(),
                        score: entry.relevance_score,
                    })
                    .collect(),
            }
        } else {
            dense
        };
        output.groups.push(group);
    }
    output.validate_for(query)?;
    Ok(MeteredSearch {
        matches: output,
        usage: meter.finish()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_typed_candidates_not_probes_or_malformed_records() {
        let mut payload = BTreeMap::from([
            ("entity_key".into(), "passport".into()),
            ("entity_type".into(), "concept".into()),
            ("label_ru".into(), "Паспорт".into()),
        ]);
        let hit = candidate_from_payload(&payload, 0.9).unwrap().unwrap();
        assert_eq!(hit.hit.canonical_key, "passport");
        assert_eq!(hit.document, "Паспорт passport");
        payload.insert("concept_key".into(), "candidate:unknown".into());
        assert!(candidate_from_payload(&payload, 0.9).is_err());
        payload.remove("concept_key");
        assert!(candidate_from_payload(&payload, f32::NAN).is_err());
        payload.remove("entity_key");
        assert!(candidate_from_payload(&payload, 0.9).is_err());
        payload.insert("entity_type".into(), "retrieval_contract_probe".into());
        assert!(candidate_from_payload(&payload, 0.9).unwrap().is_none());
    }

    #[test]
    fn paid_request_ceiling_is_derived_from_exact_input() {
        let mut query = CandidateQueryV1 {
            texts: vec!["passport".into(), "fee".into()],
        };
        assert_eq!(max_paid_requests(&query).unwrap(), 4);
        query.texts.push("fee".into());
        assert!(max_paid_requests(&query).is_err());
    }
}
