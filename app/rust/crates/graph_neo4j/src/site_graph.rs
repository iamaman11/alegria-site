//! Immutable native Neo4j projection of an exact typed revision.
//! Input authority must be checked by the caller before materialization.
//! This bounded adapter proves the physical representation; no public
//! operation may treat an arbitrary supplied manifest as authoritative.
use anyhow::{ensure, Context, Result};
use neo4rs::{query, Graph, Row};
use projection_contracts::graph::{
    GraphBodyDigestV1, GraphCommunityAlgorithmV1, GraphCommunityQueryV1, GraphCommunityResultV1,
    GraphCoverageV1, GraphDirectionV1, GraphEdgeV1, GraphEvidenceV1, GraphFailureV1,
    GraphNeighborhoodQueryV1, GraphNodeIdV1, GraphNodeKindV1, GraphNodeV1, GraphOriginV1,
    GraphPageRankNodeV1, GraphPageRankQueryV1, GraphPageRankResultV1, GraphRelationV1,
    GraphRevisionImpactQueryV1, GraphRevisionImpactResultV1, GraphRevisionV1,
    GraphSimilarityPairV1, GraphSimilarityQueryV1, GraphSimilarityResultV1, GraphSnapshotV1,
    GRAPH_ANALYTICS_MEMORY_BYTES, GRAPH_ARTIFACT_BYTES,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};

pub use projection_contracts::graph as contracts;

const BATCH: usize = 256;

fn uid(revision: &str, ordinal: usize) -> String {
    format!("{revision}:{ordinal}")
}

fn node_fields(node: &GraphNodeV1, ordinal: usize, key: &str) -> Vec<String> {
    vec![
        uid(key, ordinal),
        ordinal.to_string(),
        node.id.kind.as_str().into(),
        node.id.key.clone(),
        node.id.revision.clone(),
        node.origin.owner.clone(),
        node.origin.artifact_key.clone(),
        node.origin.revision.clone(),
        node.origin.content_hash.clone(),
    ]
}

fn edge_fields(
    edge: &GraphEdgeV1,
    ordinal: usize,
    key: &str,
    nodes: &BTreeMap<&GraphNodeIdV1, usize>,
) -> Vec<String> {
    vec![
        uid(key, ordinal),
        ordinal.to_string(),
        uid(key, nodes[&edge.from]),
        uid(key, nodes[&edge.to]),
        edge.relation.as_str().into(),
        edge.evidence.as_str().into(),
        edge.origin.owner.clone(),
        edge.origin.artifact_key.clone(),
        edge.origin.revision.clone(),
        edge.origin.content_hash.clone(),
    ]
}

async fn manifest_exists(graph: &Graph, expected: &GraphRevisionV1) -> Result<bool> {
    let key = expected.physical_key()?;
    let mut rows = graph
        .execute(
            query(
                "MATCH (m:SiteGraphRevision {revision_key:$key}) \
                 RETURN m.tenant_id AS tenant,m.site_key AS site,m.revision AS revision,m.corpus AS corpus, \
                 m.content_hash AS hash,m.node_count AS nodes,m.edge_count AS edges, \
                 m.origin_owner AS owner,m.origin_key AS artifact, \
                 m.origin_revision AS origin_revision,m.origin_hash AS origin_hash",
            )
            .param("key", key),
        )
        .await?;
    let Some(row) = rows.next().await? else {
        return Ok(false);
    };
    ensure!(
        row.get::<String>("tenant")? == expected.scope.tenant_id
            && row.get::<String>("site")? == expected.scope.site_key
            && row.get::<String>("revision")? == expected.revision
            && row.get::<String>("corpus")? == expected.corpus.physical_key()
            && row.get::<String>("hash")? == expected.content_hash
            && row.get::<i64>("nodes")? == i64::try_from(expected.node_count)?
            && row.get::<i64>("edges")? == i64::try_from(expected.edge_count)?
            && origin(&row)? == expected.source
            && rows.next().await?.is_none(),
        GraphFailureV1::ProjectionStale
    );
    Ok(true)
}

fn origin(row: &Row) -> Result<GraphOriginV1> {
    Ok(GraphOriginV1 {
        owner: row.get("owner")?,
        artifact_key: row.get("artifact")?,
        revision: row.get("origin_revision")?,
        content_hash: row.get("origin_hash")?,
    })
}

/// Atomically create a new physical revision. A repeated exact request
/// only verifies existing bytes, while a changed same revision is refused.
pub async fn materialize(graph: &Graph, full: &GraphSnapshotV1, tenant: &str) -> Result<()> {
    full.validate(tenant)?;
    ensure!(
        full.coverage == GraphCoverageV1::WholeRevision,
        GraphFailureV1::ProjectionIncomplete
    );
    super::schema::verify_projection_schema(graph).await?;
    let expected = &full.projection;
    if manifest_exists(graph, expected).await? {
        return scan_revision(graph, expected, tenant, |_, _| Ok(()), |_| Ok(())).await;
    }

    let key = expected.physical_key()?;
    let nodes: BTreeMap<_, _> = full
        .nodes
        .iter()
        .enumerate()
        .map(|(ordinal, node)| (&node.id, ordinal))
        .collect();
    let mut tx = graph.start_txn().await.context("begin graph revision")?;
    tx.run(
        query(
            "CREATE (:SiteGraphRevision {revision_key:$key,tenant_id:$tenant,site_key:$site, \
             revision:$revision,corpus:$corpus,content_hash:$hash,node_count:$nodes,edge_count:$edges, \
             origin_owner:$owner,origin_key:$artifact,origin_revision:$origin_revision, \
             origin_hash:$origin_hash})",
        )
        .param("key", key.clone())
        .param("tenant", expected.scope.tenant_id.clone())
        .param("site", expected.scope.site_key.clone())
        .param("revision", expected.revision.clone())
        .param("corpus", expected.corpus.physical_key())
        .param("hash", expected.content_hash.clone())
        .param("nodes", i64::try_from(expected.node_count)?)
        .param("edges", i64::try_from(expected.edge_count)?)
        .param("owner", expected.source.owner.clone())
        .param("artifact", expected.source.artifact_key.clone())
        .param("origin_revision", expected.source.revision.clone())
        .param("origin_hash", expected.source.content_hash.clone()),
    )
    .await?;
    for (batch, chunk) in full.nodes.chunks(BATCH).enumerate() {
        let rows: Vec<_> = chunk
            .iter()
            .enumerate()
            .map(|(i, node)| node_fields(node, batch * BATCH + i, &key))
            .collect();
        tx.run(
            query(
                "UNWIND $rows AS n \
                 CREATE (:SiteGraphNode {uid:n[0],revision_key:$key,ordinal:toInteger(n[1]), \
                 kind:n[2],business_key:n[3],business_revision:n[4],origin_owner:n[5], \
                 origin_key:n[6],origin_revision:n[7],origin_hash:n[8]})",
            )
            .param("key", key.clone())
            .param("rows", rows),
        )
        .await?;
    }
    for (batch, chunk) in full.edges.chunks(BATCH).enumerate() {
        let rows: Vec<_> = chunk
            .iter()
            .enumerate()
            .map(|(i, edge)| edge_fields(edge, batch * BATCH + i, &key, &nodes))
            .collect();
        tx.run(
            query(
                "UNWIND $rows AS e \
                 MATCH (a:SiteGraphNode {uid:e[2],revision_key:$key}) \
                 MATCH (b:SiteGraphNode {uid:e[3],revision_key:$key}) \
                 CREATE (a)-[:SITE_GRAPH_EDGE {uid:e[0],revision_key:$key,ordinal:toInteger(e[1]), \
                 relation:e[4],evidence:e[5],origin_owner:e[6],origin_key:e[7], \
                 origin_revision:e[8],origin_hash:e[9]}]->(b)",
            )
            .param("key", key.clone())
            .param("rows", rows),
        )
        .await?;
    }
    tx.commit().await.context("commit graph revision")?;
    // scan_revision validates every ordered identity, count and the BLAKE3
    // body digest without building a second copy under the wire budget.
    scan_revision(graph, expected, tenant, |_, _| Ok(()), |_| Ok(())).await
}

