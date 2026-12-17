use super::*;
use projection_contracts::graph::{
    compare_graph_revisions,
    stage4::{DependencySnapshotV2, DEPENDENCY_PART_SIZE},
    GraphCorpusV1, GraphNodeV1, GraphOriginV1, SiteGraphScopeV1,
};

#[derive(Deserialize)]
struct Scenario {
    pages: Vec<Page>,
    basis_to_consumer: Vec<(String, String, GraphRelationV1, GraphEvidenceV1)>,
    expected: BTreeMap<String, BTreeSet<(String, String)>>,
}

#[derive(Deserialize)]
struct Page {
    key: String,
    url: String,
    revision: String,
    locale: String,
}

struct Fixture {
    nodes: BTreeMap<String, GraphNodeV1>,
    edges: BTreeSet<GraphEdgeV1>,
}

fn origin(key: &str, revision: &str) -> GraphOriginV1 {
    GraphOriginV1 {
        owner: "test_fixture".into(),
        artifact_key: key.into(),
        revision: revision.into(),
        content_hash: "a".repeat(64),
    }
}

impl Fixture {
    fn new() -> Self {
        Self {
            nodes: BTreeMap::new(),
            edges: BTreeSet::new(),
        }
    }

    fn node(&mut self, kind: GraphNodeKindV1, key: &str, revision: &str) {
        self.nodes.entry(key.into()).or_insert_with(|| GraphNodeV1 {
            id: GraphNodeIdV1 {
                kind,
                key: key.into(),
                revision: revision.into(),
            },
            origin: origin(key, revision),
        });
    }

    fn id(&self, key: &str) -> GraphNodeIdV1 {
        self.nodes[key].id.clone()
    }

    fn connect(
        &mut self,
        consumer: &str,
        basis: &str,
        relation: GraphRelationV1,
        evidence: GraphEvidenceV1,
    ) {
        self.edges.insert(GraphEdgeV1 {
            from: self.id(consumer),
            to: self.id(basis),
            relation,
            evidence,
            origin: origin(consumer, "1"),
        });
    }

    fn page(&mut self, key: &str, url: &str, revision: &str, locale: &str) {
        use GraphEvidenceV1::Confirmed;
        self.node(GraphNodeKindV1::PageRevision, key, revision);
        self.node(GraphNodeKindV1::Entity, url, "route-1");
        self.node(GraphNodeKindV1::Locale, locale, "locale-1");
        self.connect(key, url, GraphRelationV1::About, Confirmed);
        self.connect(key, locale, GraphRelationV1::About, Confirmed);
    }

    fn snapshot(&self, site: &str, revision: &str) -> GraphSnapshotV1 {
        let mut nodes: Vec<_> = self.nodes.values().cloned().collect();
        nodes.sort_by(|left, right| left.id.cmp(&right.id));
        let edges: Vec<_> = self.edges.iter().cloned().collect();
        let projection = GraphRevisionV1 {
            scope: SiteGraphScopeV1 {
                tenant_id: "tenant".into(),
                site_key: site.into(),
            },
            corpus: GraphCorpusV1::SiteRevision,
            revision: revision.into(),
            source: origin(site, revision),
            node_count: nodes.len() as u64,
            edge_count: edges.len() as u64,
            content_hash: GraphSnapshotV1::body_hash(&nodes, &edges).unwrap(),
        };
        GraphSnapshotV1 {
            projection,
            coverage: GraphCoverageV1::WholeRevision,
            nodes,
            edges,
            snapshot_hash: String::new(),
        }
        .seal("tenant")
        .unwrap()
    }
}

fn evaluate(snapshot: &GraphSnapshotV1, change: SiteChangeV2, max_hops: u8) -> SiteImpactReportV2 {
    let snapshot = DependencySnapshotV2::from_snapshot(snapshot.clone(), "tenant").unwrap();
    DetectPublishingRebuildImpactV2::evaluate(
        &SiteImpactInputV2 {
            snapshot: DependencyInputV2::Parts(snapshot),
            change,
            max_hops,
        },
        "tenant",
    )
    .unwrap()
}

