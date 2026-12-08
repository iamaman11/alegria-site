//! Provider-free peer analysis of an explicitly supplied embedding set.
//! Similarity is advisory evidence, never verified Truth or proof of duplicate content.
use operation_protocol::{Operation, OperationContract, OwnerPureOperation};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::vector_embedding_contract::{
    EmbeddedItemV1, EmbeddingFailureV1, EmbeddingIdentityV1, EmbeddingModeV1, EmbeddingProfileV1,
    EmbeddingSetV1,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SimilarityPolicyV1 {
    /// Minimum cosine similarity, in basis points of one.
    pub threshold_bps: u16,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SimilarityPairV1 {
    pub left: String,
    pub right: String,
    /// Signed cosine in [-1, 1], not probability or provider relevance.
    pub cosine: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SimilarityReportV1 {
    pub scope: crate::knowledge_model::KnowledgeScopeV1,
    pub profile: EmbeddingProfileV1,
    pub policy: SimilarityPolicyV1,
    pub identities: Vec<EmbeddingIdentityV1>,
    pub pairs: Vec<SimilarityPairV1>,
    /// Complete-link groups, including singleton items, in stable key order.
    pub groups: Vec<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SimilarityInputV1 {
    pub embeddings: EmbeddingSetV1,
    pub policy: SimilarityPolicyV1,
}

pub struct AnalyzePeerSimilarity;

impl Operation for AnalyzePeerSimilarity {
    type Input = SimilarityInputV1;
    type Output = SimilarityReportV1;
    type Failure = EmbeddingFailureV1;

    fn contract() -> OperationContract {
        crate::verified_support_contract::contract(
            "knowledge.vector_similarity.analyze",
            "semantic_extraction",
            &[
                ("embeddings", "knowledge.embedding_set"),
                ("policy", "knowledge.similarity_policy"),
            ],
            ("output", "knowledge.similarity_report"),
            None,
        )
    }
}

impl OwnerPureOperation for AnalyzePeerSimilarity {
    fn evaluate(input: &Self::Input) -> Result<Self::Output, Self::Failure> {
        analyze_peer_similarity(
            &input.embeddings,
            &input.embeddings.scope.tenant_id,
            input.policy,
        )
    }
}

fn cosine(left: &EmbeddedItemV1, right: &EmbeddedItemV1) -> f64 {
    let (dot, a, b) =
        left.vector
            .iter()
            .zip(&right.vector)
            .fold((0.0, 0.0, 0.0), |(dot, a, b), (&x, &y)| {
                let (x, y) = (f64::from(x), f64::from(y));
                (dot + x * y, a + x * x, b + y * y)
            });
    (dot / (a.sqrt() * b.sqrt())).clamp(-1.0, 1.0)
}

/// Deterministic greedy complete-link grouping. All pairs in a group must
/// meet the threshold; a chain of overlapping neighbors cannot bridge
/// unrelated items. This is not a globally optimal partition.
pub fn analyze_peer_similarity(
    set: &EmbeddingSetV1,
    tenant: &str,
    policy: SimilarityPolicyV1,
) -> Result<SimilarityReportV1, EmbeddingFailureV1> {
    set.validate(tenant)?;
    if set.profile.mode != EmbeddingModeV1::Peer || policy.threshold_bps > 10_000 {
        return Err(EmbeddingFailureV1::InvalidProfile);
    }
    let threshold = f64::from(policy.threshold_bps) / 10_000.0;
    let mut items: Vec<_> = set.items.iter().collect();
    items.sort_by(|a, b| a.identity.key.cmp(&b.identity.key));
    let mut scores = vec![vec![1.0; items.len()]; items.len()];
    let mut pairs = Vec::new();
    for (i, left) in items.iter().enumerate() {
        for (j, right) in items.iter().enumerate().skip(i + 1) {
            let score = cosine(left, right);
            scores[i][j] = score;
            scores[j][i] = score;
            if score >= threshold {
                pairs.push(SimilarityPairV1 {
                    left: left.identity.key.clone(),
                    right: right.identity.key.clone(),
                    cosine: score,
                });
            }
        }
    }
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for i in 0..items.len() {
        let matching = groups
            .iter_mut()
            .find(|group| group.iter().all(|&j| scores[i][j] >= threshold));
        match matching {
            Some(group) => group.push(i),
            None => groups.push(vec![i]),
        }
    }
    Ok(SimilarityReportV1 {
        scope: set.scope.clone(),
        profile: set.profile,
        policy,
        identities: items.iter().map(|item| item.identity.clone()).collect(),
        pairs,
        groups: groups
            .into_iter()
            .map(|group| {
                group
                    .into_iter()
                    .map(|i| items[i].identity.key.clone())
                    .collect()
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::knowledge_model::KnowledgeScopeV1;
    use crate::vector_embedding_contract::{EmbeddingDimensionV1, EmbeddingModelV1};

    fn item(key: &str, x: f32, y: f32) -> EmbeddedItemV1 {
        let mut vector = vec![0.0; 256];
        vector[0] = x;
        vector[1] = y;
        EmbeddedItemV1 {
            identity: EmbeddingIdentityV1 {
                key: key.into(),
                text_hash: blake3::hash(key.as_bytes()).to_hex().to_string(),
                source: None,
                context: None,
            },
            vector,
        }
    }

    fn set() -> EmbeddingSetV1 {
        EmbeddingSetV1 {
            scope: KnowledgeScopeV1 {
                tenant_id: "tenant".into(),
                site_key: "catalog".into(),
                topic_key: "furniture".into(),
            },
            profile: EmbeddingProfileV1 {
                model: EmbeddingModelV1::Voyage4Large,
                dimension: EmbeddingDimensionV1::D256,
                mode: EmbeddingModeV1::Peer,
            },
            items: vec![
                item("a", 1.0, 0.0),
                item("b", 1.0, 1.0),
                item("c", 0.0, 1.0),
                item("d", -1.0, 0.0),
            ],
        }
    }

    #[test]
    fn stable_groups_do_not_bridge_unrelated_neighbors() {
        let mut set = set();
        let policy = SimilarityPolicyV1 {
            threshold_bps: 7000,
        };
        let report = analyze_peer_similarity(&set, "tenant", policy).unwrap();
        assert_eq!(
            report.groups,
            vec![
                vec![String::from("a"), String::from("b")],
                vec![String::from("c")],
                vec![String::from("d")],
            ]
        );
        assert_eq!(report.pairs.len(), 2);
        assert_eq!(report.pairs[1].left, "b");
        assert_eq!(report.pairs[1].right, "c");
        set.items.reverse();
        assert_eq!(
            report,
            analyze_peer_similarity(&set, "tenant", policy).unwrap()
        );
    }

    #[test]
    fn refuses_wrong_scope_profile_threshold_and_invalid_vectors() {
        let mut set = set();
        let policy = SimilarityPolicyV1 {
            threshold_bps: 7000,
        };
        assert!(analyze_peer_similarity(&set, "other", policy).is_err());
        assert!(analyze_peer_similarity(
            &set,
            "tenant",
            SimilarityPolicyV1 {
                threshold_bps: 10_001,
            }
        )
        .is_err());
        set.profile.mode = EmbeddingModeV1::Query;
        assert!(analyze_peer_similarity(&set, "tenant", policy).is_err());
        set.profile.mode = EmbeddingModeV1::Peer;
        set.items[0].vector.fill(0.0);
        assert!(analyze_peer_similarity(&set, "tenant", policy).is_err());
    }
}