fn ordinal(row: &Row, name: &str) -> Result<usize> {
    Ok(usize::try_from(row.get::<i64>(name)?)?)
}

const NODE_COLUMNS: &str = "n.uid AS uid,n.ordinal AS ordinal,n.kind AS kind, \
    n.business_key AS key,n.business_revision AS revision, \
    n.origin_owner AS owner,n.origin_key AS artifact, \
    n.origin_revision AS origin_revision,n.origin_hash AS origin_hash";
const EDGE_COLUMNS: &str = "e.uid AS uid,e.ordinal AS ordinal,e.revision_key AS revision_key, \
    a.uid AS from_uid,a.ordinal AS from_ordinal,a.revision_key AS from_revision, \
    b.uid AS to_uid,b.ordinal AS to_ordinal,b.revision_key AS to_revision, \
    a:SiteGraphNode AS from_label,b:SiteGraphNode AS to_label, \
    a.kind AS from_kind,a.business_key AS from_key,a.business_revision AS from_business_revision, \
    b.kind AS to_kind,b.business_key AS to_key,b.business_revision AS to_business_revision, \
    a.origin_owner AS from_owner,a.origin_key AS from_artifact, \
    a.origin_revision AS from_origin_revision,a.origin_hash AS from_origin_hash, \
    b.origin_owner AS to_owner,b.origin_key AS to_artifact, \
    b.origin_revision AS to_origin_revision,b.origin_hash AS to_origin_hash, \
    e.relation AS relation,e.evidence AS evidence,e.origin_owner AS owner, \
    e.origin_key AS artifact,e.origin_revision AS origin_revision,e.origin_hash AS origin_hash";

fn decode_node(row: &Row, key: &str, expected: &GraphRevisionV1) -> Result<(usize, GraphNodeV1)> {
    let index = ordinal(row, "ordinal")?;
    ensure!(
        (index as u64) < expected.node_count && row.get::<String>("uid")? == uid(key, index),
        GraphFailureV1::ProjectionIncomplete
    );
    let node = GraphNodeV1 {
        id: GraphNodeIdV1 {
            kind: GraphNodeKindV1::from_wire(&row.get::<String>("kind")?)?,
            key: row.get("key")?,
            revision: row.get("revision")?,
        },
        origin: origin(row)?,
    };
    ensure!(
        node.id.valid() && node.origin.valid(),
        GraphFailureV1::InvalidSnapshot
    );
    Ok((index, node))
}

fn decode_endpoint(
    row: &Row,
    prefix: &str,
    key: &str,
    expected: &GraphRevisionV1,
) -> Result<(usize, GraphNodeV1)> {
    let index = ordinal(row, &format!("{prefix}_ordinal"))?;
    ensure!(
        (index as u64) < expected.node_count
            && row.get::<String>(&format!("{prefix}_uid"))? == uid(key, index)
            && row.get::<String>(&format!("{prefix}_revision"))? == key
            && row.get::<bool>(&format!("{prefix}_label"))?,
        GraphFailureV1::ProjectionIncomplete
    );
    let node = GraphNodeV1 {
        id: GraphNodeIdV1 {
            kind: GraphNodeKindV1::from_wire(&row.get::<String>(&format!("{prefix}_kind"))?)?,
            key: row.get(&format!("{prefix}_key"))?,
            revision: row.get(&format!("{prefix}_business_revision"))?,
        },
        origin: GraphOriginV1 {
            owner: row.get(&format!("{prefix}_owner"))?,
            artifact_key: row.get(&format!("{prefix}_artifact"))?,
            revision: row.get(&format!("{prefix}_origin_revision"))?,
            content_hash: row.get(&format!("{prefix}_origin_hash"))?,
        },
    };
    ensure!(
        node.id.valid() && node.origin.valid(),
        GraphFailureV1::InvalidSnapshot
    );
    Ok((index, node))
}

struct PhysicalEdge {
    ordinal: usize,
    from: (usize, GraphNodeV1),
    to: (usize, GraphNodeV1),
    edge: GraphEdgeV1,
}

fn decode_edge(row: &Row, key: &str, expected: &GraphRevisionV1) -> Result<PhysicalEdge> {
    let index = ordinal(row, "ordinal")?;
    ensure!(
        (index as u64) < expected.edge_count
            && row.get::<String>("uid")? == uid(key, index)
            && row.get::<String>("revision_key")? == key,
        GraphFailureV1::ProjectionIncomplete
    );
    let from = decode_endpoint(row, "from", key, expected)?;
    let to = decode_endpoint(row, "to", key, expected)?;
    let edge = GraphEdgeV1 {
        from: from.1.id.clone(),
        to: to.1.id.clone(),
        relation: GraphRelationV1::from_wire(&row.get::<String>("relation")?)?,
        evidence: GraphEvidenceV1::from_wire(&row.get::<String>("evidence")?)?,
        origin: origin(row)?,
    };
    ensure!(
        edge.from != edge.to && edge.origin.valid(),
        GraphFailureV1::InvalidSnapshot
    );
    Ok(PhysicalEdge {
        ordinal: index,
        from,
        to,
        edge,
    })
}

