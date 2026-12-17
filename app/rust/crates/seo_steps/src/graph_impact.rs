use std::collections::{BTreeMap, BTreeSet};

use operation_protocol::{ArtifactSchema, Operation, OperationContract, OperationRef};
use projection_contracts::graph::{
    stage4::{block_key, is_route, page_addresses, site_path, DependencyInputV2},
    GraphCoverageV1, GraphDirectionV1, GraphEdgeV1, GraphEvidenceV1, GraphFailureV1, GraphNodeIdV1,
    GraphNodeKindV1, GraphRelationV1, GraphRevisionV1, GraphSnapshotV1,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use projection_contracts::graph::stage4::GraphPageAddressV2 as ImpactPageV2;

const MAX_PATHS: usize = 2_048;
const MAX_VISITS: usize = 100_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SiteChangeV2 {
    Fact {
        basis: GraphNodeIdV1,
    },
    File {
        basis: GraphNodeIdV1,
    },
    Template {
        basis: GraphNodeIdV1,
    },
    Route {
        page: GraphNodeIdV1,
        old_url: String,
        new_url: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteImpactSelectionV2 {
    pub change: SiteChangeV2,
    pub max_hops: u8,
}

impl SiteImpactSelectionV2 {
    pub fn validate(&self) -> Result<(), GraphFailureV1> {
        use GraphNodeKindV1 as Kind;
        let valid_change = match &self.change {
            SiteChangeV2::Fact { basis } => basis.valid() && basis.kind == Kind::Knowledge,
            SiteChangeV2::File { basis } => {
                basis.valid() && matches!(basis.kind, Kind::Media | Kind::Design)
            }
            SiteChangeV2::Template { basis } => basis.valid() && basis.kind == Kind::Template,
            SiteChangeV2::Route {
                page,
                old_url,
                new_url,
            } => {
                page.valid()
                    && page.kind == Kind::PageRevision
                    && old_url != new_url
                    && site_path(old_url)
                    && site_path(new_url)
            }
        };
        if !valid_change || !(1..=16).contains(&self.max_hops) {
            return Err(GraphFailureV1::InvalidQuery);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteImpactRequestV2 {
    pub snapshot: GraphSnapshotV1,
    pub selection: SiteImpactSelectionV2,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteImpactInputV2 {
    pub change: SiteChangeV2,
    pub snapshot: DependencyInputV2,
    pub max_hops: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ImpactPathV2 {
    pub direction: GraphDirectionV1,
    /// Ordered from the changed basis outward. Edges retain the stored
    /// direction (consumer to basis) and the original owner locator.
    pub edges: Vec<GraphEdgeV1>,
    pub block_keys: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ImpactedPageV2 {
    pub page: ImpactPageV2,
    pub paths: Vec<ImpactPathV2>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RouteChangeV2 {
    pub page: ImpactPageV2,
    pub new_url: String,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ImpactLimitationV2 {
    SnapshotScope,
    DepthLimit,
    PathLimit,
    MissingPageMetadata,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteImpactReportV2 {
    pub revision: GraphRevisionV1,
    pub coverage: GraphCoverageV1,
    pub route_change: Option<RouteChangeV2>,
    pub confirmed: Vec<ImpactedPageV2>,
    pub hypotheses: Vec<ImpactedPageV2>,
    pub excluded: Vec<ImpactPageV2>,
    pub unknown: BTreeSet<ImpactLimitationV2>,
}

pub struct DetectPublishingRebuildImpactV2;

impl Operation for DetectPublishingRebuildImpactV2 {
    type Input = SiteImpactRequestV2;
    type Output = SiteImpactReportV2;
    type Failure = GraphFailureV1;

    fn contract() -> OperationContract {
        let mut contract = OperationContract::pure_single_port(
            OperationRef {
                id: "publishing.rebuild_impact.detect".into(),
                revision: 2,
            },
            "seo_steps".into(),
            ArtifactSchema {
                id: "publishing.site_change".into(),
                revision: 1,
            },
            ArtifactSchema {
                id: "publishing.site_impact".into(),
                revision: 1,
            },
        );
        let selection = contract
            .inputs
            .remove(&operation_protocol::PortId::from("input"))
            .expect("site change input");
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

impl DetectPublishingRebuildImpactV2 {
    pub fn evaluate_request(
        input: SiteImpactRequestV2,
        tenant: &str,
    ) -> Result<SiteImpactReportV2, GraphFailureV1> {
        Self::evaluate(
            &SiteImpactInputV2 {
                change: input.selection.change,
                max_hops: input.selection.max_hops,
                snapshot: DependencyInputV2::Inline(input.snapshot),
            },
            tenant,
        )
    }

    pub fn evaluate(
        input: &SiteImpactInputV2,
        tenant: &str,
    ) -> Result<SiteImpactReportV2, GraphFailureV1> {
        use GraphFailureV1 as F;
        use GraphNodeKindV1 as Kind;
        SiteImpactSelectionV2 {
            change: input.change.clone(),
            max_hops: input.max_hops,
        }
        .validate()?;
        let snapshot = input.snapshot.assemble(tenant)?;
        let pages = page_addresses(&snapshot)?;
        let (basis, route_change) = match &input.change {
            SiteChangeV2::Fact { basis } if basis.kind == Kind::Knowledge => (basis.clone(), None),
            SiteChangeV2::File { basis } if matches!(basis.kind, Kind::Media | Kind::Design) => {
                (basis.clone(), None)
            }
            SiteChangeV2::Template { basis } if basis.kind == Kind::Template => {
                (basis.clone(), None)
            }
            SiteChangeV2::Route {
                page,
                old_url,
                new_url,
            } if old_url != new_url && site_path(old_url) && site_path(new_url) => {
                let page = pages
                    .get(page)
                    .filter(|page| &page.url == old_url)
                    .ok_or(F::InvalidQuery)?;
                let route = snapshot
                    .edges
                    .iter()
                    .find(|edge| {
                        edge.from == page.id
                            && edge.relation == GraphRelationV1::About
                            && is_route(&edge.to)
                            && edge.to.key == *old_url
                            && edge.evidence == GraphEvidenceV1::Confirmed
                    })
                    .ok_or(F::InvalidSnapshot)?;
                (
                    route.to.clone(),
                    Some(RouteChangeV2 {
                        page: page.clone(),
                        new_url: new_url.clone(),
                    }),
                )
            }
            _ => return Err(F::InvalidQuery),
        };
        if !snapshot.nodes.iter().any(|node| node.id == basis) {
            return Err(F::ProjectionIncomplete);
        }
        let mut incoming = BTreeMap::<_, Vec<_>>::new();
        for edge in &snapshot.edges {
            if edge.relation.is_dependency()
                || (is_route(&basis)
                    && edge.to == basis
                    && edge.relation == GraphRelationV1::LinksTo)
            {
                incoming.entry(&edge.to).or_default().push(edge);
            }
        }

        let mut search = ImpactSearch {
            incoming,
            pages: &pages,
            confirmed: BTreeMap::new(),
            hypotheses: BTreeMap::new(),
            unknown: BTreeSet::new(),
            visits: 0,
            paths: 0,
            hypotheses_only: false,
            limited: false,
        };
        if snapshot.coverage != GraphCoverageV1::WholeRevision {
            search.unknown.insert(ImpactLimitationV2::SnapshotScope);
        }
        if snapshot
            .nodes
            .iter()
            .any(|node| node.id.kind == Kind::PageRevision && !pages.contains_key(&node.id))
        {
            search
                .unknown
                .insert(ImpactLimitationV2::MissingPageMetadata);
        }
        search.walk(
            &basis,
            input.max_hops,
            true,
            &mut BTreeSet::from([&basis]),
            &mut Vec::new(),
        );
        // Candidate paths receive their own budget and cannot change the
        // confirmed result, including under path explosion.
        if snapshot.edges.iter().any(|edge| {
            edge.evidence == GraphEvidenceV1::Candidate && edge.relation.is_dependency()
        }) {
            search.hypotheses_only = true;
            search.limited = false;
            search.visits = 0;
            search.paths = 0;
            search.walk(
                &basis,
                input.max_hops,
                true,
                &mut BTreeSet::from([&basis]),
                &mut Vec::new(),
            );
        }
        let excluded = if search.unknown.is_empty() {
            pages
                .iter()
                .filter(|(id, _)| {
                    !search.confirmed.contains_key(*id)
                        && !search.hypotheses.contains_key(*id)
                        && route_change
                            .as_ref()
                            .is_none_or(|change| &change.page.id != *id)
                })
                .map(|(_, page)| page.clone())
                .collect()
        } else {
            Vec::new()
        };
        Ok(SiteImpactReportV2 {
            revision: snapshot.projection.clone(),
            coverage: snapshot.coverage.clone(),
            route_change,
            confirmed: search.confirmed.into_values().collect(),
            hypotheses: search.hypotheses.into_values().collect(),
            excluded,
            unknown: search.unknown,
        })
    }
}

struct ImpactSearch<'a> {
    incoming: BTreeMap<&'a GraphNodeIdV1, Vec<&'a GraphEdgeV1>>,
    pages: &'a BTreeMap<GraphNodeIdV1, ImpactPageV2>,
    confirmed: BTreeMap<GraphNodeIdV1, ImpactedPageV2>,
    hypotheses: BTreeMap<GraphNodeIdV1, ImpactedPageV2>,
    unknown: BTreeSet<ImpactLimitationV2>,
    visits: usize,
    paths: usize,
    hypotheses_only: bool,
    limited: bool,
}

impl<'a> ImpactSearch<'a> {
    fn walk(
        &mut self,
        node: &'a GraphNodeIdV1,
        remaining: u8,
        confirmed: bool,
        visited: &mut BTreeSet<&'a GraphNodeIdV1>,
        path: &mut Vec<&'a GraphEdgeV1>,
    ) {
        self.visits += 1;
        if confirmed != self.hypotheses_only
            && node.kind == GraphNodeKindV1::PageRevision
            && !path.is_empty()
        {
            if let Some(page) = self.pages.get(node) {
                if self.paths == MAX_PATHS {
                    self.unknown.insert(ImpactLimitationV2::PathLimit);
                    self.limited = true;
                    return;
                }
                self.paths += 1;
                let output = if confirmed {
                    &mut self.confirmed
                } else {
                    &mut self.hypotheses
                };
                output
                    .entry(node.clone())
                    .or_insert_with(|| ImpactedPageV2 {
                        page: page.clone(),
                        paths: Vec::new(),
                    })
                    .paths
                    .push(ImpactPathV2 {
                        direction: GraphDirectionV1::Incoming,
                        edges: path.iter().map(|edge| (**edge).clone()).collect(),
                        block_keys: path
                            .iter()
                            .filter_map(|edge| block_key(&edge.to).map(str::to_owned))
                            .collect(),
                    });
            } else {
                self.unknown.insert(ImpactLimitationV2::MissingPageMetadata);
            }
        }
        let degree = self.incoming.get(node).map_or(0, Vec::len);
        for index in 0..degree {
            let edge = self.incoming[node][index];
            if visited.contains(&edge.from)
                || (!self.hypotheses_only && edge.evidence != GraphEvidenceV1::Confirmed)
            {
                continue;
            }
            if remaining == 0 {
                self.unknown.insert(ImpactLimitationV2::DepthLimit);
                continue;
            }
            if self.visits == MAX_VISITS || self.limited {
                self.unknown.insert(ImpactLimitationV2::PathLimit);
                self.limited = true;
                break;
            }
            visited.insert(&edge.from);
            path.push(edge);
            self.walk(
                &edge.from,
                remaining - 1,
                confirmed && edge.evidence == GraphEvidenceV1::Confirmed,
                visited,
                path,
            );
            path.pop();
            visited.remove(&edge.from);
        }
    }
}

#[cfg(test)]
mod tests;
