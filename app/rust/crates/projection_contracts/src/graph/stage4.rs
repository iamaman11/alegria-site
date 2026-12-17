//! Versioned editor-facing graph data. A complete manifest is scoped to the
//! recorded corpus. Missing data can never prove a deletion or exclusion.
use super::*;

pub const DEPENDENCY_SCHEMA_V2: &str = "site-dependencies-v2";
pub const DEPENDENCY_PART_SIZE: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DependencyPartV2 {
    pub revision: GraphRevisionV1,
    pub snapshot_hash: String,
    pub index: usize,
    pub nodes: Vec<GraphNodeV1>,
    pub edges: Vec<GraphEdgeV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DependencySnapshotV2 {
    pub revision: GraphRevisionV1,
    pub coverage: GraphCoverageV1,
    pub snapshot_hash: String,
    pub node_count: usize,
    pub edge_count: usize,
    pub parts: Vec<DependencyPartV2>,
}

impl DependencySnapshotV2 {
    pub fn from_snapshot(snapshot: GraphSnapshotV1, tenant: &str) -> Result<Self, GraphFailureV1> {
        snapshot.validate(tenant)?;
        if snapshot.coverage == GraphCoverageV1::StoredRevision {
            return Err(GraphFailureV1::ProjectionIncomplete);
        }
        let node_count = snapshot.nodes.len();
        let edge_count = snapshot.edges.len();
        let mut nodes = snapshot.nodes.into_iter();
        let mut edges = snapshot.edges.into_iter();
        let parts = (0..Self::part_count(node_count, edge_count))
            .map(|index| DependencyPartV2 {
                revision: snapshot.projection.clone(),
                snapshot_hash: snapshot.snapshot_hash.clone(),
                index,
                nodes: nodes.by_ref().take(DEPENDENCY_PART_SIZE).collect(),
                edges: edges.by_ref().take(DEPENDENCY_PART_SIZE).collect(),
            })
            .collect();
        Ok(Self {
            revision: snapshot.projection,
            coverage: snapshot.coverage,
            snapshot_hash: snapshot.snapshot_hash,
            node_count,
            edge_count,
            parts,
        })
    }

    fn part_count(nodes: usize, edges: usize) -> usize {
        nodes.max(edges).div_ceil(DEPENDENCY_PART_SIZE)
    }

    pub fn assemble(&self, tenant: &str) -> Result<GraphSnapshotV1, GraphFailureV1> {
        self.revision.validate(tenant)?;
        if self.coverage == GraphCoverageV1::StoredRevision
            || self.node_count as u64 > self.revision.node_count
            || self.edge_count as u64 > self.revision.edge_count
        {
            return Err(GraphFailureV1::ProjectionIncomplete);
        }
        let count = Self::part_count(self.node_count, self.edge_count);
        let mut ordered = BTreeMap::new();
        for part in &self.parts {
            if part.revision != self.revision
                || part.snapshot_hash != self.snapshot_hash
                || part.index >= count
            {
                return Err(GraphFailureV1::ProjectionIncomplete);
            }
            let start = part.index * DEPENDENCY_PART_SIZE;
            if part.nodes.len()
                != self
                    .node_count
                    .saturating_sub(start)
                    .min(DEPENDENCY_PART_SIZE)
                || part.edges.len()
                    != self
                        .edge_count
                        .saturating_sub(start)
                        .min(DEPENDENCY_PART_SIZE)
                || ordered
                    .insert(part.index, part)
                    .is_some_and(|previous| previous != part)
            {
                return Err(GraphFailureV1::ProjectionIncomplete);
            }
        }
        if ordered.len() != count {
            return Err(GraphFailureV1::ProjectionIncomplete);
        }
        let mut snapshot = GraphSnapshotV1 {
            projection: self.revision.clone(),
            coverage: self.coverage.clone(),
            nodes: Vec::new(),
            edges: Vec::new(),
            snapshot_hash: self.snapshot_hash.clone(),
        };
        for part in ordered.into_values() {
            snapshot.nodes.extend_from_slice(&part.nodes);
            snapshot.edges.extend_from_slice(&part.edges);
        }
        snapshot.validate(tenant)?;
        Ok(snapshot)
    }
}

/// Owners can pass the PostgreSQL inline result directly. Partitioned
/// input additionally pins every delivered part to the same snapshot hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum DependencyInputV2 {
    Inline(GraphSnapshotV1),
    Parts(DependencySnapshotV2),
}