// Both sequential scan callbacks share one local budget. The atomic
// counter is Sync so their async owner Activity remains Send; it does
// not introduce shared state between invocations or parallel scans.
fn check_budget(bytes: &AtomicUsize, added: usize) -> Result<()> {
    bytes
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
            current
                .checked_add(added)
                .filter(|total| *total <= GRAPH_ARTIFACT_BYTES)
        })
        .map_err(|_| GraphFailureV1::ResultTooLarge)?;
    Ok(())
}

/// Verify the full ordered body by streaming native rows. Callers choose
/// whether to retain a bounded result or just corroborate selected objects.
async fn scan_revision(
    graph: &Graph,
    expected: &GraphRevisionV1,
    tenant: &str,
    on_node: impl FnMut(usize, GraphNodeV1) -> Result<()>,
    on_edge: impl FnMut(PhysicalEdge) -> Result<()>,
) -> Result<()> {
    scan_revision_with_state(
        graph,
        expected,
        tenant,
        &mut (on_node, on_edge),
        |callbacks, index, node| (callbacks.0)(index, node),
        |callbacks, edge| (callbacks.1)(edge),
    )
    .await
}

async fn scan_revision_with_state<S>(
    graph: &Graph,
    expected: &GraphRevisionV1,
    tenant: &str,
    state: &mut S,
    mut on_node: impl FnMut(&mut S, usize, GraphNodeV1) -> Result<()>,
    mut on_edge: impl FnMut(&mut S, PhysicalEdge) -> Result<()>,
) -> Result<()> {
    expected.validate(tenant)?;
    ensure!(
        manifest_exists(graph, expected).await?,
        GraphFailureV1::ProjectionUnavailable
    );
    let key = expected.physical_key()?;
    let mut digest = GraphBodyDigestV1::default();
    let cypher = format!(
        "MATCH (n:SiteGraphNode {{revision_key:$key}}) RETURN {NODE_COLUMNS} ORDER BY ordinal"
    );
    let mut rows = graph
        .execute(query(&cypher).param("key", key.clone()))
        .await?;
    let mut count = 0;
    while let Some(row) = rows.next().await? {
        let (index, node) = decode_node(&row, &key, expected)?;
        ensure!(index == count, GraphFailureV1::ProjectionIncomplete);
        digest.push_node(&node)?;
        on_node(state, index, node)?;
        count += 1;
    }
    ensure!(
        count as u64 == expected.node_count,
        GraphFailureV1::ProjectionIncomplete
    );
    let cypher = format!(
        "MATCH (a)-[e:SITE_GRAPH_EDGE]->(b) \
         WHERE e.revision_key=$key OR a.revision_key=$key OR b.revision_key=$key \
         WITH a,b,e ORDER BY e.ordinal RETURN {EDGE_COLUMNS}"
    );
    let mut rows = graph
        .execute(query(&cypher).param("key", key.clone()))
        .await?;
    let mut count = 0;
    while let Some(row) = rows.next().await? {
        let edge = decode_edge(&row, &key, expected)?;
        ensure!(edge.ordinal == count, GraphFailureV1::ProjectionIncomplete);
        digest.push_edge(&edge.edge)?;
        on_edge(state, edge)?;
        count += 1;
    }
    let (hash, nodes, edges) = digest.finish();
    ensure!(
        nodes == expected.node_count
            && edges == expected.edge_count
            && hash == expected.content_hash,
        GraphFailureV1::ProjectionIncomplete
    );
    ensure!(
        manifest_exists(graph, expected).await?,
        GraphFailureV1::ProjectionUnavailable
    );
    Ok(())
}

/// Read a complete transported revision. Only this operation is limited
/// by the full artifact budget; the bounded neighborhood is not.
pub async fn read_revision(
    graph: &Graph,
    expected: &GraphRevisionV1,
    tenant: &str,
) -> Result<GraphSnapshotV1> {
    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    let bytes = AtomicUsize::new(0);
    scan_revision(
        graph,
        expected,
        tenant,
        |_, node| {
            check_budget(&bytes, node.wire_len()?)?;
            nodes.push(node);
            Ok(())
        },
        |edge| {
            check_budget(&bytes, edge.edge.wire_len()?)?;
            edges.push(edge.edge);
            Ok(())
        },
    )
    .await?;
    Ok(GraphSnapshotV1 {
        projection: expected.clone(),
        coverage: GraphCoverageV1::WholeRevision,
        nodes,
        edges,
        snapshot_hash: String::new(),
    }
    .seal(tenant)?)
}

/// Neo4j expands one scoped native adjacency at a time. Rust retains only
/// the requested bounded nodes/edges and determines deterministic coverage.
/// The final scan verifies the whole immutable revision and selected bytes
/// without constructing a whole-site artifact. Only the installed owner
/// may write published revisions; this is not database snapshot isolation
/// against arbitrary concurrent administrative mutation.
pub async fn neighborhood(
    graph: &Graph,
    request: &GraphNeighborhoodQueryV1,
    tenant: &str,
) -> Result<GraphSnapshotV1> {
    let (snapshot, _, _) = neighborhood_with_ordinals(graph, request, tenant).await?;
    Ok(snapshot)
}

