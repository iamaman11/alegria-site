//! Provider-free Knowledge retrieval contract shared by the independent
//! vector owner and semantic enrichment. No provider or SEO runtime imports.
use std::collections::BTreeSet;

use operation_protocol::{Operation, OperationContract};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::verified_support_contract::{contract, KnowledgeFailureV1};

// A single invocation may issue at most this many provider queries; the
// existing retrieval policy searches five candidates and reranks up to three.
pub const MAX_CANONICAL_QUERY_TEXTS: usize = 32;
pub const MAX_CANONICAL_CANDIDATES: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CandidateQueryV1 {
    #[schemars(length(min = 1, max = MAX_CANONICAL_QUERY_TEXTS), extend("uniqueItems" = true))]
    pub texts: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CandidateRankingV1 {
    Dense,
    Reranked,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CandidateHitV1 {
    pub canonical_key: String,
    pub score: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CandidateGroupV1 {
    pub text: String,
    pub ranking: CandidateRankingV1,
    pub candidates: Vec<CandidateHitV1>,
}

/// Provider identity is diagnostic metadata, not a claim that external input
/// has been authenticated. The actual owner receipt must pin this payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CandidateMatchesV1 {
    pub collection: String,
    pub embedding_model: String,
    pub groups: Vec<CandidateGroupV1>,
}

pub struct SearchCanonicalVectorCandidates;

impl Operation for SearchCanonicalVectorCandidates {
    type Input = CandidateQueryV1;
    type Output = CandidateMatchesV1;
    type Failure = KnowledgeFailureV1;

    fn contract() -> OperationContract {
        contract(
            "knowledge.vector_candidates.search",
            "knowledge_vector",
            &[("query", "knowledge.candidate_query")],
            ("matches", "knowledge.candidate_matches"),
            Some("knowledge.vector_candidates.search"),
        )
    }
}

pub fn valid_candidate_text(value: &str) -> bool {
    !value.trim().is_empty() && !value.contains('\0')
}

fn valid_identity(value: &str) -> bool {
    valid_candidate_text(value) && value == value.trim() && !value.chars().any(char::is_control)
}

pub fn valid_canonical_key(value: &str) -> bool {
    valid_identity(value) && !value.starts_with("candidate:")
}

impl CandidateQueryV1 {
    /// Worst-case paid calls: one embedding and at most one rerank per text.
    /// This does not attest provider pricing or authorize a send.
    pub fn max_paid_requests(&self) -> Result<u32, KnowledgeFailureV1> {
        self.validate()?;
        Ok(2 * self.texts.len() as u32)
    }

    pub fn validate(&self) -> Result<(), KnowledgeFailureV1> {
        let mut texts = BTreeSet::new();
        if self.texts.is_empty()
            || self.texts.len() > MAX_CANONICAL_QUERY_TEXTS
            || self
                .texts
                .iter()
                .any(|text| !valid_candidate_text(text) || !texts.insert(text.as_str()))
        {
            return Err(KnowledgeFailureV1::InvalidQuery);
        }
        Ok(())
    }
}

impl CandidateMatchesV1 {
    pub fn validate(&self) -> Result<(), KnowledgeFailureV1> {
        if !valid_identity(&self.collection)
            || !valid_identity(&self.embedding_model)
            || self.groups.len() > MAX_CANONICAL_QUERY_TEXTS
        {
            return Err(KnowledgeFailureV1::InvalidMatches);
        }
        let mut texts = BTreeSet::new();
        for group in &self.groups {
            let mut keys = BTreeSet::new();
            if !valid_candidate_text(&group.text)
                || !texts.insert(group.text.as_str())
                || group.candidates.len() > MAX_CANONICAL_CANDIDATES
                || group.candidates.iter().any(|hit| {
                    !valid_canonical_key(&hit.canonical_key)
                        || !(0.0..=1.0).contains(&hit.score)
                        || !keys.insert(hit.canonical_key.as_str())
                })
                || group
                    .candidates
                    .windows(2)
                    .any(|pair| pair[0].score < pair[1].score)
            {
                return Err(KnowledgeFailureV1::InvalidMatches);
            }
        }
        Ok(())
    }

    pub fn validate_for(&self, query: &CandidateQueryV1) -> Result<(), KnowledgeFailureV1> {
        query.validate()?;
        self.validate()?;
        if self
            .groups
            .iter()
            .map(|group| &group.text)
            .ne(query.texts.iter())
        {
            return Err(KnowledgeFailureV1::InvalidMatches);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use operation_protocol::{EffectId, IdempotencyPolicy};

    #[test]
    fn search_contract_is_independent_and_effectful() {
        let operation = SearchCanonicalVectorCandidates::contract();
        assert_eq!(operation.inputs.len(), 1);
        assert_eq!(operation.outputs.len(), 1);
        assert_eq!(
            operation.effects,
            BTreeSet::from([EffectId::from("knowledge.vector_candidates.search")])
        );
        assert_eq!(operation.idempotency, IdempotencyPolicy::AtMostOnce);
        assert!(operation.invalidates.is_empty());
    }

    #[test]
    fn query_validation_does_not_require_a_semantic_mapping() {
        let mut query = CandidateQueryV1 {
            texts: vec!["independent candidate".into()],
        };
        assert!(query.validate().is_ok());
        query.texts.push(query.texts[0].clone());
        assert_eq!(query.validate(), Err(KnowledgeFailureV1::InvalidQuery));
    }

    #[test]
    fn search_result_must_match_exact_query_without_invented_keys() {
        let query = CandidateQueryV1 {
            texts: vec!["passport".into()],
        };
        let mut matches = CandidateMatchesV1 {
            collection: "kb_canonical_4".into(),
            embedding_model: "voyage-4-large".into(),
            groups: vec![CandidateGroupV1 {
                text: "passport".into(),
                ranking: CandidateRankingV1::Dense,
                candidates: vec![CandidateHitV1 {
                    canonical_key: "passport".into(),
                    score: 0.9,
                }],
            }],
        };
        assert!(matches.validate_for(&query).is_ok());
        matches.groups[0].candidates[0].canonical_key = "candidate:unknown".into();
        assert_eq!(
            matches.validate_for(&query),
            Err(KnowledgeFailureV1::InvalidMatches)
        );
        matches.groups[0].candidates.clear();
        assert!(matches.validate_for(&query).is_ok());
        matches.groups[0].text = "different".into();
        assert_eq!(
            matches.validate_for(&query),
            Err(KnowledgeFailureV1::InvalidMatches)
        );
    }
}
