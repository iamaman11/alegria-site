//! Immutable native Neo4j projection of an exact typed revision.
//! Input authority must be checked by the caller before materialization.
//! This bounded adapter proves the physical representation; no public
//! operation may treat an arbitrary supplied manifest as authoritative.
use anyhow::{ensure, Context, Result};
use neo4rs::{query, Graph, Row};
use projection_contracts::graph::{
    select_neighborhood, GraphCoverageV1, GraphEdgeV1, GraphEvidenceV1, GraphFailureV1,
    GraphNeighborhoodQueryV1, GraphNodeIdV1, GraphNodeKindV1, GraphNodeV1, GraphOriginV1,
    GraphRelationV1, GraphRevisionV1, GraphSnapshotV1, GRAPH_ARTIFACT_BYTES,
};
use std::collections::BTreeMap;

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
                 RETURN m.tenant_id AS tenant,m.site_key AS site,m.revision AS revision, \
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
        ensure!(
            read_revision(graph, expected, tenant).await? == *full,
            GraphFailureV1::ProjectionIncomplete
        );
        return Ok(());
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
             revision:$revision,content_hash:$hash,node_count:$nodes,edge_count:$edges, \
             origin_owner:$owner,origin_key:$artifact,origin_revision:$origin_revision, \
             origin_hash:$origin_hash})",
        )
        .param("key", key.clone())
        .param("tenant", expected.scope.tenant_id.clone())
        .param("site", expected.scope.site_key.clone())
        .param("revision", expected.revision.clone())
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
    ensure!(
        read_revision(graph, expected, tenant).await? == *full,
        GraphFailureV1::ProjectionIncomplete
    );
    Ok(())
}

fn ordinal(row: &Row, name: &str) -> Result<usize> {
    Ok(usize::try_from(row.get::<i64>(name)?)?)
}

/// Read the exact bounded revision, including isolated nodes and all
/// directed physical edges. Missing, foreign, modified, duplicated or
/// malformed data is an error, never a partial success.
pub async fn read_revision(
    graph: &Graph,
    expected: &GraphRevisionV1,
    tenant: &str,
) -> Result<GraphSnapshotV1> {
    expected.validate(tenant)?;
    ensure!(
        manifest_exists(graph, expected).await?,
        GraphFailureV1::ProjectionUnavailable
    );
    let key = expected.physical_key()?;
    let mut rows = graph
        .execute(
            query(
                "MATCH (n:SiteGraphNode {revision_key:$key}) \
                 RETURN n.uid AS uid,n.ordinal AS ordinal,n.kind AS kind, \
                 n.business_key AS key,n.business_revision AS revision, \
                 n.origin_owner AS owner,n.origin_key AS artifact, \
                 n.origin_revision AS origin_revision,n.origin_hash AS origin_hash \
                 ORDER BY ordinal",
            )
            .param("key", key.clone()),
        )
        .await?;
    let mut nodes = Vec::new();
    let mut wire_bytes = 0_usize;
    while let Some(row) = rows.next().await? {
        ensure!(
            ordinal(&row, "ordinal")? == nodes.len()
                && row.get::<String>("uid")? == uid(&key, nodes.len())
                && (nodes.len() as u64) < expected.node_count,
            GraphFailureV1::ProjectionIncomplete
        );
        let node = GraphNodeV1 {
            id: GraphNodeIdV1 {
                kind: GraphNodeKindV1::from_wire(&row.get::<String>("kind")?)?,
                key: row.get("key")?,
                revision: row.get("revision")?,
            },
            origin: origin(&row)?,
        };
        ensure!(
            node.id.valid() && node.origin.valid(),
            GraphFailureV1::InvalidSnapshot
        );
        wire_bytes = wire_bytes.saturating_add(node.wire_len()?);
        ensure!(
            wire_bytes <= GRAPH_ARTIFACT_BYTES,
            GraphFailureV1::ResultTooLarge
        );
        nodes.push(node);
    }
    ensure!(
        nodes.len() as u64 == expected.node_count,
        GraphFailureV1::ProjectionIncomplete
    );
    let mut rows = graph
        .execute(
            query(
                "MATCH (a)-[e:SITE_GRAPH_EDGE]->(b) \
                 WHERE e.revision_key=$key OR a.revision_key=$key OR b.revision_key=$key \
                 RETURN e.uid AS uid,e.ordinal AS ordinal,e.revision_key AS revision_key, \
                 a.uid AS from_uid,a.ordinal AS from_ordinal,a.revision_key AS from_revision, \
                 b.uid AS to_uid,b.ordinal AS to_ordinal,b.revision_key AS to_revision, \
                 a:SiteGraphNode AS from_label,b:SiteGraphNode AS to_label, \
                 e.relation AS relation,e.evidence AS evidence,e.origin_owner AS owner, \
                 e.origin_key AS artifact,e.origin_revision AS origin_revision, \
                 e.origin_hash AS origin_hash ORDER BY ordinal",
            )
            .param("key", key.clone()),
        )
        .await?;
    let mut edges = Vec::new();
    while let Some(row) = rows.next().await? {
        let from = ordinal(&row, "from_ordinal")?;
        let to = ordinal(&row, "to_ordinal")?;
        ensure!(
            ordinal(&row, "ordinal")? == edges.len()
                && (edges.len() as u64) < expected.edge_count
                && row.get::<String>("uid")? == uid(&key, edges.len())
                && row.get::<String>("revision_key")? == key
                && row.get::<String>("from_revision")? == key
                && row.get::<String>("to_revision")? == key
                && row.get::<bool>("from_label")?
                && row.get::<bool>("to_label")?
                && row.get::<String>("from_uid")? == uid(&key, from)
                && row.get::<String>("to_uid")? == uid(&key, to),
            GraphFailureV1::ProjectionIncomplete
        );
        let edge = GraphEdgeV1 {
            from: nodes
                .get(from)
                .context("missing physical edge source")?
                .id
                .clone(),
            to: nodes
                .get(to)
                .context("missing physical edge target")?
                .id
                .clone(),
            relation: GraphRelationV1::from_wire(&row.get::<String>("relation")?)?,
            evidence: GraphEvidenceV1::from_wire(&row.get::<String>("evidence")?)?,
            origin: origin(&row)?,
        };
        ensure!(edge.origin.valid(), GraphFailureV1::InvalidSnapshot);
        wire_bytes = wire_bytes.saturating_add(edge.wire_len()?);
        ensure!(
            wire_bytes <= GRAPH_ARTIFACT_BYTES,
            GraphFailureV1::ResultTooLarge
        );
        edges.push(edge);
    }
    // Seal validates exact manifest counts, canonical order and body digest.
    // The input manifest must be independently authoritative.
    Ok(GraphSnapshotV1 {
        projection: expected.clone(),
        coverage: GraphCoverageV1::WholeRevision,
        nodes,
        edges,
        snapshot_hash: String::new(),
    }
    .seal(tenant)?)
}

/// First physical G02 implementation over a verified transported revision.
/// Larger graphs need streamed verification and bounded provider traversal;
/// no silent truncation of the complete revision is allowed here.
pub async fn neighborhood(
    graph: &Graph,
    request: &GraphNeighborhoodQueryV1,
    tenant: &str,
) -> Result<GraphSnapshotV1> {
    request.validate(tenant)?;
    let full = read_revision(graph, &request.projection, tenant).await?;
    Ok(select_neighborhood(&full, request, tenant)?)
}