async fn neighborhood_with_ordinals(
    graph: &Graph,
    request: &GraphNeighborhoodQueryV1,
    tenant: &str,
) -> Result<(GraphSnapshotV1, usize, Vec<usize>)> {
    use GraphDirectionV1::{Both, Incoming, Outgoing};
    request.validate(tenant)?;
    let expected = &request.projection;
    let selection = &request.selection;
    ensure!(
        manifest_exists(graph, expected).await?,
        GraphFailureV1::ProjectionUnavailable
    );
    let key = expected.physical_key()?;
    let cypher = format!(
        "MATCH (n:SiteGraphNode {{revision_key:$key,kind:$kind, \
         business_key:$root,business_revision:$revision}}) RETURN {NODE_COLUMNS}"
    );
    let mut rows = graph
        .execute(
            query(&cypher)
                .param("key", key.clone())
                .param("kind", selection.root.kind.as_str())
                .param("root", selection.root.key.clone())
                .param("revision", selection.root.revision.clone()),
        )
        .await?;
    let row = rows.next().await?.context(GraphFailureV1::InvalidQuery)?;
    let (root_index, root) = decode_node(&row, &key, expected)?;
    ensure!(
        root.id == selection.root && rows.next().await?.is_none(),
        GraphFailureV1::ProjectionIncomplete
    );
    let bytes = AtomicUsize::new(0);
    check_budget(&bytes, root.wire_len()?)?;
    let mut nodes = BTreeMap::from([(root_index, (root, 0_u8))]);
    let mut queue = VecDeque::from([root_index]);
    let mut edges = BTreeMap::<usize, GraphEdgeV1>::new();
    let relations: Vec<_> = selection
        .relations
        .iter()
        .map(|r| r.as_str().to_string())
        .collect();
    let incoming = matches!(selection.direction, Incoming | Both);
    let outgoing = matches!(selection.direction, Outgoing | Both);
    let cypher = format!(
        "MATCH (n:SiteGraphNode {{uid:$uid,revision_key:$key}})-[e:SITE_GRAPH_EDGE]-(other:SiteGraphNode) \
         WHERE e.revision_key=$key AND other.revision_key=$key AND e.relation IN $relations \
           AND (($incoming AND endNode(e)=n) OR ($outgoing AND startNode(e)=n)) \
         WITH e,startNode(e) AS a,endNode(e) AS b RETURN {EDGE_COLUMNS} ORDER BY ordinal"
    );
    let mut depth_boundary = false;
    let mut budget_boundary = false;
    while let Some(index) = queue.pop_front() {
        let depth = nodes[&index].1;
        let mut rows = graph
            .execute(
                query(&cypher)
                    .param("uid", uid(&key, index))
                    .param("key", key.clone())
                    .param("relations", relations.clone())
                    .param("incoming", incoming)
                    .param("outgoing", outgoing),
            )
            .await?;
        while let Some(row) = rows.next().await? {
            let physical = decode_edge(&row, &key, expected)?;
            if edges.contains_key(&physical.ordinal) {
                continue;
            }
            let (current, neighbor) = if physical.from.0 == index && outgoing {
                (&physical.from, physical.to)
            } else if physical.to.0 == index && incoming {
                (&physical.to, physical.from)
            } else {
                anyhow::bail!(GraphFailureV1::ProjectionIncomplete);
            };
            ensure!(
                current.1 == nodes[&index].0
                    && selection.relations.contains(&physical.edge.relation),
                GraphFailureV1::ProjectionIncomplete
            );
            let known = nodes.contains_key(&neighbor.0);
            if depth == selection.max_hops && !known {
                depth_boundary = true;
                continue;
            }
            if edges.len() == usize::from(selection.max_edges)
                || (!known && nodes.len() == usize::from(selection.max_nodes))
            {
                budget_boundary = true;
                continue;
            }
            if known {
                ensure!(
                    nodes[&neighbor.0].0 == neighbor.1,
                    GraphFailureV1::ProjectionIncomplete
                );
            } else {
                check_budget(&bytes, neighbor.1.wire_len()?)?;
                queue.push_back(neighbor.0);
                nodes.insert(neighbor.0, (neighbor.1, depth + 1));
            }
            check_budget(&bytes, physical.edge.wire_len()?)?;
            edges.insert(physical.ordinal, physical.edge);
        }
    }

    // Corroborate every returned object and every omitted eligible edge
    // while verifying the canonical full revision digest. An omitted edge
    // is legitimate only at the declared hop or result-budget boundary.
    let mut verified_nodes = 0;
    let mut verified_edges = 0;
    let mut checked_depth = false;
    let mut checked_budget = false;
    scan_revision(
        graph,
        expected,
        tenant,
        |index, node| {
            if let Some((selected, _)) = nodes.get(&index) {
                ensure!(selected == &node, GraphFailureV1::ProjectionIncomplete);
                verified_nodes += 1;
            }
            Ok(())
        },
        |physical| {
            if let Some(edge) = edges.get(&physical.ordinal) {
                ensure!(edge == &physical.edge, GraphFailureV1::ProjectionIncomplete);
                verified_edges += 1;
                return Ok(());
            }
            if !selection.relations.contains(&physical.edge.relation) {
                return Ok(());
            }
            for (from, to, enabled) in [
                (physical.from.0, physical.to.0, outgoing),
                (physical.to.0, physical.from.0, incoming),
            ] {
                if !enabled {
                    continue;
                }
                if let Some((_, depth)) = nodes.get(&from) {
                    let known = nodes.contains_key(&to);
                    if *depth == selection.max_hops && !known {
                        checked_depth = true;
                    } else {
                        ensure!(
                            edges.len() == usize::from(selection.max_edges)
                                || (!known && nodes.len() == usize::from(selection.max_nodes)),
                            GraphFailureV1::ProjectionIncomplete
                        );
                        checked_budget = true;
                    }
                }
            }
            Ok(())
        },
    )
    .await?;
    ensure!(
        verified_nodes == nodes.len()
            && verified_edges == edges.len()
            && checked_depth == depth_boundary
            && checked_budget == budget_boundary,
        GraphFailureV1::ProjectionIncomplete
    );

    let ordinals = edges.keys().copied().collect();
    let snapshot = GraphSnapshotV1 {
        projection: expected.clone(),
        coverage: GraphCoverageV1::BoundedNeighborhood {
            selection: selection.clone(),
            depth_boundary,
            budget_boundary,
        },
        nodes: nodes.into_values().map(|(node, _)| node).collect(),
        edges: edges.into_values().collect(),
        snapshot_hash: String::new(),
    }
    .seal(tenant)?;
    Ok((snapshot, root_index, ordinals))
}

