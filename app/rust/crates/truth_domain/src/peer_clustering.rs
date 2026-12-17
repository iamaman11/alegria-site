use operation_protocol::{Operation, OperationContract, OwnerPureOperation};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    knowledge_model::KnowledgeScopeV1,
    vector_embedding_contract::{
        EmbeddingFailureV1 as Failure, EmbeddingIdentityV1, EmbeddingModeV1, EmbeddingProfileV1,
        EmbeddingSetV1, MAX_EMBEDDING_ITEMS,
    },
    vector_similarity::{analyze_peer_similarity, SimilarityPairV1, SimilarityPolicyV1},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PeerClusterPolicyV1 {
    #[schemars(range(max = 10000))]
    pub threshold_bps: u16,
    #[schemars(range(min = 2, max = MAX_EMBEDDING_ITEMS))]
    pub min_group_size: u16,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PeerClusteringInputV1 {
    pub embeddings: EmbeddingSetV1,
    pub policy: PeerClusterPolicyV1,
}

impl PeerClusteringInputV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        self.embeddings.validate(tenant)?;
        if self.embeddings.profile.mode != EmbeddingModeV1::Peer
            || self.policy.threshold_bps > 10_000
            || !(2..=MAX_EMBEDDING_ITEMS).contains(&usize::from(self.policy.min_group_size))
        {
            return Err(Failure::InvalidProfile);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PeerClusterV1 {
    pub members: Vec<String>,
    pub pairwise_cosines: Vec<SimilarityPairV1>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PeerClusterReportV1 {
    pub scope: KnowledgeScopeV1,
    pub profile: EmbeddingProfileV1,
    pub set_version: String,
    pub analysis_version: String,
    pub policy: PeerClusterPolicyV1,
    pub identities: Vec<EmbeddingIdentityV1>,
    pub groups: Vec<PeerClusterV1>,
    pub ungrouped: Vec<String>,
}

pub struct ClusterPeers;

impl Operation for ClusterPeers {
    type Input = PeerClusteringInputV1;
    type Output = PeerClusterReportV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        crate::verified_support_contract::contract(
            "knowledge.peers.cluster",
            "semantic_extraction",
            &[("input", "knowledge.peer_clustering_input")],
            ("output", "knowledge.peer_cluster_report"),
            None,
        )
    }
}

impl OwnerPureOperation for ClusterPeers {
    fn evaluate(input: &Self::Input) -> Result<Self::Output, Self::Failure> {
        input.validate(&input.embeddings.scope.tenant_id)?;
        let mut ordered: Vec<_> = input.embeddings.items.iter().collect();
        ordered.sort_by(|a, b| a.identity.key.cmp(&b.identity.key));
        let set_version = version(&(
            "knowledge.peer_set@1",
            &input.embeddings.scope,
            input.embeddings.profile,
            &ordered,
        ))?;
        let analysis_version = version(&("knowledge.peers.cluster@1", &set_version, input.policy))?;
        let report = analyze_peer_similarity(
            &input.embeddings,
            &input.embeddings.scope.tenant_id,
            SimilarityPolicyV1 {
                threshold_bps: input.policy.threshold_bps,
            },
        )?;
        let mut groups = Vec::new();
        let mut ungrouped = Vec::new();
        for members in report.groups {
            if members.len() >= usize::from(input.policy.min_group_size) {
                let pairwise_cosines = report
                    .pairs
                    .iter()
                    .filter(|pair| {
                        members.binary_search(&pair.left).is_ok()
                            && members.binary_search(&pair.right).is_ok()
                    })
                    .cloned()
                    .collect();
                groups.push(PeerClusterV1 {
                    members,
                    pairwise_cosines,
                });
            } else {
                ungrouped.extend(members);
            }
        }
        ungrouped.sort();
        Ok(PeerClusterReportV1 {
            scope: report.scope,
            profile: report.profile,
            set_version,
            analysis_version,
            policy: input.policy,
            identities: report.identities,
            groups,
            ungrouped,
        })
    }
}

fn version(value: &impl Serialize) -> Result<String, Failure> {
    let bytes = serde_json::to_vec(value).map_err(|_| Failure::ReceiptInvalid)?;
    Ok(blake3::hash(&bytes).to_hex().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vector_embedding_contract::{
        EmbeddedItemV1, EmbeddingDimensionV1, EmbeddingModelV1,
    };

    #[derive(Deserialize)]
    struct Holdout {
        peers: Vec<(String, String, Vec<f32>)>,
    }

    #[test]
    fn holdout_groups_and_outliers_are_reproducible() {
        let holdout: Holdout = crate::operation_owner_schema_json::decode_stage_three_read(
            include_bytes!("../../vector_qdrant/tests/stage3/corpus.json"),
        )
        .unwrap();
        let mut input = PeerClusteringInputV1 {
            embeddings: EmbeddingSetV1 {
                scope: KnowledgeScopeV1 {
                    tenant_id: "holdout".into(),
                    site_key: "north".into(),
                    topic_key: "charging".into(),
                },
                profile: EmbeddingProfileV1 {
                    model: EmbeddingModelV1::Voyage4,
                    dimension: EmbeddingDimensionV1::D256,
                    mode: EmbeddingModeV1::Peer,
                },
                items: holdout
                    .peers
                    .into_iter()
                    .map(|(key, text, mut vector)| {
                        vector.resize(256, 0.0);
                        EmbeddedItemV1 {
                            identity: EmbeddingIdentityV1 {
                                key,
                                text_hash: blake3::hash(text.as_bytes()).to_hex().to_string(),
                                source: None,
                                context: None,
                            },
                            vector,
                        }
                    })
                    .collect(),
            },
            policy: PeerClusterPolicyV1 {
                threshold_bps: 9500,
                min_group_size: 2,
            },
        };
        let report = ClusterPeers::evaluate(&input).unwrap();
        assert_eq!(report.groups.len(), 1);
        assert_eq!(report.groups[0].members, ["a", "b"]);
        assert_eq!(report.ungrouped, ["c", "d", "e"]);
        let pair = &report.groups[0].pairwise_cosines[0];
        let expected = 0.96_f64 / 0.96_f64.hypot(0.28);
        assert!((pair.cosine - expected).abs() < 1e-6);
        assert_eq!(report.groups[0].pairwise_cosines.len(), 1);
        assert_eq!(report.identities.len(), 5);
        assert!(input.validate("another-tenant").is_err());
        input.embeddings.items.reverse();
        assert_eq!(ClusterPeers::evaluate(&input).unwrap(), report);
        input.policy.min_group_size = 3;
        let outside = ClusterPeers::evaluate(&input).unwrap();
        assert_eq!(outside.ungrouped, ["a", "b", "c", "d", "e"]);
        assert_eq!(outside.set_version, report.set_version);
        assert_ne!(outside.analysis_version, report.analysis_version);
        input.policy.threshold_bps = 10_001;
        assert!(ClusterPeers::evaluate(&input).is_err());
    }
}
