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
    eprintln!("CI_GRAPH_STAGE4_PROVIDER=PASS neo4j_2026_10_2 gds_2026_10_2 cypher25_acyclic scoped_projection pagerank wcc node_similarity");
    // Keep an unrelated native projection alive through all adapter tests.
    Box::pin(verify_site_revision(&graph)).await;
    Box::pin(verify_large_neighborhood(&graph)).await;
    Box::pin(verify_stage4_paths_and_analytics(&graph)).await;
    Box::pin(verify_stage4_part_boundaries(&graph)).await;
    let mut catalog = graph
        .execute(query(
            "CYPHER 25 CALL gds.graph.list() YIELD graphName \
             WHERE graphName STARTS WITH 'alegria-gds-' RETURN count(*) AS remaining",
        ))
        .await
        .unwrap();
    let remaining = catalog.next().await.unwrap().unwrap();
    assert_eq!(remaining.get::<i64>("remaining").unwrap(), 0);
    assert!(catalog.next().await.unwrap().is_none());
    let mut preserved = graph
        .execute(
            query("CYPHER 25 RETURN gds.graph.exists($name) AS present")
                .param("name", "stage4-known-graph"),
        )
        .await
        .unwrap();
    assert!(preserved
        .next()
        .await
        .unwrap()
        .unwrap()
        .get::<bool>("present")
        .unwrap());
    assert!(preserved.next().await.unwrap().is_none());
    graph
        .run(query("CYPHER 25 CALL gds.graph.drop($name)").param("name", "stage4-known-graph"))
        .await
        .unwrap();
    eprintln!("CI_SITE_GRAPH_CLEANUP=PASS no_temporary_projections unrelated_projection_preserved");
}