/// G02's path view uses Neo4j's native acyclic traversal on the verified
/// bounded edge set. The DTO exposes its own canonical edge indices only.
pub async fn neighborhood_v2(
    graph: &Graph,
    request: &GraphNeighborhoodQueryV1,
    tenant: &str,
) -> Result<contracts::stage4::GraphNeighborhoodV2> {
    use contracts::stage4::{DependencySnapshotV2, GraphNeighborhoodV2, NeighborhoodPathV2};

    const PATH_LIMIT: usize = 256;
    let (snapshot, root, ordinals) = neighborhood_with_ordinals(graph, request, tenant).await?;
    let key = request.projection.physical_key()?;
    let ordinal_values = ordinals
        .iter()
        .map(|&index| i64::try_from(index))
        .collect::<Result<Vec<_>, _>>()?;
    let rel = "[e:SITE_GRAPH_EDGE WHERE e.revision_key = $key AND e.ordinal IN $ordinals]";
    let pattern = match request.selection.direction {
        GraphDirectionV1::Incoming => format!("<-{rel}-"),
        GraphDirectionV1::Outgoing => format!("-{rel}->"),
        GraphDirectionV1::Both => format!("-{rel}-"),
    };
    let cypher = format!(
        "CYPHER 25 MATCH p = ACYCLIC (:SiteGraphNode {{uid:$root,revision_key:$key}})         {pattern}{{1,{}}}(:SiteGraphNode)          RETURN [r IN relationships(p) | r.ordinal] AS ordinals LIMIT $limit",
        request.selection.max_hops,
    );
    let mut rows = graph
        .execute(
            query(&cypher)
                .param("key", key.clone())
                .param("root", uid(&key, root))
                .param("ordinals", ordinal_values)
                .param("limit", (PATH_LIMIT + 1) as i64),
        )
        .await?;
    let mut paths = Vec::new();
    let mut path_limit_reached = false;
    while let Some(row) = rows.next().await? {
        if paths.len() == PATH_LIMIT {
            paths.clear();
            path_limit_reached = true;
            break;
        }
        let mut path = NeighborhoodPathV2 {
            nodes: vec![request.selection.root.clone()],
            edges: Vec::new(),
        };
        let row_ordinals: Vec<i64> = row.get("ordinals")?;
        for ordinal in row_ordinals {
            let index = ordinals
                .binary_search(&usize::try_from(ordinal)?)
                .map_err(|_| GraphFailureV1::ProjectionIncomplete)?;
            let edge = &snapshot.edges[index];
            let current = path
                .nodes
                .last()
                .ok_or(GraphFailureV1::ProjectionIncomplete)?;
            let next = if current == &edge.from
                && request.selection.direction != GraphDirectionV1::Incoming
            {
                &edge.to
            } else if current == &edge.to
                && request.selection.direction != GraphDirectionV1::Outgoing
            {
                &edge.from
            } else {
                anyhow::bail!(GraphFailureV1::ProjectionIncomplete);
            };
            ensure!(
                !path.nodes.contains(next),
                GraphFailureV1::ProjectionIncomplete
            );
            path.nodes.push(next.clone());
            path.edges.push(index);
        }
        paths.push(path);
    }
    paths.sort_by(|left, right| left.edges.cmp(&right.edges));
    Ok(GraphNeighborhoodV2 {
        dependency_snapshot: DependencySnapshotV2::from_snapshot(snapshot, tenant)?,
        paths,
        path_limit_reached,
    })
}

/// Read structural link evidence only from a complete, verified site revision.
/// Caller-side source authority and current CMS eligibility remain mandatory.
pub async fn link_candidates(
    graph: &Graph,
    revision: &GraphRevisionV1,
    selection: &contracts::GraphLinkCandidateSelectionV1,
    tenant: &str,
) -> Result<contracts::GraphLinkCandidateResultV1> {
    let mut scan = contracts::GraphLinkCandidateScanV1::new(revision, selection, tenant)?;
    scan_revision_with_state(
        graph,
        revision,
        tenant,
        &mut scan,
        |scan, _, node| Ok(scan.push_node(&node)?),
        |scan, edge| Ok(scan.push_edge(&edge.edge)?),
    )
    .await?;
    Ok(scan.finish()?)
}

/// Exact incoming dependency closure, with the original snapshot as evidence.
pub async fn impact(
    graph: &Graph,
    request: &GraphRevisionImpactQueryV1,
    tenant: &str,
) -> Result<GraphRevisionImpactResultV1> {
    request.validate(tenant)?;
    let snapshot = neighborhood(graph, &request.neighborhood(), tenant).await?;
    ensure!(
        snapshot.projection == request.projection,
        GraphFailureV1::ProjectionIncomplete
    );
    Ok(GraphRevisionImpactResultV1::from_snapshot(
        snapshot,
        request.selection.clone(),
        tenant,
    )?)
}

/// Compute native GDS PageRank; never writes scores or changes durable truth.
/// Verify every native row and exact selected revision before returning top-K.
pub async fn page_rank(
    graph: &Graph,
    request: &GraphPageRankQueryV1,
    tenant: &str,
) -> Result<GraphPageRankResultV1> {
    request.validate(tenant)?;
    let name = analytics_name()?;
    with_analytics_projection(graph, &name, page_rank_inner(graph, request, tenant, &name)).await
}

