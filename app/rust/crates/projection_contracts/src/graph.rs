//! Site-wide revision-bound graph artifacts, independent of Neo4j and PostgreSQL.
//! A structurally valid snapshot is not an authoritative attestation. The
//! projection owner must check its manifest against the authoritative revision.
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use operation_protocol::{owner_content_hash, DAG_MAX_RESULT_BYTES};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GraphFailureV1 {
    #[error("graph.invalid_scope")]
    InvalidScope,
    #[error("graph.invalid_identity")]
    InvalidIdentity,
    #[error("graph.invalid_snapshot")]
    InvalidSnapshot,
    #[error("graph.invalid_query")]
    InvalidQuery,
    #[error("graph.result_too_large")]
    ResultTooLarge,
    #[error("graph.projection_unavailable")]
    ProjectionUnavailable,
    #[error("graph.projection_stale")]
    ProjectionStale,
    #[error("graph.projection_incomplete")]
    ProjectionIncomplete,
}

fn valid_key(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

fn digest_valid(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteGraphScopeV1 {
    pub tenant_id: String,
    pub site_key: String,
}

impl SiteGraphScopeV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), GraphFailureV1> {
        if self.tenant_id != tenant
            || !valid_key(&self.tenant_id, 128)
            || !(1..=64).contains(&self.site_key.len())
            || !self
                .site_key
                .as_bytes()
                .first()
                .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            || !self.site_key.bytes().all(|b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-')
            })
        {
            return Err(GraphFailureV1::InvalidScope);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GraphNodeKindV1 {
    Topic,
    Entity,
    Concept,
    Source,
    SourceRevision,
    Knowledge,
    Query,
    QueryGroup,
    Page,
    PageRevision,
    Template,
    Media,
    Locale,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphNodeIdV1 {
    pub kind: GraphNodeKindV1,
    pub key: String,
    /// Exact revision identity, not a mutable "latest" alias.
    pub revision: String,
}

impl GraphNodeIdV1 {
    pub fn valid(&self) -> bool {
        valid_key(&self.key, 256) && valid_key(&self.revision, 128)
    }
}

/// A typed locator to the authoritative owner's exact business artifact.
/// Content hashes are BLAKE3, using the existing owner protocol.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphOriginV1 {
    pub owner: String,
    pub artifact_key: String,
    pub revision: String,
    pub content_hash: String,
}

impl GraphOriginV1 {
    pub fn valid(&self) -> bool {
        valid_key(&self.owner, 128)
            && valid_key(&self.artifact_key, 256)
            && valid_key(&self.revision, 128)
            && digest_valid(&self.content_hash)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphNodeV1 {
    pub id: GraphNodeIdV1,
    pub origin: GraphOriginV1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GraphRelationV1 {
    /// Dependency directions are always dependent -> dependency.
    DependsOn,
    DerivedFrom,
    Cites,
    UsesMedia,
    UsesTemplate,
    TranslationOf,
    /// These are relationships, not dependency/approval evidence.
    LinksTo,
    About,
    RelatedTo,
}

impl GraphRelationV1 {
    pub fn is_dependency(self) -> bool {
        matches!(
            self,
            Self::DependsOn
                | Self::DerivedFrom
                | Self::Cites
                | Self::UsesMedia
                | Self::UsesTemplate
                | Self::TranslationOf
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GraphEvidenceV1 {
    Confirmed,
    Candidate,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphEdgeV1 {
    pub from: GraphNodeIdV1,
    pub to: GraphNodeIdV1,
    pub relation: GraphRelationV1,
    pub evidence: GraphEvidenceV1,
    pub origin: GraphOriginV1,
}

/// Exact projection manifest. Scope totals describe the immutable revision,
/// not an imposed upper bound on the site or underlying provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphRevisionV1 {
    pub scope: SiteGraphScopeV1,
    pub revision: String,
    pub source: GraphOriginV1,
    pub node_count: u64,
    pub edge_count: u64,
    pub content_hash: String,
}

impl GraphRevisionV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), GraphFailureV1> {
        self.scope.validate(tenant)?;
        if !valid_key(&self.revision, 128)
            || !self.source.valid()
            || !digest_valid(&self.content_hash)
        {
            return Err(GraphFailureV1::InvalidIdentity);
        }
        Ok(())
    }
}

/// Explicit coverage, never silently interpret a bounded neighborhood as a
/// complete site. The owner establishes closure after reading the provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GraphCoverageV1 {
    WholeRevision,
    BoundedNeighborhood,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphSnapshotV1 {
    pub projection: GraphRevisionV1,
    pub coverage: GraphCoverageV1,
    /// Canonical increasing node IDs and edge identities.
    pub nodes: Vec<GraphNodeV1>,
    pub edges: Vec<GraphEdgeV1>,
    pub snapshot_hash: String,
}

fn hash<T: Serialize>(value: &T) -> Result<String, GraphFailureV1> {
    let bytes = serde_json::to_vec(value).map_err(|_| GraphFailureV1::InvalidSnapshot)?;
    // Bound a transported artifact, not the physical graph or algorithm.
    if bytes.len() > DAG_MAX_RESULT_BYTES / 4 {
        return Err(GraphFailureV1::ResultTooLarge);
    }
    Ok(owner_content_hash(&bytes))
}

impl GraphSnapshotV1 {
    pub fn body_hash(
        nodes: &[GraphNodeV1],
        edges: &[GraphEdgeV1],
    ) -> Result<String, GraphFailureV1> {
        hash(&(nodes, edges))
    }

    fn digest(&self) -> Result<String, GraphFailureV1> {
        hash(&(&self.projection, &self.coverage, &self.nodes, &self.edges))
    }

    pub fn seal(mut self, tenant: &str) -> Result<Self, GraphFailureV1> {
        self.snapshot_hash = self.digest()?;
        self.validate(tenant)?;
        Ok(self)
    }

    pub fn validate(&self, tenant: &str) -> Result<(), GraphFailureV1> {
        use GraphFailureV1 as Failure;
        self.projection.validate(tenant)?;
        if self.nodes.len() as u64 > self.projection.node_count
            || self.edges.len() as u64 > self.projection.edge_count
            || self.nodes.windows(2).any(|p| p[0].id >= p[1].id)
            || self.edges.windows(2).any(|p| p[0] >= p[1])
            || self.nodes.iter().any(|n| !n.id.valid() || !n.origin.valid())
        {
            return Err(Failure::InvalidSnapshot);
        }
        let nodes: BTreeSet<_> = self.nodes.iter().map(|n| &n.id).collect();
        if self.edges.iter().any(|e| {
            e.from == e.to
                || !nodes.contains(&e.from)
                || !nodes.contains(&e.to)
                || !e.origin.valid()
        }) {
            return Err(Failure::InvalidSnapshot);
        }
        if self.coverage == GraphCoverageV1::WholeRevision
            && (self.nodes.len() as u64 != self.projection.node_count
                || self.edges.len() as u64 != self.projection.edge_count
                || Self::body_hash(&self.nodes, &self.edges)? != self.projection.content_hash)
        {
            return Err(Failure::ProjectionIncomplete);
        }
        if self.digest()? != self.snapshot_hash {
            return Err(Failure::InvalidSnapshot);
        }
        Ok(())
    }
}

/// G02: an explicitly addressed graph revision and bounded exploration.
/// A caller never supplies Neo4j IDs, labels, Cypher or a physical graph name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GraphDirectionV1 {
    Incoming,
    Outgoing,
    Both,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphNeighborhoodQueryV1 {
    pub projection: GraphRevisionV1,
    pub root: GraphNodeIdV1,
    pub direction: GraphDirectionV1,
    pub relations: BTreeSet<GraphRelationV1>,
    pub max_hops: u8,
    pub max_nodes: u16,
    pub max_edges: u16,
}

impl GraphNeighborhoodQueryV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), GraphFailureV1> {
        self.projection.validate(tenant)?;
        if !self.root.valid()
            || self.relations.is_empty()
            || !(1..=16).contains(&self.max_hops)
            || self.max_nodes == 0
            || self.max_edges == 0
        {
            return Err(GraphFailureV1::InvalidQuery);
        }
        Ok(())
    }
}

/// G06 is pure: it reports what the supplied snapshot proves and never
/// promotes candidate paths to confirmed dependencies. It cannot grant
/// publishing rights or establish freshness on its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphImpactQueryV1 {
    pub changed: GraphNodeIdV1,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphImpactPathV1 {
    pub affected: GraphNodeIdV1,
    /// Ordered edge indices in the exact snapshot, from the change outward.
    pub edge_ordinals: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphImpactV1 {
    pub projection: GraphRevisionV1,
    pub snapshot_hash: String,
    pub changed: GraphNodeIdV1,
    pub coverage: GraphCoverageV1,
    pub confirmed_in_snapshot: Vec<GraphImpactPathV1>,
    pub possible_in_snapshot: Vec<GraphImpactPathV1>,
}

pub fn analyze_impact(
    snapshot: &GraphSnapshotV1,
    query: &GraphImpactQueryV1,
    tenant: &str,
) -> Result<GraphImpactV1, GraphFailureV1> {
    snapshot.validate(tenant)?;
    if !snapshot.nodes.iter().any(|n| n.id == query.changed) {
        return Err(GraphFailureV1::InvalidQuery);
    }
    let confirmed = dependency_paths(snapshot, &query.changed, true);
    let all = dependency_paths(snapshot, &query.changed, false);
    let possible = all
        .into_iter()
        .filter(|(id, _)| !confirmed.contains_key(id))
        .map(|(affected, edge_ordinals)| GraphImpactPathV1 {
            affected,
            edge_ordinals,
        })
        .collect();
    let result = GraphImpactV1 {
        projection: snapshot.projection.clone(),
        snapshot_hash: snapshot.snapshot_hash.clone(),
        changed: query.changed.clone(),
        coverage: snapshot.coverage.clone(),
        confirmed_in_snapshot: confirmed
            .into_iter()
            .map(|(affected, edge_ordinals)| GraphImpactPathV1 {
                affected,
                edge_ordinals,
            })
            .collect(),
        possible_in_snapshot: possible,
    };
    hash(&result)?;
    Ok(result)
}

fn dependency_paths(
    snapshot: &GraphSnapshotV1,
    changed: &GraphNodeIdV1,
    confirmed_only: bool,
) -> BTreeMap<GraphNodeIdV1, Vec<usize>> {
    let mut incoming = BTreeMap::<&GraphNodeIdV1, Vec<(usize, &GraphNodeIdV1)>>::new();
    for (ordinal, edge) in snapshot.edges.iter().enumerate() {
        if edge.relation.is_dependency()
            && (!confirmed_only || edge.evidence == GraphEvidenceV1::Confirmed)
        {
            incoming
                .entry(&edge.to)
                .or_default()
                .push((ordinal, &edge.from));
        }
    }
    let mut seen = BTreeMap::from([(changed.clone(), Vec::<usize>::new())]);
    let mut queue = VecDeque::from([changed.clone()]);
    while let Some(node) = queue.pop_front() {
        if let Some(edges) = incoming.get(&node) {
            for &(ordinal, dependent) in edges {
                if !seen.contains_key(dependent) {
                    let mut path = seen[&node].clone();
                    path.push(ordinal);
                    seen.insert(dependent.clone(), path);
                    queue.push_back(dependent.clone());
                }
            }
        }
    }
    seen.remove(changed);
    seen
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(kind: GraphNodeKindV1, key: &str) -> GraphNodeV1 {
        GraphNodeV1 {
            id: GraphNodeIdV1 {
                kind,
                key: key.into(),
                revision: "r1".into(),
            },
            origin: GraphOriginV1 {
                owner: "postgres_store".into(),
                artifact_key: key.into(),
                revision: "r1".into(),
                content_hash: "a".repeat(64),
            },
        }
    }

    fn edge(
        from: &GraphNodeV1,
        to: &GraphNodeV1,
        relation: GraphRelationV1,
        evidence: GraphEvidenceV1,
    ) -> GraphEdgeV1 {
        GraphEdgeV1 {
            from: from.id.clone(),
            to: to.id.clone(),
            relation,
            evidence,
            origin: from.origin.clone(),
        }
    }

    fn fixture() -> (GraphSnapshotV1, GraphImpactQueryV1) {
        use GraphEvidenceV1::{Candidate, Confirmed};
        use GraphNodeKindV1::{Knowledge, PageRevision, SourceRevision};
        use GraphRelationV1::{Cites, DependsOn, RelatedTo};
        let source = node(SourceRevision, "visa-rule");
        let fact = node(Knowledge, "entry-rule");
        let page = node(PageRevision, "visa-guide");
        let translation = node(PageRevision, "guide-pl");
        let related = node(PageRevision, "other-page");
        let inferred = node(PageRevision, "unconfirmed");
        let mut edges = vec![
            edge(&fact, &source, Cites, Confirmed),
            edge(&page, &fact, DependsOn, Confirmed),
            edge(&translation, &page, DependsOn, Confirmed),
            edge(&fact, &translation, DependsOn, Confirmed),
            edge(&inferred, &source, DependsOn, Candidate),
            edge(&related, &source, RelatedTo, Confirmed),
        ];
        edges.sort();
        let query = GraphImpactQueryV1 {
            changed: source.id.clone(),
        };
        let mut nodes = vec![source, fact, page, translation, related, inferred];
        nodes.sort_by(|a, b| a.id.cmp(&b.id));
        let snapshot = GraphSnapshotV1 {
            projection: GraphRevisionV1 {
                scope: SiteGraphScopeV1 {
                    tenant_id: "tenant".into(),
                    site_key: "travel".into(),
                },
                revision: "r1".into(),
                source: nodes[0].origin.clone(),
                node_count: nodes.len() as u64,
                edge_count: edges.len() as u64,
                content_hash: GraphSnapshotV1::body_hash(&nodes, &edges).unwrap(),
            },
            coverage: GraphCoverageV1::WholeRevision,
            nodes,
            edges,
            snapshot_hash: String::new(),
        }
        .seal("tenant")
        .unwrap();
        (snapshot, query)
    }

    #[test]
    fn impact_separates_confirmed_and_candidate_paths_even_with_cycles() {
        let (snapshot, query) = fixture();
        let result = analyze_impact(&snapshot, &query, "tenant").unwrap();
        assert_eq!(result.confirmed_in_snapshot.len(), 3);
        assert_eq!(result.possible_in_snapshot.len(), 1);
        assert_eq!(result.possible_in_snapshot[0].affected.key, "unconfirmed");
        let translation = result
            .confirmed_in_snapshot
            .iter()
            .find(|path| path.affected.key == "guide-pl")
            .unwrap();
        assert_eq!(translation.edge_ordinals.len(), 3);
        assert!(translation.edge_ordinals.iter().all(|&ordinal| {
            snapshot.edges[ordinal].evidence == GraphEvidenceV1::Confirmed
        }));
        assert!(analyze_impact(&snapshot, &query, "foreign").is_err());
    }

    #[test]
    fn snapshot_rejects_tamper_missing_nodes_and_false_whole_revision() {
        let (mut snapshot, query) = fixture();
        snapshot.edges.pop();
        assert!(snapshot.validate("tenant").is_err());
        assert_eq!(
            snapshot.clone().seal("tenant"),
            Err(GraphFailureV1::ProjectionIncomplete)
        );
        snapshot.coverage = GraphCoverageV1::BoundedNeighborhood;
        let partial = snapshot.seal("tenant").unwrap();
        assert_eq!(
            analyze_impact(&partial, &query, "tenant").unwrap().coverage,
            GraphCoverageV1::BoundedNeighborhood
        );
    }
}