fn urls(pages: &[ImpactedPageV2]) -> BTreeSet<(String, String)> {
    pages
        .iter()
        .map(|impact| (impact.page.url.clone(), impact.page.id.revision.clone()))
        .collect()
}

#[test]
fn graph_stage4_exact_editorial_impacts_and_two_revision_delta() {
    use GraphNodeKindV1 as K;
    let input: Scenario = editorial_core::operation_owner_schema_json::decode_cms_port(
        include_bytes!("../../../integration_graph_fixtures/fixtures/stage4_dependencies.json"),
    )
    .unwrap();
    for site in ["travel", "parts"] {
        let rename = |s: &str| {
            if site == "travel" {
                s.to_owned()
            } else if let Some(path) = s.strip_prefix('/') {
                format!("/parts/{path}")
            } else {
                format!("parts-{s}")
            }
        };
        let mut f = Fixture::new();
        for page in &input.pages {
            f.page(
                &rename(&page.key),
                &rename(&page.url),
                &rename(&page.revision),
                &page.locale,
            );
        }
        for (key, kind) in [
            ("fact", K::Knowledge),
            ("block", K::Entity),
            ("translation", K::Entity),
            ("file", K::Media),
            ("section-1", K::Entity),
            ("section-2", K::Entity),
            ("template", K::Template),
            ("other-template", K::Template),
        ] {
            let key = rename(key);
            f.node(kind, &key, "1");
            if kind == K::Entity {
                f.nodes.get_mut(&key).unwrap().id.key = format!("block:{key}");
            }
        }
        for (basis, consumer, relation, evidence) in &input.basis_to_consumer {
            f.connect(&rename(consumer), &rename(basis), *relation, *evidence);
        }
        let baseline = f.snapshot(site, "before");
        let expected = |what: &str| {
            input.expected[what]
                .iter()
                .map(|(url, revision)| (rename(url), rename(revision)))
                .collect()
        };
        let fact = evaluate(
            &baseline,
            SiteChangeV2::Fact {
                basis: f.id(&rename("fact")),
            },
            4,
        );
        assert_eq!(urls(&fact.confirmed), expected("fact"));
        assert_eq!(fact.hypotheses[0].page.id.key, rename("D"));
        assert!(fact.unknown.is_empty());
        // A similarity candidate can add a hypothesis, never a dependency.
        let confirmed_only = Fixture {
            nodes: f.nodes.clone(),
            edges: f
                .edges
                .iter()
                .filter(|edge| edge.evidence == GraphEvidenceV1::Confirmed)
                .cloned()
                .collect(),
        };
        let without_candidates = evaluate(
            &confirmed_only.snapshot(site, "without-candidates"),
            SiteChangeV2::Fact {
                basis: f.id(&rename("fact")),
            },
            4,
        );
        assert!(without_candidates.hypotheses.is_empty());
        assert_eq!(without_candidates.confirmed, fact.confirmed);
        let file = SiteChangeV2::File {
            basis: f.id(&rename("file")),
        };
        let file_before = evaluate(&baseline, file.clone(), 4);
        assert_eq!(urls(&file_before.confirmed), expected("file"));
        let a = file_before
            .confirmed
            .iter()
            .find(|row| row.page.id.key == rename("A"))
            .unwrap();
        assert_eq!(a.paths.len(), 2);
        assert!(a.paths.iter().all(|path| path.block_keys.len() == 1));
        for path in &a.paths {
            assert_eq!(path.direction, GraphDirectionV1::Incoming);
            assert!(path.edges.iter().all(|edge| baseline.edges.contains(edge)));
            assert_eq!(path.edges.last().unwrap().from, a.page.id);
        }
        let template = evaluate(
            &baseline,
            SiteChangeV2::Template {
                basis: f.id(&rename("template")),
            },
            4,
        );
        assert_eq!(urls(&template.confirmed), expected("template"));
        assert_eq!(template.excluded[0].id.key, rename("D"));
        let route = evaluate(
            &baseline,
            SiteChangeV2::Route {
                page: f.id(&rename("A")),
                old_url: rename("/ru/guide"),
                new_url: rename("/ru/new-guide"),
            },
            4,
        );
        assert_eq!(urls(&route.confirmed), expected("route"));
        let moved = route.route_change.unwrap();
        assert_eq!(
            (moved.page.url, moved.new_url),
            (rename("/ru/guide"), rename("/ru/new-guide"))
        );

        let catalog = f.id(&rename("C"));
        let file_id = f.id(&rename("file"));
        f.edges
            .retain(|edge| !(edge.from == catalog && edge.to == file_id));
        f.connect(
            &rename("D"),
            &rename("file"),
            GraphRelationV1::UsesMedia,
            GraphEvidenceV1::Confirmed,
        );
        let observed = f.snapshot(site, "after");
        let delta = compare_graph_revisions(&baseline, &observed, "tenant").unwrap();
        assert_eq!(delta.removed_edges.len(), 1);
        assert_eq!(delta.added_edges.len(), 1);
        assert_eq!(delta.removed_edges[0].from.key, rename("C"));
        assert_eq!(delta.added_edges[0].from.key, rename("D"));
        assert_eq!(
            urls(&evaluate(&observed, file.clone(), 4).confirmed),
            expected("file_after")
        );
        assert_eq!(evaluate(&baseline, file, 4), file_before);
    }
}

