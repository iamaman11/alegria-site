# V6 Neo4j Runtime Policy

Status: active policy owner for Neo4j runtime contract in canonical cutover mode.

## 1. Contract-required flags

Canonical runtime and production gate must enforce:

- `GRAPH_CAPABILITY_REQUIRED=true`
- `NEO4J_SYNC_REQUIRED=true`
- `GRAPH_QUERY_REQUIRED=true`
- `GRAPH_GDS_REQUIRED=true`

When the graph contract is required, `seo_preflight` must hard-block workflow start unless graph status is `pass`.

## 2. Required graph projections

Per-projection existence, freshness, and completeness are mandatory:

- `keyword_cluster`
- `serp_pattern`
- `page_blueprint`
- `page_node`
- `content_gap`
- `link_recommendation`
- `page_brief`

Projection lag and completeness are evaluated in preflight and production gate evidence.

## 3. Block taxonomy

Allowed graph contract outcomes:

- `pass`
- `warn` (only when graph contract is not required)
- `blocked_provider_capability`
- `blocked_missing_projection`
- `blocked_stale_projection`
- `blocked_projection_incomplete`
- `blocked_graph_contract`

Machine-readable reports must include `graph_contract_status` and `graph_block_reason`.

## 4. Authority boundary

Neo4j is a graph/reasoning support plane and projection plane.

Neo4j must not:

- mint or upgrade verified truth directly;
- bypass `candidate_validation` / `truth_adjudication`;
- mutate publish authority verdicts on its own.

Truth authority remains in deterministic truth-core steps.

## 5. Stage 4 provider baseline (09.12.2026)

The official release archives and compatibility matrix confirm Neo4j
Database 2026.10.2 with GDS 2026.10.2 (2026.10 family).
The adapter reads the actual database version, edition, explicit Cypher 25
result, GDS function version and required procedure inventory. It refuses
an unexpected version rather than attempting alternate procedure spellings.

