// Real Neo4j capability probe binds context identity through Bolt.

// Regression: the strict graph probe must send every Cypher parameter
// to the real Neo4j driver, not just interpolate it in diagnostic text.
#[cfg(feature = "e2e")]
#[tokio::test]
#[serial]
async fn graph_capability_probe_binds_context_key() {
    let neo4j = Neo4jHarness::start().await.unwrap();
    let _env = env_overrides::EnvOverrideGuard::apply([
        ("NEO4J_URI".to_string(), neo4j.uri.clone()),
        ("NEO4J_USER".to_string(), neo4j.user.clone()),
        ("NEO4J_PASSWORD".to_string(), neo4j.password.clone()),
        ("GRAPH_CAPABILITY_REQUIRED".to_string(), "true".to_string()),
        ("GRAPH_QUERY_REQUIRED".to_string(), "true".to_string()),
        ("GRAPH_GDS_REQUIRED".to_string(), "true".to_string()),
    ]);
    graph_capability::ensure_graph_contract_if_required("graph-probe-regression")
        .await
        .expect("Neo4j query must receive the context_key parameter");
    use graph_neo4j::{query, Graph};
    let graph = Graph::new(&neo4j.uri, &neo4j.user, &neo4j.password).unwrap();
    let actual = graph_neo4j::capability::verify(&graph, true).await.unwrap();
    assert_eq!(actual.neo4j_version, "2026.10.2");
    assert_eq!(actual.gds_version.as_deref(), Some("2026.10.2"));
    assert_eq!(actual.edition, "community");

    // A known directed graph with a cycle, a shared neighbor, an isolated
    // vertex and a foreign site. This is a provider fixture, not user data.
    graph
        .run(query(
            "CYPHER 25 CREATE (a:GraphStage4Probe {scope:'one', key:'a'}), \
             (b:GraphStage4Probe {scope:'one', key:'b'}), \
             (c:GraphStage4Probe {scope:'one', key:'c'}), \
             (:GraphStage4Probe {scope:'one', key:'d'}), \
             (x:GraphStage4Probe {scope:'two', key:'x'}), \
             (a)-[:PROBE_LINK]->(c), (b)-[:PROBE_LINK]->(c), \
             (c)-[:PROBE_LINK]->(a), (x)-[:PROBE_LINK]->(c)",
        ))
        .await
        .unwrap();
    let mut paths = graph
        .execute(
            query(
                "CYPHER 25 MATCH p = ACYCLIC \
             (:GraphStage4Probe {scope:$scope,key:'a'})-[:PROBE_LINK]->{1,4}(n) \
             WHERE all(v IN nodes(p) WHERE v.scope = $scope) \
             RETURN [v IN nodes(p) | v.key] AS keys ORDER BY keys",
            )
            .param("scope", "one"),
        )
        .await
        .unwrap();
    let path: Vec<String> = paths.next().await.unwrap().unwrap().get("keys").unwrap();
    assert_eq!(path, vec!["a".to_string(), "c".to_string()]);
    assert!(paths.next().await.unwrap().is_none());

    let mut projected = graph
        .execute(
            query(
                "CYPHER 25 MATCH (n:GraphStage4Probe {scope:$scope}) \
             OPTIONAL MATCH (n)-[:PROBE_LINK]->(m:GraphStage4Probe {scope:$scope}) \
             WITH gds.graph.project($name,n,m) AS g \
             RETURN g.nodeCount AS nodes,g.relationshipCount AS edges",
            )
            .param("scope", "one")
            .param("name", "stage4-known-graph"),
        )
        .await
        .unwrap();
    let counts = projected.next().await.unwrap().unwrap();
    assert_eq!(counts.get::<i64>("nodes").unwrap(), 4);
    assert_eq!(counts.get::<i64>("edges").unwrap(), 3);
    assert!(projected.next().await.unwrap().is_none());

    let mut ranks = graph
        .execute(
            query(
                "CYPHER 25 CALL gds.pageRank.stream($name,{concurrency:1}) \
             YIELD nodeId,score RETURN gds.util.asNode(nodeId).key AS key,score \
             ORDER BY score DESC,key",
            )
            .param("name", "stage4-known-graph"),
        )
        .await
        .unwrap();
    let mut rank = Vec::new();
    while let Some(row) = ranks.next().await.unwrap() {
        let key: String = row.get("key").unwrap();
        let score: f64 = row.get("score").unwrap();
        assert!(score.is_finite() && score >= 0.0);
        rank.push((key, score));
    }
    assert_eq!(rank.len(), 4);
    assert_eq!(rank[0].0, "c");
    assert_eq!(
        rank.iter()
            .map(|(key, _)| key.as_str())
            .collect::<std::collections::BTreeSet<_>>(),
        std::collections::BTreeSet::from(["a", "b", "c", "d"])
    );

    let mut components = graph
        .execute(
            query(
                "CYPHER 25 CALL gds.wcc.stream($name,{concurrency:1}) \
             YIELD nodeId,componentId \
             RETURN gds.util.asNode(nodeId).key AS key,componentId",
            )
            .param("name", "stage4-known-graph"),
        )
        .await
        .unwrap();
    let mut members = std::collections::BTreeMap::new();
    while let Some(row) = components.next().await.unwrap() {
        let key: String = row.get("key").unwrap();
        let id: i64 = row.get("componentId").unwrap();
        assert!(members.insert(key, id).is_none());
    }
    assert_eq!(members.len(), 4);
    assert_eq!(members["a"], members["b"]);
    assert_eq!(members["a"], members["c"]);
    assert_ne!(members["a"], members["d"]);

    let mut similarities = graph
        .execute(
            query(
                "CYPHER 25 CALL gds.nodeSimilarity.stream($name,{concurrency:1,topK:10}) \
             YIELD node1,node2,similarity \
             RETURN gds.util.asNode(node1).key AS first,gds.util.asNode(node2).key AS second,similarity",
            )
            .param("name", "stage4-known-graph"),
        )
        .await
        .unwrap();
    let mut found = false;
    while let Some(row) = similarities.next().await.unwrap() {
        let first: String = row.get("first").unwrap();
        let second: String = row.get("second").unwrap();
        let similarity: f64 = row.get("similarity").unwrap();
        assert!(first != "x" && second != "x");
        assert!((0.0..=1.0).contains(&similarity));
        if matches!((first.as_str(), second.as_str()), ("a", "b") | ("b", "a")) {
            assert_eq!(similarity, 1.0);
            found = true;
        }
    }
    assert!(found, "shared neighbor must have Jaccard similarity one");
    graph
        .run(query("CYPHER 25 CALL gds.graph.drop($name)").param("name", "stage4-known-graph"))
        .await
        .unwrap();
    eprintln!("CI_GRAPH_STAGE4_PROVIDER=PASS neo4j_2026_10_2 gds_2026_10_2 cypher25_acyclic scoped_projection pagerank wcc node_similarity");
}