fn analytics_name() -> Result<String> {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    Ok(format!(
        "alegria-gds-{}-{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ))
}

async fn with_analytics_projection<T>(
    graph: &Graph,
    name: &str,
    operation: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    use std::time::Duration;

    let result = tokio::time::timeout(Duration::from_secs(240), operation)
        .await
        .map_err(|_| anyhow::Error::new(GraphFailureV1::ProjectionUnavailable))
        .and_then(|result| result);
    let cleanup = tokio::time::timeout(Duration::from_secs(15), async {
        let mut dropped = graph
            .execute(
                query(
                    "CYPHER 25 CALL gds.graph.drop($name,false) YIELD graphName RETURN graphName",
                )
                .param("name", name),
            )
            .await
            .context("gds_cleanup.drop_execute")?;
        if let Some(row) = dropped.next().await.context("gds_cleanup.drop_read")? {
            ensure!(
                row.get::<String>("graphName")
                    .context("gds_cleanup.drop_decode")?
                    == name,
                "gds_cleanup.drop_identity"
            );
            ensure!(
                dropped
                    .next()
                    .await
                    .context("gds_cleanup.drop_read")?
                    .is_none(),
                "gds_cleanup.drop_cardinality"
            );
        }
        let mut rows = graph
            .execute(
                query("CYPHER 25 RETURN gds.graph.exists($name) AS present").param("name", name),
            )
            .await
            .context("gds_cleanup.exists_execute")?;
        let row = rows
            .next()
            .await
            .context("gds_cleanup.exists_read")?
            .context("gds_cleanup.exists_missing")?;
        ensure!(
            !row.get::<bool>("present")
                .context("gds_cleanup.exists_decode")?,
            "gds_cleanup.still_present"
        );
        ensure!(
            rows.next()
                .await
                .context("gds_cleanup.exists_read")?
                .is_none(),
            "gds_cleanup.exists_cardinality"
        );
        Ok::<(), anyhow::Error>(())
    })
    .await;
    match &cleanup {
        Ok(Err(error)) => eprintln!("GRAPH_GDS_CLEANUP_PHASE={error}"),
        Err(_) => eprintln!("GRAPH_GDS_CLEANUP_PHASE=deadline"),
        Ok(Ok(())) => {}
    }
    finish_analytics_projection(result, matches!(cleanup, Ok(Ok(()))), name)
}

/// Never turn a failed analysis into a different failure just because
/// releasing its temporary projection also failed. A successful analysis
/// still requires confirmed cleanup before returning its result.
fn finish_analytics_projection<T>(
    result: Result<T>,
    cleanup_confirmed: bool,
    name: &str,
) -> Result<T> {
    if !cleanup_confirmed {
        // The name is generated locally by analytics_name, not from site data.
        eprintln!("GRAPH_GDS_CLEANUP_UNCONFIRMED name={name}");
        return result.and_then(|_| Err(GraphFailureV1::ProjectionUnavailable.into()));
    }
    result
}

async fn project_analytics(
    graph: &Graph,
    expected: &GraphRevisionV1,
    tenant: &str,
    relations: &BTreeSet<GraphRelationV1>,
    include_candidates: bool,
    name: &str,
    undirected: bool,
) -> Result<(BTreeMap<usize, GraphNodeIdV1>, u64)> {
    let mut identities = BTreeMap::new();
    let mut selected_edges = 0_u64;
    scan_revision(
        graph,
        expected,
        tenant,
        |ordinal, node| {
            identities.insert(ordinal, node.id);
            Ok(())
        },
        |edge| {
            if relations.contains(&edge.edge.relation)
                && (include_candidates || edge.edge.evidence == GraphEvidenceV1::Confirmed)
            {
                selected_edges += 1;
            }
            Ok(())
        },
    )
    .await?;
    if identities.is_empty() {
        return Ok((identities, selected_edges));
    }
    let key = expected.physical_key()?;
    let relations: Vec<_> = relations.iter().map(|r| r.as_str().to_string()).collect();
    let orientation: Vec<String> = if undirected {
        vec!["*".into()]
    } else {
        Vec::new()
    };
    let mut rows = graph
        .execute(
            query(
                "CYPHER 25 MATCH (n:SiteGraphNode {revision_key:$key}) \
                 OPTIONAL MATCH (n)-[e:SITE_GRAPH_EDGE {revision_key:$key}]->\
                 (m:SiteGraphNode {revision_key:$key}) \
                 WHERE e.relation IN $relations AND ($candidates OR e.evidence='confirmed') \
                 WITH gds.graph.project($name,n,m,{}, {undirectedRelationshipTypes:$orientation}) AS g \
                 RETURN g.nodeCount AS nodes,g.relationshipCount AS edges",
            )
            .param("key", key)
            .param("relations", relations)
            .param("candidates", include_candidates)
            .param("orientation", orientation)
            .param("name", name),
        )
        .await?;
    let counts = rows
        .next()
        .await?
        .context(GraphFailureV1::ProjectionIncomplete)?;
    let expected_edges = if undirected {
        selected_edges * 2
    } else {
        selected_edges
    };
    ensure!(
        counts.get::<i64>("nodes")? == i64::try_from(expected.node_count)?
            && counts.get::<i64>("edges")? == i64::try_from(expected_edges)?
            && rows.next().await?.is_none(),
        GraphFailureV1::ProjectionIncomplete
    );
    Ok((identities, selected_edges))
}

fn analytics_node(
    row: &Row,
    key: &str,
    identities: &mut BTreeMap<usize, GraphNodeIdV1>,
) -> Result<GraphNodeIdV1> {
    let index = ordinal(row, "ordinal")?;
    ensure!(
        row.get::<String>("revision")? == key && row.get::<String>("uid")? == uid(key, index),
        GraphFailureV1::ProjectionIncomplete
    );
    Ok(identities
        .remove(&index)
        .context(GraphFailureV1::ProjectionIncomplete)?)
}

async fn page_rank_inner(
    graph: &Graph,
    request: &GraphPageRankQueryV1,
    tenant: &str,
    name: &str,
) -> Result<GraphPageRankResultV1> {
    let expected = &request.projection;
    let selection = &request.selection;
    let (mut identities, selected_edges) = project_analytics(
        graph,
        expected,
        tenant,
        &selection.relations,
        selection.include_candidates,
        name,
        false,
    )
    .await?;
    let mut result = GraphPageRankResultV1 {
        projection: expected.clone(),
        selection: selection.clone(),
        gds_version: super::capability::GDS_VERSION.into(),
        scored_nodes: expected.node_count,
        selected_edges,
        estimated_algorithm_bytes_max: 0,
        top: Vec::new(),
    };
    if identities.is_empty() {
        result.validate(tenant)?;
        return Ok(result);
    }

    let key = expected.physical_key()?;
    let damping = f64::from(selection.damping_millis) / 1000.0;
    let iterations = i64::from(selection.max_iterations);
    let mut rows = graph
        .execute(
            query(
                "CYPHER 25 CALL gds.pageRank.stream.estimate($name,\
                 {concurrency:1,dampingFactor:$damping,maxIterations:$iterations,tolerance:0.0000001}) \
                 YIELD nodeCount,relationshipCount,bytesMax RETURN nodeCount,relationshipCount,bytesMax",
            )
            .param("name", name)
            .param("damping", damping)
            .param("iterations", iterations),
        )
        .await?;
    let estimate = rows
        .next()
        .await?
        .context(GraphFailureV1::ProjectionUnavailable)?;
    ensure!(
        estimate.get::<i64>("nodeCount")? == i64::try_from(expected.node_count)?
            && estimate.get::<i64>("relationshipCount")? == i64::try_from(selected_edges)?
            && rows.next().await?.is_none(),
        GraphFailureV1::ProjectionIncomplete
    );
    result.estimated_algorithm_bytes_max = u64::try_from(estimate.get::<i64>("bytesMax")?)?;
    ensure!(
        result.estimated_algorithm_bytes_max <= GRAPH_ANALYTICS_MEMORY_BYTES,
        GraphFailureV1::ResultTooLarge
    );

    let mut rows = graph
        .execute(
            query(
                "CYPHER 25 CALL gds.pageRank.stream($name,\
                 {concurrency:1,dampingFactor:$damping,maxIterations:$iterations,tolerance:0.0000001}) \
                 YIELD nodeId,score WITH gds.util.asNode(nodeId) AS n,score \
                 RETURN n.revision_key AS revision,n.ordinal AS ordinal,n.uid AS uid,score",
            )
            .param("name", name)
            .param("damping", damping)
            .param("iterations", iterations),
        )
        .await?;
    while let Some(row) = rows.next().await? {
        let score: f64 = row.get("score")?;
        ensure!(
            score.is_finite() && score >= 0.0,
            GraphFailureV1::ProjectionIncomplete
        );
        let node = analytics_node(&row, &key, &mut identities)?;
        let limit = usize::from(selection.top_k);
        let index = result.top.partition_point(|entry| {
            entry.score.total_cmp(&score).is_gt()
                || (entry.score.total_cmp(&score).is_eq() && entry.node < node)
        });
        if index < limit {
            result
                .top
                .insert(index, GraphPageRankNodeV1 { node, score });
            result.top.truncate(limit);
        }
    }
    ensure!(identities.is_empty(), GraphFailureV1::ProjectionIncomplete);
    // Recheck the native revision after the read-only algorithm as well.
    scan_revision(graph, expected, tenant, |_, _| Ok(()), |_| Ok(())).await?;
    result.validate(tenant)?;
    Ok(result)
}

/// WCC, Louvain and Leiden are actual native GDS procedures. All use
/// the same immutable revision projection and canonical business IDs.
pub async fn communities(
    graph: &Graph,
    request: &GraphCommunityQueryV1,
    tenant: &str,
) -> Result<GraphCommunityResultV1> {
    request.validate(tenant)?;
    let name = analytics_name()?;
    with_analytics_projection(
        graph,
        &name,
        communities_inner(graph, request, tenant, &name),
    )
    .await
}

async fn communities_inner(
    graph: &Graph,
    request: &GraphCommunityQueryV1,
    tenant: &str,
    name: &str,
) -> Result<GraphCommunityResultV1> {
    let expected = &request.projection;
    let selection = &request.selection;
    let (mut identities, selected_edges) = project_analytics(
        graph,
        expected,
        tenant,
        &selection.relations,
        selection.include_candidates,
        name,
        true,
    )
    .await?;
    let mut result = GraphCommunityResultV1 {
        projection: expected.clone(),
        selection: selection.clone(),
        gds_version: super::capability::GDS_VERSION.into(),
        selected_edges,
        estimated_algorithm_bytes_max: 0,
        groups: Vec::new(),
    };
    if identities.is_empty() {
        result.validate(tenant)?;
        return Ok(result);
    }
    // Only closed enum variants select procedures or configuration syntax.
    let (procedure, column, config, seed) = match selection.algorithm {
        GraphCommunityAlgorithmV1::Wcc => ("gds.wcc.stream", "componentId", "{concurrency:1}", 0),
        GraphCommunityAlgorithmV1::Louvain => {
            ("gds.louvain.stream", "communityId", "{concurrency:1}", 0)
        }
        GraphCommunityAlgorithmV1::Leiden { random_seed } => (
            "gds.leiden.stream",
            "communityId",
            "{concurrency:1,randomSeed:$seed}",
            i64::from(random_seed),
        ),
    };
    let estimate_cypher = format!(
        "CYPHER 25 CALL {procedure}.estimate($name,{config}) \
         YIELD nodeCount,relationshipCount,bytesMax RETURN nodeCount,relationshipCount,bytesMax"
    );
    let mut rows = graph
        .execute(
            query(&estimate_cypher)
                .param("name", name)
                .param("seed", seed),
        )
        .await?;
    let estimate = rows
        .next()
        .await?
        .context(GraphFailureV1::ProjectionUnavailable)?;
    ensure!(
        estimate.get::<i64>("nodeCount")? == i64::try_from(expected.node_count)?
            && estimate.get::<i64>("relationshipCount")? == i64::try_from(selected_edges * 2)?
            && rows.next().await?.is_none(),
        GraphFailureV1::ProjectionIncomplete
    );
    result.estimated_algorithm_bytes_max = u64::try_from(estimate.get::<i64>("bytesMax")?)?;
    ensure!(
        result.estimated_algorithm_bytes_max <= GRAPH_ANALYTICS_MEMORY_BYTES,
        GraphFailureV1::ResultTooLarge
    );
    let cypher = format!(
        "CYPHER 25 CALL {procedure}($name,{config}) \
         YIELD nodeId,{column} WITH gds.util.asNode(nodeId) AS n,{column} AS group_id \
         RETURN n.revision_key AS revision,n.ordinal AS ordinal,n.uid AS uid,group_id"
    );
    let key = expected.physical_key()?;
    let mut rows = graph
        .execute(query(&cypher).param("name", name).param("seed", seed))
        .await?;
    let mut groups = BTreeMap::<i64, Vec<GraphNodeIdV1>>::new();
    while let Some(row) = rows.next().await? {
        let group: i64 = row.get("group_id")?;
        let node = analytics_node(&row, &key, &mut identities)?;
        groups.entry(group).or_default().push(node);
    }
    ensure!(identities.is_empty(), GraphFailureV1::ProjectionIncomplete);
    result.groups = groups.into_values().collect();
    for group in &mut result.groups {
        group.sort();
    }
    result.groups.sort();
    scan_revision(graph, expected, tenant, |_, _| Ok(()), |_| Ok(())).await?;
    result.validate(tenant)?;
    Ok(result)
}

/// Directed native GDS Node Similarity, with the same verified projection
/// lifecycle as PageRank and community detection.
pub async fn node_similarity(
    graph: &Graph,
    request: &GraphSimilarityQueryV1,
    tenant: &str,
) -> Result<GraphSimilarityResultV1> {
    request.validate(tenant)?;
    let name = analytics_name()?;
    with_analytics_projection(
        graph,
        &name,
        similarity_inner(graph, request, tenant, &name),
    )
    .await
}

// GDS can round the cosine of identical neighborhoods one f64 step above
// one. Normalize only this native result, before ordering and validation.
// All other scores still pass through the strict result contract unchanged.
fn native_similarity_score(metric: contracts::GraphSimilarityMetricV1, score: f64) -> f64 {
    if metric == contracts::GraphSimilarityMetricV1::Cosine && score == 1.0 + f64::EPSILON {
        1.0
    } else {
        score
    }
}

async fn similarity_inner(
    graph: &Graph,
    request: &GraphSimilarityQueryV1,
    tenant: &str,
    name: &str,
) -> Result<GraphSimilarityResultV1> {
    let expected = &request.projection;
    let selection = &request.selection;
    let (identities, selected_edges) = project_analytics(
        graph,
        expected,
        tenant,
        &selection.relations,
        selection.include_candidates,
        name,
        false,
    )
    .await?;
    let mut result = GraphSimilarityResultV1 {
        projection: expected.clone(),
        selection: selection.clone(),
        gds_version: super::capability::GDS_VERSION.into(),
        selected_edges,
        estimated_algorithm_bytes_max: 0,
        pairs: Vec::new(),
    };
    if selected_edges == 0 || identities.len() < 2 {
        result.validate(tenant)?;
        return Ok(result);
    }
    let metric = selection.metric.as_gds();
    let cutoff = f64::from(selection.cutoff_millis) / 1000.0;
    let degree = i64::from(selection.minimum_degree);
    let top_k = i64::from(selection.top_k);
    let top_n = i64::from(selection.top_n);
    let config = "{concurrency:1,similarityMetric:$metric,similarityCutoff:$cutoff,degreeCutoff:$degree,topK:$top_k,topN:$top_n}";
    let estimate = format!(
        "CYPHER 25 CALL gds.nodeSimilarity.stream.estimate($name,{config}) \
         YIELD nodeCount,relationshipCount,bytesMax RETURN nodeCount,relationshipCount,bytesMax"
    );
    let mut rows = graph
        .execute(
            query(&estimate)
                .param("name", name)
                .param("metric", metric)
                .param("cutoff", cutoff)
                .param("degree", degree)
                .param("top_k", top_k)
                .param("top_n", top_n),
        )
        .await?;
    let estimate = rows
        .next()
        .await?
        .context(GraphFailureV1::ProjectionUnavailable)?;
    ensure!(
        estimate.get::<i64>("nodeCount")? == i64::try_from(expected.node_count)?
            && estimate.get::<i64>("relationshipCount")? == i64::try_from(selected_edges)?
            && rows.next().await?.is_none(),
        GraphFailureV1::ProjectionIncomplete
    );
    result.estimated_algorithm_bytes_max = u64::try_from(estimate.get::<i64>("bytesMax")?)?;
    ensure!(
        result.estimated_algorithm_bytes_max <= GRAPH_ANALYTICS_MEMORY_BYTES,
        GraphFailureV1::ResultTooLarge
    );
    let cypher = format!(
        "CYPHER 25 CALL gds.nodeSimilarity.stream($name,{config}) \
         YIELD node1,node2,similarity \
         WITH gds.util.asNode(node1) AS a,gds.util.asNode(node2) AS b,similarity \
         RETURN a.revision_key AS source_revision,a.ordinal AS source_ordinal,a.uid AS source_uid,\
         b.revision_key AS target_revision,b.ordinal AS target_ordinal,b.uid AS target_uid,similarity"
    );
    let key = expected.physical_key()?;
    let mut rows = graph
        .execute(
            query(&cypher)
                .param("name", name)
                .param("metric", metric)
                .param("cutoff", cutoff)
                .param("degree", degree)
                .param("top_k", top_k)
                .param("top_n", top_n),
        )
        .await?;
    while let Some(row) = rows.next().await? {
        let source = ordinal(&row, "source_ordinal")?;
        let target = ordinal(&row, "target_ordinal")?;
        ensure!(
            row.get::<String>("source_revision")? == key
                && row.get::<String>("target_revision")? == key
                && row.get::<String>("source_uid")? == uid(&key, source)
                && row.get::<String>("target_uid")? == uid(&key, target)
                && result.pairs.len() < usize::from(selection.top_n),
            GraphFailureV1::ProjectionIncomplete
        );
        result.pairs.push(GraphSimilarityPairV1 {
            source: identities
                .get(&source)
                .context(GraphFailureV1::ProjectionIncomplete)?
                .clone(),
            target: identities
                .get(&target)
                .context(GraphFailureV1::ProjectionIncomplete)?
                .clone(),
            score: native_similarity_score(selection.metric, row.get("similarity")?),
        });
    }
    result.pairs.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.source.cmp(&b.source))
            .then_with(|| a.target.cmp(&b.target))
    });
    scan_revision(graph, expected, tenant, |_, _| Ok(()), |_| Ok(())).await?;
    result.validate(tenant)?;
    Ok(result)
}

