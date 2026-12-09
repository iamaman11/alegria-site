//! Read-only, exact installed capabilities for the native graph owner.
//! No fallback queries, schema changes, or durable graph authority.
use anyhow::{ensure, Context, Result};
use neo4rs::{query, Graph};
use std::collections::BTreeSet;

pub const NEO4J_VERSION: &str = "2026.10.2";
pub const GDS_VERSION: &str = "2026.10.2";
const REQUIRED_PROCEDURES: &[&str] = &[
    "gds.graph.drop",
    "gds.leiden.stream",
    "gds.leiden.stream.estimate",
    "gds.louvain.stream",
    "gds.louvain.stream.estimate",
    "gds.nodeSimilarity.stream",
    "gds.nodeSimilarity.stream.estimate",
    "gds.pageRank.stream",
    "gds.pageRank.stream.estimate",
    "gds.wcc.stream",
    "gds.wcc.stream.estimate",
];

const REQUIRED_FUNCTIONS: &[&str] = &[
    "gds.graph.exists",
    "gds.graph.project",
    "gds.util.asNode",
    "gds.version",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphCapabilities {
    pub neo4j_version: String,
    pub edition: String,
    pub gds_version: Option<String>,
    pub procedures: BTreeSet<String>,
    pub functions: BTreeSet<String>,
}

pub async fn verify(graph: &Graph, require_gds: bool) -> Result<GraphCapabilities> {
    tokio::time::timeout(
        std::time::Duration::from_secs(15),
        verify_inner(graph, require_gds),
    )
    .await
    .context("Neo4j capability read timed out")?
}

async fn verify_inner(graph: &Graph, require_gds: bool) -> Result<GraphCapabilities> {
    let mut rows = graph
        .execute(query(
            "CALL dbms.components() YIELD name, versions, edition \
             WHERE name = 'Neo4j Kernel' RETURN versions, edition",
        ))
        .await
        .context("read installed Neo4j version")?;
    let row = rows.next().await?.context("missing Neo4j Kernel")?;
    let versions: Vec<String> = row.get("versions")?;
    let edition: String = row.get("edition")?;
    ensure!(
        versions == [NEO4J_VERSION.to_string()]
            && matches!(edition.as_str(), "community" | "enterprise")
            && rows.next().await?.is_none(),
        "unexpected Neo4j version or edition: {versions:?} {edition}"
    );

    let mut capabilities = GraphCapabilities {
        neo4j_version: versions[0].clone(),
        edition,
        gds_version: None,
        procedures: BTreeSet::new(),
        functions: BTreeSet::new(),
    };
    let mut dialect = graph
        .execute(query("CYPHER 25 RETURN 25 AS dialect"))
        .await
        .context("required Cypher 25 unavailable")?;
    let row = dialect.next().await?.context("missing Cypher result")?;
    ensure!(
        row.get::<i64>("dialect")? == 25 && dialect.next().await?.is_none(),
        "unexpected Cypher 25 result"
    );
    if !require_gds {
        return Ok(capabilities);
    }

    let mut rows = graph
        .execute(query("CYPHER 25 RETURN gds.version() AS version"))
        .await
        .context("read installed GDS version")?;
    let row = rows.next().await?.context("missing GDS version")?;
    let version: String = row.get("version")?;
    ensure!(
        version == GDS_VERSION && rows.next().await?.is_none(),
        "unexpected GDS version: {version}"
    );
    let mut rows = graph
        .execute(query(
            "CYPHER 25 SHOW PROCEDURES EXECUTABLE BY CURRENT USER YIELD name WHERE name STARTS WITH 'gds.' RETURN name",
        ))
        .await
        .context("list available GDS procedures")?;
    while let Some(row) = rows.next().await? {
        let name: String = row.get("name")?;
        if REQUIRED_PROCEDURES.contains(&name.as_str()) {
            capabilities.procedures.insert(name);
        }
    }
    for name in REQUIRED_PROCEDURES {
        ensure!(
            capabilities.procedures.contains(*name),
            "required GDS procedure unavailable: {name}"
        );
    }
    let mut rows = graph
        .execute(query(
            "CYPHER 25 SHOW FUNCTIONS EXECUTABLE BY CURRENT USER \
             YIELD name WHERE name STARTS WITH 'gds.' RETURN name",
        ))
        .await
        .context("list available GDS functions")?;
    while let Some(row) = rows.next().await? {
        let name: String = row.get("name")?;
        if REQUIRED_FUNCTIONS.contains(&name.as_str()) {
            capabilities.functions.insert(name);
        }
    }
    for name in REQUIRED_FUNCTIONS {
        ensure!(
            capabilities.functions.contains(*name),
            "required GDS function unavailable: {name}"
        );
    }
    capabilities.gds_version = Some(version);
    Ok(capabilities)
}
