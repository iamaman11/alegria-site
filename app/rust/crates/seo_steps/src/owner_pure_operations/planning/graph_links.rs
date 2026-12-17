use std::collections::{BTreeMap, BTreeSet};

use operation_protocol::{ArtifactSchema, Operation, OperationContract, OperationRef};
use projection_contracts::graph::{
    stage4::{is_route, lifecycle_key, market_key, page_addresses, DependencyInputV2},
    GraphCoverageV1, GraphEdgeV1, GraphEvidenceV1, GraphFailureV1, GraphNodeIdV1, GraphNodeKindV1,
    GraphRelationV1, GraphRevisionV1, GraphSimilarityPairV1, GraphSimilarityResultV1,
    GraphSimilaritySelectionV1, GraphSnapshotV1,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::graph_impact::ImpactPageV2;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LinkParagraphV2 {
    pub block_key: String,
    pub text: String,
    pub zone: LinkZoneV2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LinkZoneV2 {
    Body,
    RelatedReading,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LinkEligibilityV2 {
    Available,
    Withdrawn,
    Inaccessible,
    OtherMarket,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialLinkCandidateV2 {
    pub target: GraphNodeIdV1,
    pub eligibility: LinkEligibilityV2,
    pub topic: GraphNodeIdV1,
    pub anchor: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialLinkSelectionV2 {
    pub source: GraphNodeIdV1,
    pub paragraph: LinkParagraphV2,
    pub candidates: Vec<EditorialLinkCandidateV2>,
    pub max_proposals: u8,
    #[serde(default)]
    pub similarity: Option<GraphSimilarityResultV1>,
}

impl EditorialLinkSelectionV2 {
    pub fn validate(&self) -> Result<(), GraphFailureV1> {
        use GraphFailureV1 as F;
        if !(1..=16).contains(&self.max_proposals)
            || self.paragraph.block_key.trim().is_empty()
            || self.paragraph.block_key.len() > 128
            || self.paragraph.text.len() > 16_384
            || self.candidates.len() > 512
            || !self.source.valid()
            || self.source.kind != GraphNodeKindV1::PageRevision
        {
            return Err(F::InvalidQuery);
        }
        let mut seen = BTreeSet::new();
        for candidate in &self.candidates {
            if !candidate.target.valid()
                || !candidate.topic.valid()
                || candidate.target.kind != GraphNodeKindV1::PageRevision
                || candidate.topic.kind != GraphNodeKindV1::Topic
                || candidate.anchor.trim() != candidate.anchor
                || candidate.anchor.is_empty()
                || candidate.anchor.len() > 160
                || !seen.insert(&candidate.target)
            {
                return Err(F::InvalidQuery);
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialLinkInputV2 {
    pub snapshot: DependencyInputV2,
    pub selection: EditorialLinkSelectionV2,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialLinkRequestV2 {
    pub snapshot: GraphSnapshotV1,
    pub selection: EditorialLinkSelectionV2,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LinkProposalV2 {
    pub source: ImpactPageV2,
    pub target: ImpactPageV2,
    pub block_key: String,
    pub anchor: String,
    pub zone: LinkZoneV2,
    pub topic_edges: [GraphEdgeV1; 2],
    pub similarity: Option<SimilarityBasisV2>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SimilarityBasisV2 {
    pub pair: GraphSimilarityPairV1,
    pub selection: GraphSimilaritySelectionV1,
    pub gds_version: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LinkProposalLimitV2 {
    NoEligibleTarget,
    ProposalLimit,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialLinkProposalsV2 {
    pub revision: GraphRevisionV1,
    pub coverage: GraphCoverageV1,
    pub proposals: Vec<LinkProposalV2>,
    pub limitation: Option<LinkProposalLimitV2>,
}

pub struct RecommendInternalLinksV2;

impl Operation for RecommendInternalLinksV2 {
    type Input = EditorialLinkRequestV2;
    type Output = EditorialLinkProposalsV2;
    type Failure = GraphFailureV1;

    fn contract() -> OperationContract {
        let mut contract = OperationContract::pure_single_port(
            OperationRef {
                id: "planning.links.recommend".into(),
                revision: 2,
            },
            "seo_steps".into(),
            ArtifactSchema {
                id: "planning.editorial_link_selection".into(),
                revision: 1,
            },
            ArtifactSchema {
                id: "planning.editorial_link_proposals".into(),
                revision: 1,
            },
        );
        let selection = contract
            .inputs
            .remove(&operation_protocol::PortId::from("input"))
            .expect("site link selection");
        contract.inputs = BTreeMap::from([
            ("selection".into(), selection),
            (
                "snapshot".into(),
                ArtifactSchema {
                    id: "graph.snapshot".into(),
                    revision: 1,
                },
            ),
        ]);
        contract
    }
}

impl RecommendInternalLinksV2 {
    pub fn evaluate_request(
        input: EditorialLinkRequestV2,
        tenant: &str,
    ) -> Result<EditorialLinkProposalsV2, GraphFailureV1> {
        Self::evaluate(
            &EditorialLinkInputV2 {
                snapshot: DependencyInputV2::Inline(input.snapshot),
                selection: input.selection,
            },
            tenant,
        )
    }

    pub fn evaluate(
        input: &EditorialLinkInputV2,
        tenant: &str,
    ) -> Result<EditorialLinkProposalsV2, GraphFailureV1> {
        use GraphFailureV1 as F;
        let selection = &input.selection;
        selection.validate()?;
        let snapshot = input.snapshot.assemble(tenant)?;
        let pages = page_addresses(&snapshot)?;
        let mut similar = BTreeMap::new();
        if let Some(analysis) = &selection.similarity {
            analysis.validate(tenant)?;
            if analysis.projection != snapshot.projection {
                return Err(F::InvalidSnapshot);
            }
            for pair in analysis
                .pairs
                .iter()
                .filter(|pair| pair.source == selection.source)
            {
                similar.insert(
                    &pair.target,
                    SimilarityBasisV2 {
                        pair: pair.clone(),
                        selection: analysis.selection.clone(),
                        gds_version: analysis.gds_version.clone(),
                    },
                );
            }
        }
        let source = pages
            .get(&selection.source)
            .ok_or(F::ProjectionIncomplete)?;
        // A bounded view cannot rule out an existing link outside the view.
        if snapshot.coverage != GraphCoverageV1::WholeRevision {
            return Err(F::ProjectionIncomplete);
        }
        let mut existing_targets = BTreeSet::new();
        let mut existing_routes = BTreeSet::new();
        let mut topics = BTreeMap::new();
        let mut markets = BTreeMap::new();
        let mut lifecycle = BTreeMap::new();
        for edge in &snapshot.edges {
            match edge.relation {
                GraphRelationV1::LinksTo if edge.from.key == source.id.key => {
                    if is_route(&edge.to) {
                        existing_routes.insert(&edge.to.key);
                    } else {
                        existing_targets.insert(&edge.to.key);
                    }
                }
                GraphRelationV1::About if edge.to.kind == GraphNodeKindV1::Topic => {
                    topics.entry((&edge.from, &edge.to)).or_insert(edge);
                }
                // A hypothesis may explain a topic suggestion, but cannot
                // change which market a page serves or restore a retired URL.
                GraphRelationV1::About
                    if edge.from.kind == GraphNodeKindV1::PageRevision
                        && edge.evidence == GraphEvidenceV1::Confirmed =>
                {
                    for (attributes, value) in [
                        (&mut markets, market_key(&edge.to)),
                        (&mut lifecycle, lifecycle_key(&edge.to)),
                    ] {
                        if let Some(value) = value {
                            if attributes
                                .insert(&edge.from, value)
                                .is_some_and(|prior| prior != value)
                            {
                                return Err(F::InvalidSnapshot);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        let mut proposals = Vec::new();
        let mut candidates: Vec<_> = selection.candidates.iter().collect();
        candidates
            .sort_by_key(|candidate| (&candidate.target, &candidate.topic, &candidate.anchor));
        for candidate in candidates {
            if candidate.eligibility != LinkEligibilityV2::Available
                || candidate.target.key == source.id.key
                || existing_targets.contains(&candidate.target.key)
                || !selection.paragraph.text.contains(&candidate.anchor)
            {
                continue;
            }
            let Some(target) = pages.get(&candidate.target) else {
                continue;
            };
            if existing_routes.contains(&target.url)
                || target.url == source.url
                || target.locale != source.locale
                || markets.get(&target.id) != markets.get(&source.id)
                || lifecycle
                    .get(&target.id)
                    .is_some_and(|state| !matches!(*state, "active" | "published"))
            {
                continue;
            }
            let (Some(from_topic), Some(to_topic)) = (
                topics.get(&(&source.id, &candidate.topic)),
                topics.get(&(&target.id, &candidate.topic)),
            ) else {
                continue;
            };
            proposals.push(LinkProposalV2 {
                source: source.clone(),
                target: target.clone(),
                block_key: selection.paragraph.block_key.clone(),
                anchor: candidate.anchor.clone(),
                zone: selection.paragraph.zone,
                topic_edges: [(**from_topic).clone(), (**to_topic).clone()],
                similarity: similar.remove(&target.id),
            });
        }
        let similarity_score = |proposal: &LinkProposalV2| {
            proposal
                .similarity
                .as_ref()
                .map_or(0.0, |basis| basis.pair.score)
        };
        proposals.sort_by(|left, right| {
            similarity_score(right)
                .total_cmp(&similarity_score(left))
                .then_with(|| left.target.id.cmp(&right.target.id))
        });
        let limitation = if proposals.is_empty() {
            Some(LinkProposalLimitV2::NoEligibleTarget)
        } else if proposals.len() > usize::from(selection.max_proposals) {
            proposals.truncate(usize::from(selection.max_proposals));
            Some(LinkProposalLimitV2::ProposalLimit)
        } else {
            None
        };
        Ok(EditorialLinkProposalsV2 {
            revision: snapshot.projection,
            coverage: snapshot.coverage,
            proposals,
            limitation,
        })
    }
}