#[test]
fn graph_stage4_parts_are_pinned_across_boundary_retries_and_live_changes() {
    use GraphEvidenceV1::Confirmed;
    use GraphRelationV1::UsesMedia;
    for dependency_count in [513, 10_011] {
        let mut f = Fixture::new();
        f.node(GraphNodeKindV1::Media, "root", "1");
        for number in 0..dependency_count - 1 {
            let key = format!("asset-{number:05}");
            f.node(GraphNodeKindV1::Media, &key, "1");
            f.connect(&key, "root", UsesMedia, Confirmed);
        }
        f.page("control-page", "/guide", "page-1", "en");
        f.connect(
            "control-page",
            &format!("asset-{:05}", dependency_count - 2),
            UsesMedia,
            Confirmed,
        );
        let before = f.snapshot("travel", "initial");
        let change = SiteChangeV2::File {
            basis: f.id("root"),
        };
        let mut parts = DependencySnapshotV2::from_snapshot(before.clone(), "tenant").unwrap();
        assert!(parts.parts.len() > dependency_count / DEPENDENCY_PART_SIZE);
        let run = |parts: &DependencySnapshotV2, tenant: &str| {
            DetectPublishingRebuildImpactV2::evaluate(
                &SiteImpactInputV2 {
                    snapshot: DependencyInputV2::Parts(parts.clone()),
                    change: change.clone(),
                    max_hops: 4,
                },
                tenant,
            )
        };
        let first = run(&parts, "tenant").unwrap();
        assert_eq!(
            urls(&first.confirmed),
            BTreeSet::from([("/guide".into(), "page-1".into())])
        );
        assert!(first.unknown.is_empty());
        parts.parts.reverse();
        parts.parts.push(parts.parts[0].clone());
        assert_eq!(run(&parts, "tenant").unwrap(), first);
        assert!(run(&parts, "foreign").is_err());

        f.page("new", "/new", "page-2", "en");
        let later = f.snapshot("travel", "later");
        parts.parts.push(
            DependencySnapshotV2::from_snapshot(later, "tenant")
                .unwrap()
                .parts
                .remove(0),
        );
        assert_eq!(
            run(&parts, "tenant"),
            Err(GraphFailureV1::ProjectionIncomplete)
        );
        parts.parts.pop();
        parts.parts.retain(|part| part.index != 0);
        assert_eq!(
            run(&parts, "tenant"),
            Err(GraphFailureV1::ProjectionIncomplete)
        );
        let truncated = evaluate(&before, change, 1);
        assert!(truncated.confirmed.is_empty());
        assert_eq!(
            truncated.unknown,
            BTreeSet::from([ImpactLimitationV2::DepthLimit])
        );
        assert!(truncated.excluded.is_empty());
    }
}