#[cfg(test)]
mod budget_tests {
    use super::*;

    #[test]
    fn only_a_one_step_cosine_overshoot_is_normalized() {
        use contracts::GraphSimilarityMetricV1::{Cosine, Jaccard, Overlap};
        let rounded = 1.0 + f64::EPSILON;
        assert_eq!(native_similarity_score(Cosine, rounded), 1.0);
        for metric in [Jaccard, Overlap] {
            assert_eq!(native_similarity_score(metric, rounded), rounded);
        }
        for score in [0.75, 1.0, 1.0 + 2.0 * f64::EPSILON, f64::INFINITY, f64::NAN] {
            assert_eq!(
                native_similarity_score(Cosine, score).to_bits(),
                score.to_bits()
            );
        }
    }

    #[test]
    fn analytics_cleanup_preserves_primary_failure_and_requires_confirmation() {
        for cleanup_confirmed in [true, false] {
            let error = finish_analytics_projection::<()>(
                Err(GraphFailureV1::ResultTooLarge.into()),
                cleanup_confirmed,
                "alegria-gds-test",
            )
            .unwrap_err();
            assert_eq!(
                error.downcast_ref::<GraphFailureV1>(),
                Some(&GraphFailureV1::ResultTooLarge)
            );
        }
        assert_eq!(
            finish_analytics_projection(Ok(7), true, "alegria-gds-test").unwrap(),
            7
        );
        let error = finish_analytics_projection(Ok(7), false, "alegria-gds-test").unwrap_err();
        assert_eq!(
            error.downcast_ref::<GraphFailureV1>(),
            Some(&GraphFailureV1::ProjectionUnavailable)
        );
    }

    #[test]
    fn budget_is_send_sync_and_never_exceeds_transport_limit() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<AtomicUsize>();
        let bytes = AtomicUsize::new(0);
        check_budget(&bytes, GRAPH_ARTIFACT_BYTES).unwrap();
        assert!(check_budget(&bytes, 1).is_err());
        assert_eq!(bytes.load(Ordering::Relaxed), GRAPH_ARTIFACT_BYTES);
        assert!(check_budget(&bytes, usize::MAX).is_err());
        assert_eq!(bytes.load(Ordering::Relaxed), GRAPH_ARTIFACT_BYTES);
    }
}