- [Database releases](https://neo4j.com/release-notes/database/)
- [GDS releases](https://neo4j.com/release-notes/gds/)
- [Compatibility](https://neo4j.com/docs/graph-data-science/current/installation/supported-neo4j-versions/)

The existing isolated graph CI fixture exercises scoped projection including
an isolated vertex, acyclic traversal on a cycle, PageRank, weakly connected
components and node similarity; a foreign scope is excluded. It removes its
disposable in-memory projection. This is a provider baseline, not a native
subject operation or live Gate A proof. The public G02–G07 contracts,
revision-bound projections and Temporal routes follow under #150/#94.

## 6. Shared site graph contract

The existing provider-free projection_contracts crate owns the graph
scope, typed node/revision and edge identities, source locators, projection
manifest and exact snapshot digest. No Neo4j internal IDs or arbitrary
Cypher are admitted. Dependency edges point from the dependent object to
the dependency. Confirmed and candidate evidence remain distinct.
G02 accepts a revision-bound neighborhood request; G06 can evaluate a
typed snapshot without a provider. It follows incoming dependencies,
returns deterministic shortest evidence paths, terminates on cycles,
and never represents a bounded snapshot as whole-site coverage.
The structural digest alone is not evidence of authoritative origin or
freshness. Native projection readback and independent admission remain
to be implemented. Public operations are not registered by this slice.

## 7. Physical revision representation

SiteGraphRevision, SiteGraphNode and SITE_GRAPH_EDGE use exact unique
identities installed by the existing schema installer. Nodes and edges
are real native Neo4j objects, not a JSON document stored in the graph.
The revision key binds tenant/site/revision, not the contents; a changed
same revision is refused. Creation uses one transaction with bounded
UNWIND batches. Readback checks native ordinals, endpoints, scope,
counts and the complete canonical body hash. G02 now queries native scoped adjacency for the requested direction
and relationship types. The application retains only the selected
bounded result. It streams the complete revision's canonical digest and
corroborates returned objects and the eligibility of omitted edges;
the full transport envelope is no longer required for neighborhood
reads. The complete integrity scan is still O(nodes + edges) and the
native row ordering can require server-side sorting; this is not a
claim of constant latency or Neo4j snapshot isolation. Published
revisions must remain immutable through the installed writer.
The existing complete-revision materializer is still transport-bound;
the large graph fixture seeds physical rows directly. The authoritative
PG manifest producer, large revision delivery, freshness/admission and
independent Temporal route remain open.

## 8. Authoritative knowledge-history graph source

The PG owner prepares a typed graph snapshot directly from immutable
verified-knowledge revisions and their exact original candidate, decision,
source-policy and source-section evidence using the existing historical
reader. No caller-supplied graph and no new authority table. The new
graph.knowledge_history.prepare operation is independently routed by the
existing PG knowledge reader, bound to the exact admitted topic. The
corpus explicitly denotes TopicKnowledgeHistory; a complete revision is
not the whole site. Confirmation and revocation nodes and history edges
are distinct. Confirmed edge evidence means the persisted provenance
relationship, not current factual eligibility. The immutable canonical
digest addresses this projection. No live Neo4j or direct provider
interaction occurs in PG. The snapshot is currently bounded by the
existing transport budget; larger production revision delivery and the
native Neo4j owner route/freshness proof remain open.

## 9. Exact producer receipts and independent graph admission

The existing PG reader records the bounded canonical snapshot once per
admitted dispatch, in the same transaction that reads the authoritative
ledger. An exact retry returns those immutable bytes rather than a newer
revision. This is execution evidence, not a second knowledge registry.
The graph owner receives a Boolean admission (no graph body from SQL).
Independent G02 checks an exact projection against the producer receipt;
G01 checks exact snapshot bytes, using either an independently admitted
external input or an existing History-attested produced input from the
same parent. The two graph authorization functions must be granted only
to the independent graph owner, not the PG graph producer. No new
production role or deployment is installed by this migration.

The independent temporal_graph_owner now declares a single native queue
and two installed-policy operations. Graph materialization consumes
graph.snapshot and returns graph.revision. Neighborhood reading has
separate graph.revision and graph.neighborhood_selection ports, allowing
direct composition with the materializer or an independently supplied
exact revision. Both independently attest Temporal History, authorize
the exact PG receipt before graph I/O, and reject foreign topic data.
The graph worker's function-only login cannot record source receipts or
History proof; the existing separate History login records Produced
inputs. No new History principal is required. Native worker compilation, physical cross-owner fixture and
release packaging are still pending acceptance.

## 10. Native PageRank adapter (G03)

G03 calculates directed, unweighted structural centrality on one exact
physical graph revision. Relations, candidate inclusion, top-K, damping
and iteration ceiling are explicit typed inputs. All vertices (including
isolated ones) are projected. Scope and canonical revision digest are
checked before and after the algorithm; every score is matched to an
exact business identity before deterministic top-K selection. Uses
`gds.graph.project`, `gds.pageRank.stream.estimate`, and
`gds.pageRank.stream` in Cypher 25. No durable scores or truth mutation.
The algorithm memory estimate is capped at 64 MiB (not total server memory);
10,000 nodes, 100,000 edges and 100 iterations are initial execution
ceilings, not limits on the stored site. The client timeout is not a
server-side cancellation guarantee. Temporary projections are dropped by
exact name; crash/timeout orphan reconciliation and production memory/time
measurements remain required before installed acceptance.
Native provider tests exercise isolation, relationship filtering, ranking,
result bounds, memory estimate and damaged revision rejection. The native
owner declares graph.pagerank.analyze with separate revision and selection
ports and a typed PageRank result. Its exact policy admission reuses the
private selected-revision helper with G02; the operation-specific SQL wrappers
bind the permitted effect and selection schema. Physical acceptance remains open.

## 11. Native community analysis (G04)

One typed operation selects WCC (connectivity), Louvain (modularity), or
Leiden (modularity with an explicit caller seed). All use native Cypher 25
GDS streams and memory estimates, an undirected projection of selected
revision edges, and single-threaded algorithm execution. Relationship counts
are checked against twice the selected directed edge count; isolated nodes
are included. All provider node IDs are checked against the exact business
revision; groups are canonically ordered by members, with no persisted native
community IDs and no silent truncation. Community detection is structural
advice, not an authoritative factual or editorial conclusion. The current
complete partition remains bounded by the existing artifact budget; scalable
partition delivery and crash/orphan cleanup still require acceptance.

## 12. Native structural similarity (G05)

G05 uses directed, unweighted GDS Node Similarity (Jaccard, Overlap or Cosine),
with explicit edge types, candidate-evidence inclusion, minimum degree,
positive cutoff and bounded native top-K/top-N. Results use canonical business
IDs and identify their exact revision and selection. Both directions can occur;
this is not an exhaustive matrix and native tie selection at the top-N boundary
is not a deterministic completeness guarantee. The shared lifecycle verifies
scope and canonical digest, checks the GDS memory estimate and releases the
in-memory projection. No durable relationship or truth is written. Physical
provider tests cover two pages sharing a neighbor, foreign scope and empty edge
selection; native owner tests cover both binding modes. Installed acceptance,
resource measurements and crash cleanup remain open.

## 13. Native dependency impact (G06)

G06 independently consumes the exact graph revision and a typed changed node
with explicit traversal bounds. It reuses G02's native verified incoming
neighborhood and the existing deterministic shortest-path algorithm. Confirmed
and possible-in-snapshot paths remain distinct even on cycles. The complete
result includes the evidence snapshot; edge ordinals are directly resolvable.
The completeness flag applies only to dependency closure of that exact corpus;
no authoritative freshness or cross-corpus inference is implied. Result overflow
is a typed failure, not silent truncation. No GDS algorithm or new orchestrator
is needed for this exact dependency task. Native and owner tests are present;
physical acceptance and authoritative full-site corpus remain open.

## 14. Structural internal-link evidence (G07)

Existing planning.links.recommend remains the editorial planning operation.
The graph adapter prepares a distinct kind of evidence: for explicitly
selected eligible page revisions, find missing outgoing links supported by
shared confirmed topics, entities, concepts, knowledge, source revisions or
query groups. Existing LinksTo edges and candidate-only evidence are not
suggested as new links. Return exact shared business identities, canonical
ordering and the total matching target count before the requested bound.
Require a complete SiteRevision snapshot; partial neighborhoods and topic
knowledge history cannot establish absence of a link. The adapter does not
write links or infer current CMS eligibility. It is intentionally not an
installed operation until an authoritative site-revision producer proves
page identities and actual links. Full-snapshot transport limits are not
site size limits. The existing G06 contract must also support a separately
produced G02 snapshot as required by issue #150; the current convenience
revision-based route is not that acceptance proof.

## 15. Authoritative owned-topic page inventory

The new PG source reads canonical planning and CMS rows in one authorized
topic, with the current CMS revision, body digest, query-group and blueprint
identities, and candidate planning links. It emits a distinct immutable
TopicPageInventory revision and reuses the existing exact producer receipt.
No inferred confirmed LinksTo edge, fake content dependency or whole-site
coverage is allowed. The graph materializer verifies the selected producer
against the corpus and actual History. The topic inventory is not the final
SiteRevision required for G07, and does not replace the authoritative CMS.

### G06 exact composition contract

The unreleased G06 operation now takes the bounded G02 snapshot directly,
plus its matching dependency selection. A produced snapshot is verified
against the G02 child History and exact admitted bytes. A separately
supplied snapshot is corroborated by the same native bounded neighborhood
and rejected if different. Analysis references the supplied snapshot's edge
ordinals and does not traverse again on the attested produced path. The
native revision-based helper remains for direct integration tests. No
claim of current factual eligibility or full-site coverage follows.

### Published links evidence

Native publication finalization extracts internal links from the canonical
HTML whose hashes and lengths match the exact HTTPS verification receipt.
The existing immutable publication manifest metadata contains the typed
`published_release_links_v1` evidence, with release/verification identity,
all page revision identities, HTML hashes and deduplicated same-release
targets. Resolve HTML hrefs against the document/base URL; do not infer links
from planning recommendations. External URLs, self links and unknown routes
are not page-to-page edges. The evidence describes links inside this release,
not every URL reachable on the internet. A prior finalized release without
the evidence must not be interpreted as an empty link set. The graph source
still needs to select the currently authoritative finalized release and
corroborate its complete evidence before exposing SiteRevision or G07.

### Immutable publication links in the topic graph

The native finalization now pins `published_links_v1` on its existing
append-only finalization receipt. The trigger corroborates release identity,
page coverage against HTTPS HTML observations, current CMS identities and
exact target revisions. The private PG graph source reads only current
unambiguous finalized releases, with tenant and owned-topic filtering.
Unresolved replacements or rollback reservations, missing historical link
evidence and ambiguous origins do not produce confirmed current links.
Confirmed LinksTo edges use PageRevision endpoints and the exact publishing
delivery, verification and HTML digest as provenance. Planned edges remain
separate candidates. TopicPageInventory is still not a complete site
publication corpus; absence of a confirmed edge is not proof of no link.
Native Publishing admission still uses visa contexts; generic topic
publishing and full-site assembly require their own physical acceptance.

### G07 independent structural recommendations

The same native owner now exposes graph.links.discover@1. A complete
selected inventory artifact is required, not an arbitrary partial
neighborhood; it need not represent the entire website. Observed confirmed
and planned links are excluded by logical page key across revisions. The
result remains a structural recommendation, not a proof of absent links;
link_absence_verified is false. No edit, approval, embedding, or new
storage is performed. Full-site coverage and physical owner acceptance
remain open.

### Verified GDS cleanup

The adapter now checks the exact locally generated projection name through
the native Cypher 25 `gds.graph.exists` function after dropping it. Both
steps share the existing cleanup deadline. Successful analytics require
confirmed absence; if analysis failed, its original typed failure is retained
and unconfirmed cleanup is logged separately. The physical graph fixture
keeps an unrelated projection alive and verifies no adapter-created
temporary projections remain after the analytics tests. This is a
normal/handled-failure lifecycle check, not proof of recovery after worker
death or a late server-side projection creation. No blanket prefix-based
deletion is allowed in a shared catalog. [Native graph existence check](https://neo4j.com/docs/graph-data-science/current/management-ops/graph-exists/).


### User-facing graph work and transport boundary

The primary MCP user chooses a business scope and a desired operation.
Inspect installed contracts when needed. Use a single ordinary DAG with
Produced port bindings to prepare an authoritative graph, materialize it
and run one or several selected analyses; independent execution against a
previously obtained exact revision remains available. Do not require the
user to copy intermediate snapshots, choose batches, manage cursor state,
or issue database commands. This is an example composition, not a fixed
workflow. A fresh source read is required when the task needs the latest
state; a saved revision deliberately describes historical state.

Exact-head CI #1851 (9d58613) proved independent link discovery and native
streaming of a 2,048-node graph, including detection of out-of-selection
corruption. Existing GDS cleanup was also proved. The producer/materializer
still have a 448 KiB graph artifact limit; the seeded provider fixture does
not prove transport of a graph of that size from PostgreSQL. No user-facing
operation or existing supported data path is removed by deleting the
unconnected experimental revision-part module. Do not introduce a graph-only
transport protocol, manual part operations, a second orchestrator, or increase
the existing message budgets. If a concrete required corpus exceeds the
budget, implement the automatic bounded delivery as a shared internal runtime
capability under the existing Temporal authority and exact provenance, with
end-to-end evidence. Until then return the existing typed size failure;
never silently truncate or label a partial corpus as whole-site coverage.

## Stage 4 editorial operations (#243)

The existing installed pair stays pinned to Neo4j Community or Enterprise
2026.10.2 and GDS 2026.10.2. The real provider fixture observes Community,
checks the explicit Cypher 25 query and the required functions and procedures,
and rejects unavailable capabilities. The compatibility source is the vendor
matrix linked in section 5. The local matrix refresh returned HTTP 403.

| Operation | Owner | Authority and observable effect |
|---|---|---|
| `graph.knowledge_history.prepare@1` | `postgres_store` | `knowledge.history.read`. Returns immutable topic history with its evidence. |
| `graph.site.prepare@2` | `postgres_store` | `site.graph.read`. Reads the owned topics in one MVCC statement and pins the exact result in the existing receipt. |
| `graph.neighborhood.read@2` | `graph_neo4j` | `graph.traverse`. Reads a pinned projection and returns bounded paths and the evidence edges. |
| `graph.pagerank.analyze@1` | `graph_neo4j` | `graph.analytics`. Computes directed centrality with the requested damping, relationship filter and bounded top K. |
| `graph.communities.analyze@1` | `graph_neo4j` | `graph.analytics`. Computes WCC, Louvain or seeded Leiden membership. |
| `graph.similarity.analyze@1` | `graph_neo4j` | `graph.analytics`. Computes bounded similarity of outgoing neighbor sets. |
| `graph.revisions.compare@2` | `postgres_store` | `graph.history.read`. Reads both complete receipts and returns the delta and page addresses available in each revision. |
| `publishing.rebuild_impact.detect@2` | `seo_steps` | Pure. Returns page revisions with exact incoming evidence paths, route moves, hypotheses and coverage limits. |
| `planning.links.recommend@2` | `seo_steps` | Pure. Returns editorial suggestions. A matching GDS similarity result can order proposals within the supplied constraints. |

Prepare the site with `graph.site.prepare@2`. Bind its output to the
`snapshot` port of the rebuild or link operation and provide the typed
`selection`. An earlier inline snapshot can be passed independently. For
provider exploration, bind the same preparation to
`graph.projection.materialize@1` and use the exact projected revision for
the neighborhood or GDS operation. Materialization is a separate effect.
Receipts and projection identities remain scoped to tenant, site and revision.

The native neighborhood runs Cypher 25 `ACYCLIC` over the checked bounded
edge set. The artifact records traversal direction, relation filters, and
whether depth, result budget or the separate 256-path limit was reached.
An isolated node returns a complete empty path list for that selection.
When the path limit is exceeded the path list is omitted and the checked
adjacency remains available. Increase the traversal depth or choose a
narrower root and relation set when the corresponding boundary is reported.
Refresh preparation and materialize the resulting revision when current
state is needed. A stale or corrupted projection must be refreshed before
reusing it.

The dependency DTO partitions a checked body at 512 nodes and 512 edges.
Each part carries the exact revision and snapshot hash. For a large
`graph.site.prepare@2` result, the resulting Produced binding carries the
stored revision reference. The SEO child requests the full receipt
automatically through the producer's existing Temporal queue. PostgreSQL
corroborates the producer and consumer in Temporal History and rechecks the
installed policy and tenant ownership on every page. The consumer verifies
the SHA-256 of the entire receipt, its projection identity and the graph seal
before passing the typed snapshot to the deterministic evaluator. Recorded
Activity results supply the same revision on replay, even after live
content changes. Materialization in Neo4j remains a separate effect.

The internal artifact delivery wire uses 256 KiB pages and admits up to
8 MiB of canonical snapshot bytes within the existing Temporal payload
and History budgets. Identical retries and reordered pages preserve the
bytes. A missing, conflicting or mixed page gives
`graph.projection_incomplete`. Retry from a newly prepared revision when that
occurs. For `graph.result_too_large`, use a smaller authorized corpus. A
revoked policy gives `graph.admission_denied` and requires an authorized
run. Refresh a stale projection before using its GDS results. A bounded
neighborhood cannot establish whole-site link absence.
Only confirmed page metadata determines the market and publication state
of a proposed target. A candidate relationship cannot reinstate a withdrawn
page. If a revision contains conflicting confirmed markets or lifecycle
states for a page, link selection returns `graph.invalid_snapshot`. Check
the source records and prepare a consistent revision before retrying.

Run the service-independent and real provider checks from `app/rust`:

```sh
cargo test --locked -p projection_contracts -p postgres_store -p seo_steps --lib
cargo test --locked -p integration_graph_fixtures -p integration_graph_e2e --features e2e -- --nocapture
```

The native PostgreSQL and Temporal fixture is
`pg_v3_site_plan_native_commit_and_stale_snapshot` in
`integration_pg_v3_e2e --features e2e`. It uses the prebuilt exact-source
owner binaries and disposable services for the CI `pg_effect_site_plan`
shard. The named checks and expected graph are in
`graph_capability_probe_tests.rs` and `stage4_dependencies.json`.

### Stage 4 signed MCP integration check · 2026-12-17

The [PR #246 head](https://github.com/iamaman11/alegria-site/commit/59850fd27752bb1d0b0f2143c8201fb1eee345b1)
included main `2e6cefdf`. Its Git tree matched the [CI merge build](https://github.com/iamaman11/alegria-site/actions/runs/50120771502)
`3c975528`. The catalog audit covered 26 exports, 203 product versions and
three internal versions. After excluding route build IDs, all 201 entries from
[the preceding search build](https://github.com/iamaman11/alegria-site/actions/runs/50118071869)
matched. Five new versions covered site preparation, neighborhood traversal,
comparison, impact and link suggestions.

The local stand used the Worker dry-run bundle with Miniflare and a test
Access identity, signed HTTP to the native listener, PostgreSQL 18.7,
Temporal 1.32.2, Neo4j Community and GDS 2026.10.2. The listener, parent
and PostgreSQL worker were local debug builds. The graph and SEO workers
came from SHA-256 checked CI archives. The disposable reader needed
`EXECUTE` on both `review_source_search_v1` and `review_source_search_v2`
for PostgreSQL startup. No external model calls or publishing were involved.

**Fixture and checks.** Create projects `shop` and `twin` in one test
workspace with topic `delivery`. In the first project, seed approved
English page revisions `guide-r1`, `catalog-r1` and `other-r1` as CMS
fixture data. Each has an image block. Only the first two use the same
media revision. Save the original snapshot, materialize it in a separate
two-step DAG via a produced binding, and reuse the saved projection for
the four Neo4j queries. Change the fixture route from `/catalog/` to
`/new-catalog/` before preparing the second revision.

| Operation | Checked result | Largest MCP reply, bytes |
|---|---|---:|
| `graph.knowledge_history.prepare@1` | Complete empty history for the selected topic | 3,644 |
| `graph.site.prepare@2` | Three page revisions, 19 nodes, 21 edges | 49,396 |
| `graph.neighborhood.read@2` | Paths of one and two edges from the guide through its image block | 11,520 |
| `graph.pagerank.analyze@1` | 19 scored nodes on the pinned projection | 10,242 |
| `graph.communities.analyze@1` | Guide and catalog in one dependency component, other page outside it | 8,690 |
| `graph.similarity.analyze@1` | Jaccard 0.5 between the guide and catalog page revisions over About edges | 20,153 |
| `graph.revisions.compare@2` | Removed old route and added new route. Also read a pair of earlier v1 snapshots | 20,900 |
| `publishing.rebuild_impact.detect@2` | Only the original guide and catalog revisions, both via the image block | 10,754 |
| `planning.links.recommend@2` | One body link from the guide to the catalog, anchor “catalog”, with and without similarity | 7,358 |

Each row used six non-polling tool calls including the invalid-port control,
duplicate delivery and two output reads. The table measures the first
successful scenario for each version, including MCP serialization.
For multi-port operations the client sent one DAG step. Only the projection
setup needed two steps. The saved impact result was identical before and
after GDS ranking and the live route edit.

For each of the nine versions, an unknown port failed structural validation.
Malformed domain input failed in validation with zero execution children
and no result receipt. Across 16 successful test requests, duplicate delivery
reported `start_outcome_unknown`. Reading the original request in a new
session returned the same output. Temporal listed one parent per request.
All 16 outputs matched independently fetched child results. Offline SDK
replay passed for 17 validation and 17 execution children, including the
extra projection step. The check covers a local installation. Production
Access, Windows installation and real site publication remain separate.
