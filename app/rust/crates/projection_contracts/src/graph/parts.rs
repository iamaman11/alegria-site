//! Bounded transport of one immutable graph revision. No provider access,
//! authority grant or public operation is defined here.
use super::*;

pub const GRAPH_PART_MAX_BYTES: usize = GRAPH_ARTIFACT_BYTES / 2;
pub const GRAPH_PART_MAX_ROWS: usize = 256;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphRevisionCursorV1 {
    pub nodes: u64,
    pub edges: u64,
}

impl GraphRevisionCursorV1 {
    fn validate(self, revision: &GraphRevisionV1) -> Result<(), GraphFailureV1> {
        if self.nodes > revision.node_count
            || self.edges > revision.edge_count
            || (self.edges != 0 && self.nodes != revision.node_count)
        {
            return Err(GraphFailureV1::InvalidQuery);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", content = "rows", rename_all = "snake_case", deny_unknown_fields)]
pub enum GraphRevisionPartRowsV1 {
    Nodes(Vec<GraphNodeV1>),
    Edges(Vec<GraphEdgeV1>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphRevisionPartV1 {
    pub projection: GraphRevisionV1,
    pub start: GraphRevisionCursorV1,
    pub rows: GraphRevisionPartRowsV1,
    pub part_hash: String,
}

impl GraphRevisionPartV1 {
    fn digest(&self) -> Result<String, GraphFailureV1> {
        hash(&(
            "graph_revision_part_v1",
            &self.projection,
            self.start,
            &self.rows,
        ))
    }

    pub fn next_cursor(&self, tenant: &str) -> Result<GraphRevisionCursorV1, GraphFailureV1> {
        self.projection.validate(tenant)?;
        self.start.validate(&self.projection)?;
        if wire_len(self)? > GRAPH_PART_MAX_BYTES {
            return Err(GraphFailureV1::ResultTooLarge);
        }
        if self.part_hash != self.digest()? {
            return Err(GraphFailureV1::InvalidSnapshot);
        }
        let mut next = self.start;
        let mut digest = GraphBodyDigestV1::default();
        match &self.rows {
            GraphRevisionPartRowsV1::Nodes(rows) => {
                if self.start.edges != 0
                    || self.start.nodes == self.projection.node_count
                    || !(1..=GRAPH_PART_MAX_ROWS).contains(&rows.len())
                {
                    return Err(GraphFailureV1::InvalidSnapshot);
                }
                for row in rows {
                    digest.push_node(row)?;
                }
                next.nodes = next
                    .nodes
                    .checked_add(rows.len() as u64)
                    .ok_or(GraphFailureV1::InvalidSnapshot)?;
            }
            GraphRevisionPartRowsV1::Edges(rows) => {
                if self.start.nodes != self.projection.node_count
                    || !(1..=GRAPH_PART_MAX_ROWS).contains(&rows.len())
                {
                    return Err(GraphFailureV1::InvalidSnapshot);
                }
                for row in rows {
                    digest.push_edge(row)?;
                }
                next.edges = next
                    .edges
                    .checked_add(rows.len() as u64)
                    .ok_or(GraphFailureV1::InvalidSnapshot)?;
            }
        }
        next.validate(&self.projection)?;
        Ok(next)
    }
}

/// Select the next bounded part of an already frozen, canonically ordered
/// body. This does not certify its authority or completeness; the receiver
/// checks the full digest and the owner must verify physical edge endpoints.
/// No all-parts envelope is produced.
pub fn read_graph_revision_part(
    projection: &GraphRevisionV1,
    nodes: &[GraphNodeV1],
    edges: &[GraphEdgeV1],
    start: GraphRevisionCursorV1,
    tenant: &str,
) -> Result<Option<GraphRevisionPartV1>, GraphFailureV1> {
    projection.validate(tenant)?;
    start.validate(projection)?;
    if projection.node_count != nodes.len() as u64 || projection.edge_count != edges.len() as u64 {
        return Err(GraphFailureV1::ProjectionIncomplete);
    }
    if start.nodes == projection.node_count && start.edges == projection.edge_count {
        return Ok(None);
    }
    let mut part = GraphRevisionPartV1 {
        projection: projection.clone(),
        start,
        rows: if start.nodes < projection.node_count {
            GraphRevisionPartRowsV1::Nodes(Vec::new())
        } else {
            GraphRevisionPartRowsV1::Edges(Vec::new())
        },
        part_hash: "0".repeat(64),
    };
    let available = GRAPH_PART_MAX_BYTES
        .checked_sub(wire_len(&part)?)
        .ok_or(GraphFailureV1::ResultTooLarge)?;
    match &mut part.rows {
        GraphRevisionPartRowsV1::Nodes(rows) => {
            *rows = bounded_prefix(&nodes[start.nodes as usize..], available)?;
        }
        GraphRevisionPartRowsV1::Edges(rows) => {
            *rows = bounded_prefix(&edges[start.edges as usize..], available)?;
        }
    }
    part.part_hash = part.digest()?;
    part.next_cursor(tenant)?;
    Ok(Some(part))
}

fn bounded_prefix<T: Clone + Serialize>(
    rows: &[T],
    available: usize,
) -> Result<Vec<T>, GraphFailureV1> {
    let mut result = Vec::new();
    let mut bytes = 0_usize;
    for row in rows.iter().take(GRAPH_PART_MAX_ROWS) {
        // One extra comma per row is a conservative envelope bound.
        let added = wire_len(row)?.saturating_add(1);
        if added > available.saturating_sub(bytes) {
            break;
        }
        bytes += added;
        result.push(row.clone());
    }
    if result.is_empty() {
        return Err(GraphFailureV1::ResultTooLarge);
    }
    Ok(result)
}

/// Verifies exact sequence, scope, counts, canonical body order and full
/// digest without retaining the revision. The receiver separately proves
/// native endpoint identity and atomic visibility before exposing it.
/// Consuming self on acceptance prevents reuse after a rejected part.
pub struct GraphRevisionStreamVerifierV1 {
    projection: GraphRevisionV1,
    cursor: GraphRevisionCursorV1,
    body: GraphBodyDigestV1,
}

impl GraphRevisionStreamVerifierV1 {
    pub fn new(projection: &GraphRevisionV1, tenant: &str) -> Result<Self, GraphFailureV1> {
        projection.validate(tenant)?;
        Ok(Self {
            projection: projection.clone(),
            cursor: GraphRevisionCursorV1::default(),
            body: GraphBodyDigestV1::default(),
        })
    }

    pub fn cursor(&self) -> GraphRevisionCursorV1 {
        self.cursor
    }

    pub fn accept(mut self, part: &GraphRevisionPartV1) -> Result<Self, GraphFailureV1> {
        if part.projection != self.projection || part.start != self.cursor {
            return Err(GraphFailureV1::ProjectionIncomplete);
        }
        let next = part.next_cursor(&self.projection.scope.tenant_id)?;
        match &part.rows {
            GraphRevisionPartRowsV1::Nodes(rows) => {
                for row in rows {
                    self.body.push_node(row)?;
                }
            }
            GraphRevisionPartRowsV1::Edges(rows) => {
                for row in rows {
                    self.body.push_edge(row)?;
                }
            }
        }
        self.cursor = next;
        Ok(self)
    }

    pub fn finish(self) -> Result<GraphRevisionV1, GraphFailureV1> {
        let (hash, nodes, edges) = self.body.finish();
        if self.cursor.nodes != self.projection.node_count
            || self.cursor.edges != self.projection.edge_count
            || nodes != self.projection.node_count
            || edges != self.projection.edge_count
            || hash != self.projection.content_hash
        {
            return Err(GraphFailureV1::ProjectionIncomplete);
        }
        Ok(self.projection)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(count: usize) -> (GraphRevisionV1, Vec<GraphNodeV1>, Vec<GraphEdgeV1>) {
        let origin = GraphOriginV1 {
            owner: "postgres_store".into(),
            artifact_key: "fixture".into(),
            revision: "r1".into(),
            content_hash: "a".repeat(64),
        };
        let nodes: Vec<_> = (0..count)
            .map(|index| GraphNodeV1 {
                id: GraphNodeIdV1 {
                    kind: GraphNodeKindV1::PageRevision,
                    key: format!("{index:06}-{}", "x".repeat(220)),
                    revision: "r1".into(),
                },
                origin: origin.clone(),
            })
            .collect();
        let edges: Vec<_> = nodes
            .windows(2)
            .map(|pair| GraphEdgeV1 {
                from: pair[0].id.clone(),
                to: pair[1].id.clone(),
                relation: GraphRelationV1::LinksTo,
                evidence: GraphEvidenceV1::Confirmed,
                origin: origin.clone(),
            })
            .collect();
        let revision = GraphRevisionV1 {
            scope: SiteGraphScopeV1 {
                tenant_id: "tenant".into(),
                site_key: "catalog".into(),
            },
            corpus: GraphCorpusV1::SiteRevision,
            revision: "r1".into(),
            source: origin,
            node_count: nodes.len() as u64,
            edge_count: edges.len() as u64,
            content_hash: GraphSnapshotV1::body_hash(&nodes, &edges).unwrap(),
        };
        (revision, nodes, edges)
    }

    #[test]
    fn large_revision_parts_verify_without_whole_envelope() {
        let (revision, nodes, edges) = fixture(2048);
        assert!(wire_len(&nodes).unwrap() > GRAPH_ARTIFACT_BYTES);
        let mut verifier = GraphRevisionStreamVerifierV1::new(&revision, "tenant").unwrap();
        let mut parts = 0;
        while let Some(part) =
            read_graph_revision_part(&revision, &nodes, &edges, verifier.cursor(), "tenant")
                .unwrap()
        {
            assert!(wire_len(&part).unwrap() <= GRAPH_PART_MAX_BYTES);
            verifier = verifier.accept(&part).unwrap();
            parts += 1;
        }
        assert!(parts > 2);
        assert_eq!(verifier.finish().unwrap(), revision);
    }

    #[test]
    fn rejects_missing_repeated_foreign_and_changed_parts() {
        let (revision, nodes, edges) = fixture(300);
        let fresh = || GraphRevisionStreamVerifierV1::new(&revision, "tenant").unwrap();
        let first = read_graph_revision_part(&revision, &nodes, &edges, fresh().cursor(), "tenant")
            .unwrap()
            .unwrap();
        let next = first.next_cursor("tenant").unwrap();
        let second = read_graph_revision_part(&revision, &nodes, &edges, next, "tenant")
            .unwrap()
            .unwrap();
        assert!(fresh().finish().is_err());
        assert!(fresh().accept(&second).is_err());
        assert!(fresh().accept(&first).unwrap().accept(&first).is_err());
        assert!(fresh().accept(&first).unwrap().finish().is_err());
        let mut foreign = first.clone();
        foreign.projection.scope.site_key = "other".into();
        foreign.part_hash = foreign.digest().unwrap();
        assert!(fresh().accept(&foreign).is_err());
        let mut changed = first;
        let GraphRevisionPartRowsV1::Nodes(rows) = &mut changed.rows else {
            panic!("expected nodes");
        };
        rows[0].origin.content_hash = "b".repeat(64);
        assert!(fresh().accept(&changed).is_err());
        // Re-sealing a changed part cannot change the manifest body digest.
        changed.part_hash = changed.digest().unwrap();
        let mut verifier = fresh().accept(&changed).unwrap();
        while let Some(part) =
            read_graph_revision_part(&revision, &nodes, &edges, verifier.cursor(), "tenant")
                .unwrap()
        {
            verifier = verifier.accept(&part).unwrap();
        }
        assert!(verifier.finish().is_err());
        assert!(GraphRevisionStreamVerifierV1::new(&revision, "foreign").is_err());
    }

    #[test]
    fn empty_revision_is_complete_without_empty_parts() {
        let (revision, nodes, edges) = fixture(0);
        let verifier = GraphRevisionStreamVerifierV1::new(&revision, "tenant").unwrap();
        assert!(
            read_graph_revision_part(&revision, &nodes, &edges, verifier.cursor(), "tenant")
                .unwrap()
                .is_none()
        );
        assert_eq!(verifier.finish().unwrap(), revision);
    }
}
