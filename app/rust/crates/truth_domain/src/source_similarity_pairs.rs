use operation_protocol::{Operation, OperationContract, OperationRef};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    knowledge_model::KnowledgeScopeV1,
    vector_embedding_contract::{EmbeddingFailureV1, EmbeddingIdentityV1, EmbeddingProfileV1},
    vector_similarity::{
        AnalyzeSourceMatrix, MatrixMemberLineageV1, SimilarityPolicyV1, SourceMatrixPairV1,
        SourceMatrixReadV1, SourceMatrixReportV1, SourceMatrixRequestV1, SourceMatrixSelectionV1,
    },
};

const MAX_RETURNED_PAIRS: usize = 32;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceSimilarityPairsV2 {
    pub scope: KnowledgeScopeV1,
    pub profile: EmbeddingProfileV1,
    pub policy: SimilarityPolicyV1,
    pub identities: Vec<EmbeddingIdentityV1>,
    pub lineage: Vec<MatrixMemberLineageV1>,
    pub compared_pairs: usize,
    pub matching_pairs: usize,
    pub returned_pair_limit: usize,
    pub pairs: Vec<SourceMatrixPairV1>,
    pub read_analysis: SourceMatrixReadV1,
}

pub struct AnalyzeSourcePairs;

impl Operation for AnalyzeSourcePairs {
    type Input = SourceMatrixRequestV1;
    type Output = SourceSimilarityPairsV2;
    type Failure = EmbeddingFailureV1;

    fn contract() -> OperationContract {
        let mut contract = AnalyzeSourceMatrix::contract();
        contract.reference = OperationRef {
            id: "knowledge.source_vectors.analyze".into(),
            revision: 2,
        };
        for schema in contract.outputs.values_mut() {
            schema.id = "knowledge.source_similarity_pairs".into();
        }
        contract
    }
}

impl SourceSimilarityPairsV2 {
    pub fn from_matrix(report: &SourceMatrixReportV1) -> Self {
        let threshold = f64::from(report.policy.threshold_bps) / 10_000.0;
        let mut pairs: Vec<_> = report
            .pairs
            .iter()
            .filter(|pair| pair.cosine >= threshold)
            .cloned()
            .collect();
        pairs.sort_by(|a, b| {
            b.cosine
                .total_cmp(&a.cosine)
                .then_with(|| a.left.cmp(&b.left))
                .then_with(|| a.right.cmp(&b.right))
        });
        let matching_pairs = pairs.len();
        pairs.truncate(MAX_RETURNED_PAIRS);
        Self {
            scope: report.scope.clone(),
            profile: report.profile,
            policy: report.policy,
            identities: report.identities.clone(),
            lineage: report.lineage.clone(),
            compared_pairs: report.compared_pairs,
            matching_pairs,
            returned_pair_limit: MAX_RETURNED_PAIRS,
            pairs,
            read_analysis: SourceMatrixReadV1 {
                scope: report.scope.clone(),
                selection: SourceMatrixSelectionV1::Exact {
                    analysis_revision: report.analysis_revision.clone(),
                },
            },
        }
    }
}