#[test]
fn graph_stage4_editorial_links_exclude_ineligible_targets() {
    use crate::owner_pure_operations::graph_links::*;
    use GraphEvidenceV1::Confirmed;
    let mut f = Fixture::new();
    f.node(GraphNodeKindV1::Topic, "travel", "1");
    for (kind, key) in [
        (GraphNodeKindV1::Entity, "market:gb"),
        (GraphNodeKindV1::Entity, "market:us"),
        (GraphNodeKindV1::Entity, "lifecycle:published"),
        (GraphNodeKindV1::Entity, "lifecycle:deprecated"),
    ] {
        f.node(kind, key, "1");
    }
    for key in [
        "source",
        "valid",
        "linked",
        "withdrawn",
        "foreign",
        "inaccessible",
    ] {
        f.page(key, &format!("/en/{key}"), "1", "en");
        f.connect(key, "travel", GraphRelationV1::About, Confirmed);
        f.connect(
            key,
            if key == "foreign" {
                "market:us"
            } else {
                "market:gb"
            },
            GraphRelationV1::About,
            Confirmed,
        );
        f.connect(
            key,
            if key == "withdrawn" {
                "lifecycle:deprecated"
            } else {
                "lifecycle:published"
            },
            GraphRelationV1::About,
            Confirmed,
        );
    }
    f.connect("source", "linked", GraphRelationV1::LinksTo, Confirmed);
    let mut input = EditorialLinkInputV2 {
        snapshot: DependencyInputV2::Inline(f.snapshot("travel", "1")),
        selection: EditorialLinkSelectionV2 {
            source: f.id("source"),
            paragraph: LinkParagraphV2 {
                block_key: "p1".into(),
                text: "Browse the visa guide here.".into(),
                zone: LinkZoneV2::Body,
            },
            candidates: [
                ("valid", LinkEligibilityV2::Available),
                ("source", LinkEligibilityV2::Available),
                ("linked", LinkEligibilityV2::Available),
                ("withdrawn", LinkEligibilityV2::Available),
                ("foreign", LinkEligibilityV2::Available),
                ("inaccessible", LinkEligibilityV2::Inaccessible),
            ]
            .into_iter()
            .map(|(key, eligibility)| EditorialLinkCandidateV2 {
                target: f.id(key),
                eligibility,
                topic: f.id("travel"),
                anchor: "visa guide".into(),
            })
            .collect(),
            max_proposals: 4,
            similarity: None,
        },
    };
    let result = RecommendInternalLinksV2::evaluate(&input, "tenant").unwrap();
    assert_eq!(result.proposals.len(), 1);
    let proposal = &result.proposals[0];
    assert_eq!(proposal.source.url, "/en/source");
    assert_eq!(proposal.target.url, "/en/valid");
    assert_eq!(proposal.block_key, "p1");
    assert_eq!(proposal.anchor, "visa guide");
    assert_eq!(proposal.zone, LinkZoneV2::Body);
    assert_eq!(proposal.topic_edges[0].to.key, "travel");
    // A proposed lifecycle must not restore a withdrawn target, even
    // when it follows the confirmed lifecycle in the stored edge order.
    f.connect(
        "withdrawn",
        "lifecycle:published",
        GraphRelationV1::About,
        GraphEvidenceV1::Candidate,
    );
    input.snapshot = DependencyInputV2::Inline(f.snapshot("travel", "2"));
    let checked = RecommendInternalLinksV2::evaluate(&input, "tenant").unwrap();
    assert_eq!(checked.proposals, result.proposals);

    input.selection.candidates.remove(0);
    let empty = RecommendInternalLinksV2::evaluate(&input, "tenant").unwrap();
    assert!(empty.proposals.is_empty());
    assert_eq!(
        empty.limitation,
        Some(LinkProposalLimitV2::NoEligibleTarget)
    );

    // Two confirmed markets for one page cannot be resolved by key order.
    f.connect("valid", "market:us", GraphRelationV1::About, Confirmed);
    input.snapshot = DependencyInputV2::Inline(f.snapshot("travel", "3"));
    assert_eq!(
        RecommendInternalLinksV2::evaluate(&input, "tenant").unwrap_err(),
        GraphFailureV1::InvalidSnapshot
    );
}