impl DependencyInputV2 {
    pub fn assemble(&self, tenant: &str) -> Result<GraphSnapshotV1, GraphFailureV1> {
        match self {
            Self::Inline(snapshot) => {
                snapshot.validate(tenant)?;
                if snapshot.coverage == GraphCoverageV1::StoredRevision {
                    return Err(GraphFailureV1::ProjectionIncomplete);
                }
                Ok(snapshot.clone())
            }
            Self::Parts(parts) => parts.assemble(tenant),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NeighborhoodPathV2 {
    pub nodes: Vec<GraphNodeIdV1>,
    /// Indices into the returned snapshot's canonical edge list.
    pub edges: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphNeighborhoodV2 {
    pub dependency_snapshot: DependencySnapshotV2,
    pub paths: Vec<NeighborhoodPathV2>,
    pub path_limit_reached: bool,
}

pub struct ReadGraphNeighborhoodV2;

impl Operation for ReadGraphNeighborhoodV2 {
    type Input = GraphNeighborhoodQueryV1;
    type Output = GraphNeighborhoodV2;
    type Failure = GraphFailureV1;

    fn contract() -> OperationContract {
        let mut contract = ReadGraphNeighborhood::contract();
        contract.reference = operation_protocol::OperationRef {
            id: "graph.neighborhood.read".into(),
            revision: 2,
        };
        contract
            .outputs
            .get_mut(&operation_protocol::PortId::from("output"))
            .expect("graph output")
            .id = "graph.neighborhood".into();
        contract
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphPageAddressV2 {
    pub id: GraphNodeIdV1,
    pub url: String,
    pub locale: String,
    pub origin: GraphOriginV1,
}

pub fn site_path(value: &str) -> bool {
    value.starts_with('/')
        && !value.starts_with("//")
        && !value.contains(['\\', '?', '#'])
        && !value.chars().any(|c| c.is_control() || c.is_whitespace())
        && value.len() <= 256
}

/// Stage 4 subtypes use existing graph wire kinds so a retained operation's
/// sealed descriptor and historic result bytes stay identical.
pub fn is_route(id: &GraphNodeIdV1) -> bool {
    id.kind == GraphNodeKindV1::Entity && site_path(&id.key)
}

pub fn block_key(id: &GraphNodeIdV1) -> Option<&str> {
    entity_subtype(id, "block:")
}

pub fn market_key(id: &GraphNodeIdV1) -> Option<&str> {
    entity_subtype(id, "market:")
}

pub fn lifecycle_key(id: &GraphNodeIdV1) -> Option<&str> {
    entity_subtype(id, "lifecycle:")
}

fn entity_subtype<'a>(id: &'a GraphNodeIdV1, prefix: &str) -> Option<&'a str> {
    if id.kind == GraphNodeKindV1::Entity {
        id.key.strip_prefix(prefix)
    } else {
        None
    }
}

pub fn page_addresses(
    snapshot: &GraphSnapshotV1,
) -> Result<BTreeMap<GraphNodeIdV1, GraphPageAddressV2>, GraphFailureV1> {
    let mut routes = BTreeMap::new();
    let mut locales = BTreeMap::new();
    for edge in &snapshot.edges {
        if edge.evidence != GraphEvidenceV1::Confirmed
            || edge.from.kind != GraphNodeKindV1::PageRevision
        {
            continue;
        }
        if edge.relation != GraphRelationV1::About {
            continue;
        }
        let previous = if is_route(&edge.to) {
            routes.insert(&edge.from, &edge.to.key)
        } else if edge.to.kind == GraphNodeKindV1::Locale {
            locales.insert(&edge.from, &edge.to.key)
        } else {
            continue;
        };
        if previous.is_some_and(|key| key != &edge.to.key) {
            return Err(GraphFailureV1::InvalidSnapshot);
        }
    }

    Ok(snapshot
        .nodes
        .iter()
        .filter_map(|node| {
            let url = routes.get(&node.id)?;
            let locale = locales.get(&node.id)?;
            Some((
                node.id.clone(),
                GraphPageAddressV2 {
                    id: node.id.clone(),
                    url: (*url).clone(),
                    locale: (*locale).clone(),
                    origin: node.origin.clone(),
                },
            ))
        })
        .collect())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphRevisionPageV2 {
    pub side: GraphComparisonSideV1,
    pub address: GraphPageAddressV2,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphRevisionDiffV2 {
    pub delta: GraphRevisionComparisonV1,
    pub coverage: GraphCoverageV1,
    pub direction: GraphDirectionV1,
    pub pages: Vec<GraphRevisionPageV2>,
    pub review_pages_without_address: Vec<GraphNodeIdV1>,
}

pub fn compare_dependency_revisions(
    baseline: &GraphSnapshotV1,
    observed: &GraphSnapshotV1,
    tenant: &str,
) -> Result<GraphRevisionDiffV2, GraphFailureV1> {
    let delta = compare_graph_revisions(baseline, observed, tenant)?;
    let mut pages = Vec::new();
    let mut review_pages_without_address = BTreeSet::new();
    for (side, snapshot) in [
        (GraphComparisonSideV1::Baseline, baseline),
        (GraphComparisonSideV1::Observed, observed),
    ] {
        let addresses = page_addresses(snapshot)?;
        let reviewed: BTreeSet<_> = delta
            .page_reviews
            .iter()
            .filter(|review| review.side == side)
            .map(|review| &review.page)
            .collect();
        for page in reviewed {
            if let Some(address) = addresses.get(page) {
                pages.push(GraphRevisionPageV2 {
                    side,
                    address: address.clone(),
                });
            } else {
                review_pages_without_address.insert(page.clone());
            }
        }
    }
    let report = GraphRevisionDiffV2 {
        delta,
        coverage: GraphCoverageV1::WholeRevision,
        direction: GraphDirectionV1::Incoming,
        pages,
        review_pages_without_address: review_pages_without_address.into_iter().collect(),
    };
    if wire_len(&report)? > GRAPH_ARTIFACT_BYTES {
        return Err(GraphFailureV1::ResultTooLarge);
    }
    Ok(report)
}