async fn verify_site_revision(graph: &graph_neo4j::Graph) {
    use graph_neo4j::site_graph::{self, contracts::*};
    use std::collections::BTreeSet;

    let origin = GraphOriginV1 {
        owner: "postgres_store".into(),
        artifact_key: "fixture".into(),
        revision: "r1".into(),
        content_hash: "a".repeat(64),
    };
    let make = |kind, key: &str| GraphNodeV1 {
        id: GraphNodeIdV1 {
            kind,
            key: key.into(),
            revision: "r1".into(),
        },
        origin: origin.clone(),
    };
    let source = make(GraphNodeKindV1::SourceRevision, "entry-rule");
    let page = make(GraphNodeKindV1::PageRevision, "guide");
    let isolated = make(GraphNodeKindV1::Media, "unused-image");
    let mut nodes = vec![source.clone(), page.clone(), isolated];
    nodes.sort_by(|a, b| a.id.cmp(&b.id));
    let edges = vec![GraphEdgeV1 {
        from: page.id.clone(),
        to: source.id.clone(),
        relation: GraphRelationV1::Cites,
        evidence: GraphEvidenceV1::Confirmed,
        origin: origin.clone(),
    }];
    let full = GraphSnapshotV1 {
        projection: GraphRevisionV1 {
            scope: SiteGraphScopeV1 {
                tenant_id: "tenant".into(),
                site_key: "travel".into(),
            },
            corpus: GraphCorpusV1::SiteRevision,
            revision: "r1".into(),
            source: origin.clone(),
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
    assert!(Box::pin(site_graph::read_revision(graph, &full.projection, "tenant"))
        .await
        .is_err());
    Box::pin(site_graph::materialize(graph, &full, "tenant")).await.unwrap();
    Box::pin(site_graph::materialize(graph, &full, "tenant")).await.unwrap();
    assert_eq!(
        Box::pin(site_graph::read_revision(graph, &full.projection, "tenant"))
            .await
            .unwrap(),
        full
    );
    let mut foreign = full.clone();
    foreign.projection.scope.site_key = "furniture".into();
    let foreign = foreign.seal("tenant").unwrap();
    Box::pin(site_graph::materialize(graph, &foreign, "tenant"))
        .await
        .unwrap();
    let rank_request = GraphPageRankQueryV1 {
        projection: full.projection.clone(),
        selection: GraphPageRankSelectionV1 {
            relations: BTreeSet::from([GraphRelationV1::Cites]),
            include_candidates: false,
            top_k: 3,
            damping_millis: 850,
            max_iterations: 20,
        },
    };
    let rank = Box::pin(site_graph::page_rank(graph, &rank_request, "tenant"))
        .await
        .unwrap();
    assert_eq!(rank.scored_nodes, 3);
    assert_eq!(rank.selected_edges, 1);
    assert_eq!(rank.top[0].node, source.id);
    assert_eq!(rank.top.len(), 3);
    assert!(rank.estimated_algorithm_bytes_max <= GRAPH_ANALYTICS_MEMORY_BYTES);
    let mut limited = rank_request.clone();
    limited.selection.top_k = 1;
    let top = Box::pin(site_graph::page_rank(graph, &limited, "tenant"))
        .await
        .unwrap();
    assert_eq!(top.top, rank.top[..1]);
    assert!(Box::pin(site_graph::page_rank(graph, &rank_request, "foreign"))
        .await
        .is_err());
    let mut unrelated = rank_request.clone();
    unrelated.selection.relations = BTreeSet::from([GraphRelationV1::LinksTo]);
    let no_links = Box::pin(site_graph::page_rank(graph, &unrelated, "tenant"))
        .await
        .unwrap();
    assert_eq!(no_links.selected_edges, 0);
    assert_eq!(no_links.scored_nodes, 3);
    eprintln!("CI_SITE_GRAPH_PAGERANK=PASS exact_revision isolated_nodes edge_filter memory_estimate top_k foreign_scope");

    for algorithm in [
        GraphCommunityAlgorithmV1::Wcc,
        GraphCommunityAlgorithmV1::Louvain,
        GraphCommunityAlgorithmV1::Leiden { random_seed: 19 },
    ] {
        let community_request = GraphCommunityQueryV1 {
            projection: full.projection.clone(),
            selection: GraphCommunitySelectionV1 {
                algorithm,
                relations: BTreeSet::from([GraphRelationV1::Cites]),
                include_candidates: false,
            },
        };
        let communities = Box::pin(site_graph::communities(graph, &community_request, "tenant"))
            .await
            .unwrap();
        assert_eq!(communities.selected_edges, 1);
        assert_eq!(communities.groups.len(), 2);
        assert!(communities.groups.iter().any(|group| {
            group.len() == 2 && group.contains(&page.id) && group.contains(&source.id)
        }));
        assert!(Box::pin(site_graph::communities(graph, &community_request, "foreign"))
            .await
            .is_err());
        let mut forged = communities;
        forged.groups.pop();
        assert!(forged.validate("tenant").is_err());
    }
    eprintln!("CI_SITE_GRAPH_COMMUNITIES=PASS wcc louvain leiden exact_partition isolated_node foreign_scope incomplete_denied");

    let mut similarity_graph = full.clone();
    similarity_graph.projection.revision = "similarity-r1".into();
    let second = make(GraphNodeKindV1::PageRevision, "second-guide");
    let mut second_edge = similarity_graph.edges[0].clone();
    second_edge.from = second.id.clone();
    similarity_graph.nodes.push(second.clone());
    similarity_graph.nodes.sort_by(|a, b| a.id.cmp(&b.id));
    similarity_graph.edges.push(second_edge);
    similarity_graph.edges.sort();
    similarity_graph.projection.node_count = similarity_graph.nodes.len() as u64;
    similarity_graph.projection.edge_count = similarity_graph.edges.len() as u64;
    similarity_graph.projection.content_hash =
        GraphSnapshotV1::body_hash(&similarity_graph.nodes, &similarity_graph.edges).unwrap();
    let similarity_graph = similarity_graph.seal("tenant").unwrap();
    Box::pin(site_graph::materialize(graph, &similarity_graph, "tenant"))
        .await
        .unwrap();
    let links = GraphLinkCandidateSelectionV1 {
        source: page.id.clone(),
        eligible_targets: BTreeSet::from([second.id.clone()]),
        max_candidates: 5,
    };
    let recommendations = Box::pin(site_graph::link_candidates(
        graph,
        &similarity_graph.projection,
        &links,
        "tenant",
    ))
    .await
    .unwrap();
    assert_eq!(recommendations.snapshot_hash, similarity_graph.snapshot_hash);
    assert_eq!(recommendations.matching_targets, 1);
    assert_eq!(recommendations.candidates[0].target, second.id);
    assert_eq!(recommendations.candidates[0].shared_neighbors, vec![source.id.clone()]);
    assert!(!recommendations.link_absence_verified);
    assert!(Box::pin(site_graph::link_candidates(
        graph,
        &similarity_graph.projection,
        &links,
        "foreign",
    ))
    .await
    .is_err());
    eprintln!("CI_SITE_GRAPH_LINKS=PASS shared_confirmed_evidence scoped_candidate no_absence_claim");
    for metric in [
        GraphSimilarityMetricV1::Jaccard,
        GraphSimilarityMetricV1::Overlap,
        GraphSimilarityMetricV1::Cosine,
    ] {
        let similarity_request = GraphSimilarityQueryV1 {
            projection: similarity_graph.projection.clone(),
            selection: GraphSimilaritySelectionV1 {
                metric,
                relations: BTreeSet::from([GraphRelationV1::Cites]),
                include_candidates: false,
                minimum_degree: 1,
                cutoff_millis: 500,
                top_k: 2,
                top_n: 10,
            },
        };
        let result = Box::pin(site_graph::node_similarity(graph, &similarity_request, "tenant"))
            .await
            .unwrap();
        assert_eq!(result.selected_edges, 2);
        assert!(result.pairs.iter().any(|pair| {
            pair.source == page.id && pair.target == second.id && pair.score == 1.0
        }));
        assert!(result.pairs.iter().all(|pair| {
            (pair.source == page.id && pair.target == second.id)
                || (pair.source == second.id && pair.target == page.id)
        }));
        assert!(Box::pin(site_graph::node_similarity(graph, &similarity_request, "foreign"))
            .await
            .is_err());
        let mut no_edges = similarity_request.clone();
        no_edges.selection.relations = BTreeSet::from([GraphRelationV1::LinksTo]);
        assert!(Box::pin(site_graph::node_similarity(graph, &no_edges, "tenant"))
            .await
            .unwrap()
            .pairs
            .is_empty());
    }
    eprintln!("CI_SITE_GRAPH_SIMILARITY=PASS jaccard overlap cosine exact_scope directed_pairs relation_filter");

    let request = GraphNeighborhoodQueryV1 {
        projection: full.projection.clone(),
        selection: GraphNeighborhoodSelectionV1 {
            root: source.id.clone(),
            direction: GraphDirectionV1::Incoming,
            relations: BTreeSet::from([GraphRelationV1::Cites]),
            max_hops: 2,
            max_nodes: 10,
            max_edges: 10,
        },
    };
    let actual = Box::pin(site_graph::neighborhood(graph, &request, "tenant"))
        .await
        .unwrap();
    assert_eq!(
        actual,
        select_neighborhood(&full, &request, "tenant").unwrap()
    );
    assert_eq!(actual.nodes.len(), 2);
    assert_eq!(actual.edges.len(), 1);
    let impact_request = GraphRevisionImpactQueryV1 {
        projection: full.projection.clone(),
        selection: GraphImpactSelectionV1 {
            changed: source.id.clone(),
            max_hops: 2,
            max_nodes: 10,
            max_edges: 10,
        },
    };
    let impact = Box::pin(site_graph::impact(graph, &impact_request, "tenant"))
        .await
        .unwrap();
    assert!(impact.complete_for_dependencies);
    assert_eq!(impact.analysis.confirmed_in_snapshot.len(), 1);
    let path = &impact.analysis.confirmed_in_snapshot[0];
    assert_eq!(path.affected, page.id);
    assert_eq!(path.edge_ordinals.len(), 1);
    assert_eq!(impact.snapshot.edges[path.edge_ordinals[0]].from, page.id);
    assert!(impact.validate("tenant").is_ok());
    let mut bounded_impact = impact_request.clone();
    bounded_impact.selection.max_nodes = 1;
    let bounded = Box::pin(site_graph::impact(graph, &bounded_impact, "tenant"))
        .await
        .unwrap();
    assert!(!bounded.complete_for_dependencies);
    assert!(Box::pin(site_graph::impact(graph, &impact_request, "foreign"))
        .await
        .is_err());
    eprintln!("CI_SITE_GRAPH_IMPACT=PASS native_dependency_paths evidence bounded_coverage foreign_scope");

    for direction in [
        GraphDirectionV1::Incoming,
        GraphDirectionV1::Outgoing,
        GraphDirectionV1::Both,
    ] {
        for max_nodes in [1, 2, 10] {
            let mut selected = request.clone();
            selected.selection.direction = direction;
            selected.selection.max_nodes = max_nodes;
            assert_eq!(
                Box::pin(site_graph::neighborhood(graph, &selected, "tenant"))
                    .await
                    .unwrap(),
                select_neighborhood(&full, &selected, "tenant").unwrap()
            );
        }
    }
    assert!(Box::pin(site_graph::neighborhood(graph, &request, "foreign"))
        .await
        .is_err());
    let mut changed = full.clone();
    changed.nodes[0].origin.content_hash = "b".repeat(64);
    changed.projection.content_hash =
        GraphSnapshotV1::body_hash(&changed.nodes, &changed.edges).unwrap();
    let changed = changed.seal("tenant").unwrap();
    assert!(Box::pin(site_graph::materialize(graph, &changed, "tenant")).await.is_err());
    let key = full.projection.physical_key().unwrap();
    let foreign_key = foreign.projection.physical_key().unwrap();
    graph
        .run(
            graph_neo4j::query(
                "MATCH (a:SiteGraphNode {revision_key:$key,ordinal:0}), \
                 (b:SiteGraphNode {revision_key:$foreign,ordinal:0}) \
                 CREATE (a)-[:SITE_GRAPH_EDGE {uid:'invalid-cross-scope',revision_key:$foreign}]->(b)",
            )
            .param("key", key.clone())
            .param("foreign", foreign_key),
        )
        .await
        .unwrap();
    assert!(Box::pin(site_graph::read_revision(graph, &full.projection, "tenant"))
        .await
        .is_err());
    assert!(Box::pin(site_graph::read_revision(graph, &foreign.projection, "tenant"))
        .await
        .is_err());
    graph
        .run(graph_neo4j::query(
            "MATCH ()-[e:SITE_GRAPH_EDGE {uid:'invalid-cross-scope'}]->() DELETE e",
        ))
        .await
        .unwrap();
    assert_eq!(
        Box::pin(site_graph::read_revision(graph, &full.projection, "tenant")).await.unwrap(),
        full
    );
    graph
        .run(
            graph_neo4j::query(
                "MATCH ()-[e:SITE_GRAPH_EDGE {revision_key:$key,ordinal:0}]->() DELETE e",
            )
            .param("key", key.clone()),
        )
        .await
        .unwrap();
    assert!(Box::pin(site_graph::read_revision(graph, &full.projection, "tenant"))
        .await
        .is_err());
    // Tamper a separate complete revision so the missing-edge test
    // cannot mask the independent content-hash failure.
    let key = foreign.projection.physical_key().unwrap();
    graph
        .run(
            graph_neo4j::query(
                "MATCH (n:SiteGraphNode {revision_key:$key,ordinal:0}) \
                 SET n.origin_hash=$hash",
            )
            .param("key", key)
            .param("hash", "c".repeat(64)),
        )
        .await
        .unwrap();
    assert!(Box::pin(site_graph::read_revision(graph, &foreign.projection, "tenant"))
        .await
        .is_err());
    let mut damaged_rank = rank_request.clone();
    damaged_rank.projection = foreign.projection.clone();
    assert!(Box::pin(site_graph::page_rank(graph, &damaged_rank, "tenant"))
        .await
        .is_err());
    let mut damaged = request.clone();
    damaged.projection = foreign.projection.clone();
    assert!(Box::pin(site_graph::neighborhood(graph, &damaged, "tenant"))
        .await
        .is_err());
    eprintln!("CI_SITE_GRAPH_REVISION=PASS native_nodes native_edges exact_manifest immutable_reuse cross_site isolated_node tamper_denied missing_edge cross_scope_edge neighborhood");
}

async fn verify_large_neighborhood(graph: &graph_neo4j::Graph) {
    use graph_neo4j::site_graph::{self, contracts::*};
    use std::collections::BTreeSet;

    // Seed native rows directly in this provider fixture to exceed the
    // transported whole-revision budget without a production import path.
    let origin = GraphOriginV1 {
        owner: "postgres_store".into(),
        artifact_key: "large-fixture".into(),
        revision: "r1".into(),
        content_hash: "a".repeat(64),
    };
    let mut digest = GraphBodyDigestV1::default();
    let mut keys = Vec::new();
    let mut bytes = 0;
    for ordinal in 0..2048 {
        let key = format!("{ordinal:06}-{}", "x".repeat(220));
        let node = GraphNodeV1 {
            id: GraphNodeIdV1 {
                kind: if ordinal == 0 {
                    GraphNodeKindV1::Topic
                } else {
                    GraphNodeKindV1::PageRevision
                },
                key: key.clone(),
                revision: "r1".into(),
            },
            origin: origin.clone(),
        };
        bytes += node.wire_len().unwrap();
        digest.push_node(&node).unwrap();
        keys.push(key);
    }
    assert!(bytes > GRAPH_ARTIFACT_BYTES);
    let id = |ordinal: usize| GraphNodeIdV1 {
        kind: if ordinal == 0 {
            GraphNodeKindV1::Topic
        } else {
            GraphNodeKindV1::PageRevision
        },
        key: keys[ordinal].clone(),
        revision: "r1".into(),
    };
    let shared = id(0);
    let links = GraphLinkCandidateSelectionV1 {
        source: id(1),
        eligible_targets: BTreeSet::from([id(2)]),
        max_candidates: 5,
    };
    for from in [id(1), id(2)] {
        digest
            .push_edge(&GraphEdgeV1 {
                from,
                to: shared.clone(),
                relation: GraphRelationV1::About,
                evidence: GraphEvidenceV1::Confirmed,
                origin: origin.clone(),
            })
            .unwrap();
    }
    let (content_hash, node_count, edge_count) = digest.finish();
    let projection = GraphRevisionV1 {
        scope: SiteGraphScopeV1 {
            tenant_id: "tenant".into(),
            site_key: "large-catalog".into(),
        },
        corpus: GraphCorpusV1::SiteRevision,
        revision: "r1".into(),
        source: origin.clone(),
        node_count,
        edge_count,
        content_hash,
    };
    let key = projection.physical_key().unwrap();
    graph
        .run(
            graph_neo4j::query(
                "CREATE (:SiteGraphRevision {revision_key:$key,tenant_id:'tenant', \
                 site_key:'large-catalog',revision:'r1',corpus:'site_revision',content_hash:$hash, \
                 node_count:$count,edge_count:$edges,origin_owner:$owner,origin_key:$artifact, \
                 origin_revision:$revision,origin_hash:$origin_hash})",
            )
            .param("key", key.clone())
            .param("hash", projection.content_hash.clone())
            .param("count", node_count as i64)
            .param("edges", edge_count as i64)
            .param("owner", origin.owner.clone())
            .param("artifact", origin.artifact_key.clone())
            .param("revision", origin.revision.clone())
            .param("origin_hash", origin.content_hash.clone()),
        )
        .await
        .unwrap();
    let root = keys[1].clone();
    graph
        .run(
            graph_neo4j::query(
                "UNWIND range(0,size($keys)-1) AS i \
                 CREATE (:SiteGraphNode {uid:$key+':'+toString(i),revision_key:$key, \
                 ordinal:i,kind:CASE WHEN i=0 THEN 'topic' ELSE 'page_revision' END, \
                 business_key:$keys[i],business_revision:'r1', \
                 origin_owner:$owner,origin_key:$artifact,origin_revision:$revision, \
                 origin_hash:$origin_hash})",
            )
            .param("key", key.clone())
            .param("keys", keys)
            .param("owner", origin.owner.clone())
            .param("artifact", origin.artifact_key.clone())
            .param("revision", origin.revision.clone())
            .param("origin_hash", origin.content_hash.clone()),
        )
        .await
        .unwrap();
    graph
        .run(
            graph_neo4j::query(
                "UNWIND [0,1] AS i \
                 MATCH (a:SiteGraphNode {uid:$key+':'+toString(i+1)}), \
                 (b:SiteGraphNode {uid:$key+':0'}) \
                 CREATE (a)-[:SITE_GRAPH_EDGE {uid:$key+':'+toString(i),revision_key:$key, \
                 ordinal:i,relation:'about',evidence:'confirmed',origin_owner:$owner, \
                 origin_key:$artifact,origin_revision:$revision,origin_hash:$origin_hash}]->(b)",
            )
            .param("key", key.clone())
            .param("owner", origin.owner)
            .param("artifact", origin.artifact_key)
            .param("revision", origin.revision)
            .param("origin_hash", origin.content_hash),
        )
        .await
        .unwrap();
    let recommendations = Box::pin(site_graph::link_candidates(
        graph,
        &projection,
        &links,
        "tenant",
    ))
    .await
    .unwrap();
    assert_eq!(recommendations.matching_targets, 1);
    assert_eq!(recommendations.candidates[0].shared_neighbors, vec![shared]);
    assert!(!recommendations.link_absence_verified);
    assert!(Box::pin(site_graph::read_revision(graph, &projection, "tenant"))
        .await
        .is_err());
    let request = GraphNeighborhoodQueryV1 {
        projection,
        selection: GraphNeighborhoodSelectionV1 {
            root: GraphNodeIdV1 {
                kind: GraphNodeKindV1::PageRevision,
                key: root,
                revision: "r1".into(),
            },
            direction: GraphDirectionV1::Both,
            relations: BTreeSet::from([GraphRelationV1::LinksTo]),
            max_hops: 2,
            max_nodes: 10,
            max_edges: 10,
        },
    };
    let result = Box::pin(site_graph::neighborhood(graph, &request, "tenant"))
        .await
        .unwrap();
    assert_eq!(result.nodes.len(), 1);
    assert!(result.edges.is_empty());
    assert!(matches!(
        result.coverage,
        GraphCoverageV1::BoundedNeighborhood {
            depth_boundary: false,
            budget_boundary: false,
            ..
        }
    ));
    // A changed node outside the selected neighborhood must still fail
    // full streaming verification.
    graph
        .run(
            graph_neo4j::query(
                "MATCH (n:SiteGraphNode {revision_key:$key,ordinal:2047}) \
                 SET n.origin_hash=$hash",
            )
            .param("key", key)
            .param("hash", "b".repeat(64)),
        )
        .await
        .unwrap();
    assert!(Box::pin(site_graph::neighborhood(graph, &request, "tenant"))
        .await
        .is_err());
    assert!(Box::pin(site_graph::link_candidates(
        graph,
        &request.projection,
        &links,
        "tenant",
    ))
    .await
    .is_err());
    eprintln!("CI_SITE_GRAPH_STREAM=PASS 2048_nodes beyond_transport_budget bounded_neighborhood link_candidates off_neighborhood_tamper");
}

async fn verify_stage4_paths_and_analytics(graph: &graph_neo4j::Graph) {
    use graph_neo4j::site_graph::{self, contracts::*};
    use std::{collections::{BTreeMap, BTreeSet}, time::Instant};

    let origin = GraphOriginV1 {
        owner: "test_fixture".into(), artifact_key: "known-stage4-graph".into(),
        revision: "1".into(), content_hash: "e".repeat(64),
    };
    let graph_nodes = [0, 1, 2, 3, 4, 5, 6, 7, 8].map(|key| GraphNodeV1 {
        id: GraphNodeIdV1 { kind: GraphNodeKindV1::PageRevision, key: key.to_string(), revision: "1".into() },
        origin: origin.clone(),
    });
    let groups = [vec![0, 1, 2, 3], vec![4, 5, 6, 7], vec![8]];
    let mut adjacency: Vec<_> = groups.iter().flat_map(|group| {
        group.iter().enumerate().flat_map(|(index, source)| {
            group[index + 1..].iter().map(move |target| (*source, *target))
        })
    }).collect();
    // Two complete K4 components and an isolated node. A reciprocal edge
    // creates a cycle without changing the component membership.
    adjacency.push((1, 0));
    // Terminal nodes receive no outgoing contribution. GDS uses raw
    // non-redistributed scores (1 - damping) + damping * incoming share.
    let expected_rank = |adjacency: &[(usize, usize)]| {
        let mut degree = [0; 9];
        for &(from, _) in adjacency {
            degree[from] += 1;
        }
        let mut scores = [0.15; 9];
        for _ in 0..100 {
            let mut next = [0.15; 9];
            for &(from, to) in adjacency {
                next[to] += 0.85 * scores[from] / f64::from(degree[from]);
            }
            scores = next;
        }
        scores
    };
    let expected_before = expected_rank(&adjacency);
    let links = [(0, 2), (1, 2), (4, 6), (0, 3), (1, 3), (2, 3)];
    let snapshot = |revision: &str, paths: &[(usize, usize)]| {
        let mut edges = Vec::new();
        for (pairs, relation) in [(paths, GraphRelationV1::Cites), (&links[..], GraphRelationV1::LinksTo)] {
            edges.extend(pairs.iter().map(|&(from, to)| GraphEdgeV1 {
                from: graph_nodes[from].id.clone(), to: graph_nodes[to].id.clone(), relation,
                evidence: GraphEvidenceV1::Confirmed, origin: origin.clone(),
            }));
        }
        edges.sort();
        GraphSnapshotV1 {
            projection: GraphRevisionV1 {
                scope: SiteGraphScopeV1 { tenant_id: "tenant".into(), site_key: "stage4-analytics".into() },
                corpus: GraphCorpusV1::SiteRevision, revision: revision.into(), source: origin.clone(),
                node_count: graph_nodes.len() as u64, edge_count: edges.len() as u64,
                content_hash: GraphSnapshotV1::body_hash(&graph_nodes, &edges).unwrap(),
            },
            coverage: GraphCoverageV1::WholeRevision,
            nodes: graph_nodes.to_vec(), edges, snapshot_hash: String::new(),
        }.seal("tenant").unwrap()
    };
    let base = snapshot("before", &adjacency);
    adjacency.push((3, 0));
    let expected_after = expected_rank(&adjacency);
    assert_ne!(expected_before, expected_after);
    let changed = snapshot("after", &adjacency);
    let started = Instant::now();
    for revision in [&base, &changed] {
        site_graph::materialize(graph, revision, "tenant").await.unwrap();
    }
    let preparation = started.elapsed();
    let mut algorithm_estimate = 0;
    for (revision, expected) in [(&base, expected_before), (&changed, expected_after)] {
        let query = GraphPageRankQueryV1 {
            projection: revision.projection.clone(),
            selection: GraphPageRankSelectionV1 {
                relations: BTreeSet::from([GraphRelationV1::Cites]), include_candidates: false,
                top_k: 9, damping_millis: 850, max_iterations: 100,
            },
        };
        let report = site_graph::page_rank(graph, &query, "tenant").await.unwrap();
        assert_eq!(report.gds_version, "2026.10.2");
        assert_eq!(report.projection, query.projection);
        algorithm_estimate = algorithm_estimate.max(report.estimated_algorithm_bytes_max);
        for row in report.top {
            let expected = expected[row.node.key.parse::<usize>().unwrap()];
            assert!((row.score - expected).abs() < 0.00001, "{}: {} vs {}", row.node.key, row.score, expected);
        }
    }

    let expected_groups: BTreeSet<BTreeSet<_>> = groups.iter()
        .map(|group| group.iter().map(usize::to_string).collect()).collect();
    for algorithm in [GraphCommunityAlgorithmV1::Wcc, GraphCommunityAlgorithmV1::Louvain,
        GraphCommunityAlgorithmV1::Leiden { random_seed: 19 }] {
        let result = site_graph::communities(graph, &GraphCommunityQueryV1 {
            projection: base.projection.clone(),
            selection: GraphCommunitySelectionV1 { algorithm, relations: BTreeSet::from([GraphRelationV1::Cites]), include_candidates: false },
        }, "tenant").await.unwrap();
        let actual: BTreeSet<BTreeSet<_>> = result.groups.into_iter()
            .map(|group| group.into_iter().map(|node| node.key).collect()).collect();
        assert_eq!(actual, expected_groups);
    }
    let result = site_graph::node_similarity(graph, &GraphSimilarityQueryV1 {
        projection: base.projection.clone(),
        selection: GraphSimilaritySelectionV1 {
            metric: GraphSimilarityMetricV1::Jaccard, relations: BTreeSet::from([GraphRelationV1::LinksTo]),
            include_candidates: false, minimum_degree: 1, cutoff_millis: 1, top_k: 9, top_n: 25,
        },
    }, "tenant").await.unwrap();
    let scores: BTreeMap<_, _> = result.pairs.iter().map(|pair| ((pair.source.key.as_str(), pair.target.key.as_str()), pair.score)).collect();
    assert_eq!(scores.get(&("0", "1")), Some(&1.0));
    assert_eq!(scores.get(&("0", "2")), Some(&0.5));
    assert!(!scores.contains_key(&("0", "4")));
    assert!(result.pairs.windows(2).all(|pair| pair[0].score >= pair[1].score));

    let mut request = GraphNeighborhoodQueryV1 {
        projection: base.projection.clone(),
        selection: GraphNeighborhoodSelectionV1 {
            root: graph_nodes[0].id.clone(), direction: GraphDirectionV1::Outgoing,
            relations: BTreeSet::from([GraphRelationV1::Cites]), max_hops: 4, max_nodes: 9, max_edges: 50,
        },
    };
    let oracle = select_neighborhood(&base, &request, "tenant").unwrap();
    let result = site_graph::neighborhood_v2(graph, &request, "tenant").await.unwrap();
    assert_eq!(result.dependency_snapshot.assemble("tenant").unwrap(), oracle);
    assert!(!result.path_limit_reached);
    assert_eq!(result.paths.len(), 7);
    for path in &result.paths {
        assert_eq!(path.nodes.iter().collect::<BTreeSet<_>>().len(), path.nodes.len());
        assert_eq!(path.edges.len() + 1, path.nodes.len());
    }
    let mut simple = Vec::new();
    let mut native = Vec::new();
    for _ in 0..20 {
        let start = Instant::now();
        let local = select_neighborhood(&base, &request, "tenant").unwrap();
        simple.push(start.elapsed());
        let start = Instant::now();
        let actual = site_graph::neighborhood_v2(graph, &request, "tenant").await.unwrap();
        native.push(start.elapsed());
        assert_eq!(local, actual.dependency_snapshot.assemble("tenant").unwrap());
    }
    simple.sort();
    native.sort();
    eprintln!(
        "CI_SITE_GRAPH_STAGE4_BENCH=PASS n=20 coverage=equal nodes={} edges={} two_materializations_us={} simple_p95_us={} neo4j_p95_us={} pagerank_max_estimate_bytes={}",
        base.nodes.len(), base.edges.len(), preparation.as_micros(), simple[18].as_micros(), native[18].as_micros(), algorithm_estimate,
    );
    request.selection.root = graph_nodes[8].id.clone();
    let isolated = site_graph::neighborhood_v2(graph, &request, "tenant").await.unwrap();
    assert!(isolated.paths.is_empty() && !isolated.path_limit_reached);
    assert!(matches!(isolated.dependency_snapshot.coverage, GraphCoverageV1::BoundedNeighborhood {
        budget_boundary: false, depth_boundary: false, ..
    }));
    request.selection.root = graph_nodes[0].id.clone();
    request.selection.max_edges = 1;
    let truncated = site_graph::neighborhood_v2(graph, &request, "tenant").await.unwrap();
    assert!(matches!(truncated.dependency_snapshot.coverage, GraphCoverageV1::BoundedNeighborhood { budget_boundary: true, .. }));
    eprintln!("CI_SITE_GRAPH_STAGE4=PASS rank_raw_damping_085_tolerance_1e-5 two_dense_components jaccard_1_and_0_5 cycle_branch isolated budget");
}

async fn verify_stage4_part_boundaries(graph: &graph_neo4j::Graph) {
    use graph_neo4j::site_graph::{self, contracts::*};
    use std::{collections::BTreeSet, time::Instant};

    let origin = GraphOriginV1 {
        owner: "test_fixture".into(), artifact_key: "part-boundary".into(), revision: "1".into(),
        content_hash: "b".repeat(64),
    };
    let node = |i: usize| GraphNodeV1 {
        id: GraphNodeIdV1 { kind: GraphNodeKindV1::Media, key: format!("node-{i:05}"), revision: "1".into() },
        origin: origin.clone(),
    };
    for count in [513, 10_011] {
        let expected = [0, 511, count].map(|i| node(i).id);
        let nodes: Vec<_> = (0..=count).map(node).collect();
        let edge = |from: usize, to: usize| GraphEdgeV1 {
            from: nodes[from].id.clone(), to: nodes[to].id.clone(),
            relation: GraphRelationV1::DependsOn, evidence: GraphEvidenceV1::Confirmed, origin: origin.clone(),
        };
        // Most vertices form a chain unrelated to the selected root.
        // The control path follows ordinals before and after the part boundary.
        let mut edges = Vec::from([edge(511, 0), edge(count, 511)]);
        for current in 1..count {
            if current != 511 {
                edges.push(edge(current, if current == 512 { 510 } else if current == 1 { 2 } else { current - 1 }));
            }
        }
        edges.sort();
        assert_eq!(edges.len(), count);
        let snapshot = GraphSnapshotV1 {
            projection: GraphRevisionV1 {
                scope: SiteGraphScopeV1 { tenant_id: "tenant".into(), site_key: "stage4-size".into() },
                corpus: GraphCorpusV1::SiteRevision, revision: format!("edges-{count}"), source: origin.clone(),
                node_count: nodes.len() as u64, edge_count: edges.len() as u64,
                content_hash: GraphSnapshotV1::body_hash(&nodes, &edges).unwrap(),
            },
            coverage: GraphCoverageV1::WholeRevision,
            nodes, edges, snapshot_hash: String::new(),
        }.seal("tenant").unwrap();
        let request = GraphNeighborhoodQueryV1 {
            projection: snapshot.projection.clone(),
            selection: GraphNeighborhoodSelectionV1 {
                root: expected[0].clone(), direction: GraphDirectionV1::Incoming,
                relations: BTreeSet::from([GraphRelationV1::DependsOn]), max_hops: 2, max_nodes: 8, max_edges: 8,
            },
        };
        let start = Instant::now();
        site_graph::materialize(graph, &snapshot, "tenant").await.unwrap();
        let preparation = start.elapsed();
        let start = Instant::now();
        let actual = site_graph::neighborhood_v2(graph, &request, "tenant").await.unwrap();
        let read = start.elapsed();
        let local = select_neighborhood(&snapshot, &request, "tenant").unwrap();
        assert_eq!(actual.dependency_snapshot.assemble("tenant").unwrap(), local);
        assert!(actual.paths.iter().any(|path| path.nodes == expected));
        assert_eq!(local.nodes.iter().map(|n| n.id.clone()).collect::<Vec<_>>(), expected);
        eprintln!(
            "CI_STAGE4_GRAPH_PART_BOUNDARY=PASS edges={count} nodes={} preparation_us={} single_read_us={} selected=3",
            snapshot.nodes.len(), preparation.as_micros(), read.as_micros(),
        );
    }
}
