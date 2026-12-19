# siteArchitect native owner images — GitHub-only release

The canonical source is `iamaman11/alegria-site`. Windows is an **installer**,
not a Docker or Rust build host. These fifteen native images are independent
release images, not an alias for the existing Temporal Worker:

| Owner | Immutable release image |
| --- | --- |
| PostgreSQL effects / signed ingress | `alegria-site-architect-pg:<full-source-SHA>` |
| Temporal DAG orchestrator | `alegria-site-architect-orchestrator:<full-source-SHA>` |
| Acquisition | `alegria-site-architect-acquisition:<full-source-SHA>` |
| Semantic extraction (EX-02) | `alegria-site-architect-semantic:<full-source-SHA>` |
| One-step request issuer | `alegria-site-architect-request-issuer:<full-source-SHA>` |
| Source issuer | `alegria-site-architect-source-issuer:<full-source-SHA>` |
| SEO Steps | `alegria-site-architect-seo-steps:<full-source-SHA>` |
| Truth | `alegria-site-architect-truth:<full-source-SHA>` |
| DataForSEO | `alegria-site-architect-dataforseo:<full-source-SHA>` |
| Web | `alegria-site-architect-web:<full-source-SHA>` |
| Knowledge Vector | `alegria-site-architect-knowledge-vector:<full-source-SHA>` |
| Graph / Neo4j | `alegria-site-architect-graph:<full-source-SHA>` |
| Editorial provider | `alegria-site-architect-editorial-provider:<full-source-SHA>` |
| Google | `alegria-site-architect-google:<full-source-SHA>` |
| One-shot access approver | `alegria-site-architect-access-approver:<full-source-SHA>` |

## From source to signed images

The `ci` workflow starts packaging automatically after a qualifying merge
into `main`. A full PR run must first assemble and audit the native catalog.
Documentation-only PRs skip release packaging.

1. `package` builds the Worker, Starter and CLI. Its `release-deps` stage
   primes Cargo on the generated skeleton, then removes all workspace
   artifacts. Only external dependencies can be reused by real builds.
2. `package-site-architect` uses Buildx Bake to reference that stage from
   the same checkout. A cache miss rebuilds the stage from the locked inputs.
   Four separate Cargo commands preserve their feature sets, including the
   policy-enabled client. The default orchestrator remains a separate binary.
3. `automation/site_architect_images.py` supplies the target, tag and binary
   for each image. The job checks both revision labels, the image ID and
   the entrypoint. Look for `NATIVE_IMAGE=PASS` by owner. The archive uses
   the tags from the verified manifest.
4. The job verifies the signed Worker archive before using its CLI to
   assemble the catalog. It signs the native image archive, the manifest
   with its archive digest, and the catalog independently.

On Windows, select the successful packaging run and check out that exact
40-character source SHA in a clean checkout before running the installer.

   ```powershell
   pwsh -NoProfile -File infra/local/windows_site_architect_images.ps1 `
     -SourceSha '<40-character-main-SHA>' -RunId <GitHub-Actions-run-ID>
   ```

The installer writes downloads only beneath `B:\Alegria\runtime` in a
deterministic cache identified by release SHA and GitHub run ID. It checks
the exact GitHub run and fifteen executable identities, verifies archive checksum
and the **exact workflow signer** for three GitHub attestations: the Docker archive,
the signed schema-v3 manifest binding all fifteen IDs to its digest, and the
complete V3 owner catalog (exact versioned product matrix plus internal routes). All three attestations are required
before any `docker image load`; after import, image IDs, SHA labels,
entrypoints and the immutable catalog bytes are read back.
A verified, unchanged import skips image load; a corrupt or interrupted cache
is **NO-GO** pending operator inspection, never automatically deleted. Legacy
unsigned/schema-v1 manifests are rejected for new imports; already installed
historical Docker images are preserved. Before
any Docker mutation it rejects alternate Docker contexts/host overrides and
requires the physically verified Windows B `desktop-linux` named-pipe Linux
Engine. Docker operations are bounded; an import timeout has an unknown effect
and must not be retried blindly. It never compiles code,
starts application containers, changes Cloudflare policies or grants a Temporal Start.
A temporary offline helper writes and reads the signed immutable catalog only.

Current Compose pilot services require native `--healthcheck` support on the
PostgreSQL ingress, Orchestrator, Acquisition and Semantic images. Newly built images
advertise `by.alegria.site-architect-healthcheck-v1=true`; historical images
(including the previously imported pilot release) do not. **Do not promote
legacy images under these Compose files.** Use the attested GitHub release
from the accepted `main` commit.

Cutover of existing pilot containers is a separate guarded operation: inspect
and preserve their current volumes, networks, identity binding, and secrets;
then replace only exact pilot containers with these attested images. Do not
remove live images or declare the MCP E2E/SQL grant accepted merely because
an image import succeeded.

## Catalog checks at release

The owner binaries export their typed contracts. The native CLI assembles and
audits the complete current catalog. The release step checks the source SHA,
routes, schema and contract fingerprints, operation identities and internal
route count. The signed catalog and audit are retained with the run.

This check covers the current source only. It does not compare historical
releases, migrate saved recipes or establish live runtime readiness. Review
changes to meaning, units and wire formats before reusing a revision.

## Knowledge and Sources owner in the release profile

The existing PostgreSQL owner exports typed Knowledge/Sources operations
on the same queue. Apply canonical database migrations before activation.
Configure exactly two tenant-bound non-inheriting LOGIN identities in the
protected PG secret volume: `knowledge-writer.dsn` and `knowledge-reader.dsn`
(`PG_KNOWLEDGE_WRITER_DATABASE_URL_FILE` and `PG_KNOWLEDGE_READER_DATABASE_URL_FILE`).
Use the [registered operations](../../app/rust/services/temporal_pg_effects/src/knowledge_schema_owner/operations.rs)
and the [owner's function list](../../app/rust/services/temporal_pg_effects/src/knowledge_schema_owner.rs)
for the exact Reader and Writer grants. The Reader also needs the graph receipt
function added by `functions(Access::Reader)`. The [disposable acceptance fixture](../cloudflare/site-architect-mcp/test/acceptance/web-fixture.sql)
shows the corresponding `GRANT EXECUTE` statements for `schema_reader` and
`schema_writer`. Use the identities from your installation. The fixture itself
creates test roles and data and must only run on a disposable database.

For a Stage 3 upgrade, apply [the retrieval migration](../../app/db/migrations/20261217_0014_stage3_retrieval.sql)
and grant the Reader `EXECUTE` on
`pipeline.review_source_search_v2(uuid,text,bytea,bytea,text)` while retaining
`pipeline.review_source_search_v1(uuid,text,bytea,bytea,text)`.
The worker checks both signatures at startup. See the [Qdrant migration procedure](../../docs/OPS_QDRANT_PROJECTION_OPERATOR_V1.md).

Both require USAGE on pipeline and exactly their own EXECUTE capability set.
No direct application table access, unrelated SECURITY DEFINER capability,
role switching or generic effect login is permitted. Start authorization,
tenant scope, exact Temporal node identity and immutable revision/receipt
checks remain unchanged. No per-operation credentials and no legacy alias.
Administrator provisioning remains explicit; CI uses disposable grouped
roles, not production credentials. Catalog export alone is not live readiness.
Produced delivery uses the same worker's existing tenant-bound PG effect
login (`effect.dsn`) for independently observed Temporal History evidence.
Grant that restricted NOINHERIT login alone:
`pipeline.record_site_architect_produced_input_v1(uuid,text,bytea,text,text,text,integer,bytea,jsonb)`.
No new DSN, user grant or approval. Do not grant the function to the Start,
Knowledge reader or Knowledge writer. The effect login must have no direct
table writes or Knowledge subject functions. The private SQL input fence
requires exact admitted bytes for External and immutable History evidence
from the distinct login for Produced. Domain scope, revision and source
checks remain unchanged. Actual compatible product edges still require
native History acceptance under #150.

## Technology authority and interaction boundaries

This is the deployment interpretation of the accepted #150 plan, not a second
architecture or execution plan. The GitHub main source and trusted owner
catalog define code, contracts and releases. An installed runtime holds
business data, not source-code authority.

| Technology | Owns | Must not own |
|---|---|---|
| PostgreSQL business database / CMS | Original sources, factual evidence, decisions, immutable revisions, site state, policy, usage and effect receipts | Vector coordinates, graph projections, provider execution, orchestration |
| Voyage AI | Embedding and rerank computation under a metered owner | Durable project state, source truth, publishing or independent workflows |
| Qdrant | Exact paid vector artifacts and scoped semantic indexes | Original source bodies, verified knowledge decisions, CMS revisions or financial authority |
| Neo4j / GDS | Derived scoped graph, graph traversal and analytical results | Authoritative knowledge/CMS changes or replacement for PostgreSQL |
| Temporal | Typed independent operation execution, compatible DAG edges, History, replay and failure evidence | Business truth, direct provider calls in the generic workflow, a second CMS or permanent vector query store |
| Rust owners | Typed subject contracts, deterministic algorithms and the authorized effects of their resources | Hidden cross-owner RPC, untyped arbitrary SQL/Cypher or implicit workflow chains |
| ChatGPT / native MCP | Discovery, typed inputs, research, expert decisions and composition | Bypassing the owner or editing storage directly |
| Astro | Reproducible site build from an exact approved CMS snapshot | Durable CMS or runtime orchestration |
| Cloudflare | Public static delivery, DNS/TLS/CDN/security; separate authenticated MCP transport | Private authoritative CMS storage or unapproved public deployment |

Use the same Temporal execution path for one node and compatible DAGs.
The vector owner's restricted SQL calls are technical metering/admission, not
a PostgreSQL subject-owner call. Source preparation reads the authoritative
version in PostgreSQL; subsequent vector operations consume typed artifacts.
Index authorization uses input/result digests, not copies of vector arrays.
Qdrant returns references to exact source revisions; source reads and factual
decisions belong to the PostgreSQL/Truth owners. Neo4j receives checked scoped
projections and returns graph observations, not verified claims. Publishing
consumes exact CMS/revision artifacts and commits published state only after
independent public readback. The public static site must not need the CMS.

Paid compute, index and source search use compact references in Temporal History.
Only explicit bounded coordinate materialization for pure algorithms returns arrays.
The new vector contour stores one exact paid Dot representation in Qdrant.
Voyage unit length is checked before storage; source search uses the same
coordinates, activated by an independently authorized metadata update.
Native grouping by source identity prevents repeated hits from overlapping
batches; partial reuse of overlapping requests remains a separate requirement.

Current code audit: the native PG owner has an explicit forbidden provider
dependency fence; the default generic orchestrator does not link site domain
or provider crates. Its optional native-policy binary is a Start client, not a
second worker. The existing mixed legacy `temporal_worker` and
`projection_delivery` / `outbox_worker` still exist in the source tree.
They are not the target native release execution path and must not be used
to add new cross-owner composition. The remaining graph/publishing cutovers
are stages 4 and 8 of #150; their existence in source is not proof of readiness
or permission to retain a second production renderer.

## Stage 3 vector owner (development acceptance)

The existing Knowledge Vector owner receives the prepared
`knowledge.embedding_request@1` from PostgreSQL, computes or reuses
the exact admitted request, and produces `knowledge.embedding_reference@1`.
The paid result is a typed `knowledge.embedding_reference@1` containing scope,
profile, original dispatch identity, request/result SHA-256 and ordered item
identities, never coordinates or source text. Indexing and search resolve this
reference against the confirmed receipt and exact Qdrant coordinates. Either
a Produced edge or the exact External reference from a prior run can be used.
Source indexing additionally requires independently prepared-source lineage.
The independent `knowledge.rerank` operation ranks the entire supplied
typed candidate set with rerank-3 or rerank-3-lite. It does not discover
additional candidates, compute embeddings or read Qdrant. It shares the
same installed tariff and per-run Voyage budget ledger. Exact confirmed
requests can be read with zero new tokens and no provider credential.
Only ranking IDs, hashes, scores and declared source references are
persisted; no document text or coordinates. The existing PostgreSQL reader supplies exact saved source sections through
`evidence.sources.prepare_rerank`. Its output is the same typed rerank input.
The caller selects current-policy-only or explicitly historical/unassessed
materials; withdrawn, future or missing sections are rejected. Current means
policy freshness of the selected snapshot, not automatically latest revision.
The Temporal owner attests the exact producer History before paid admission;
externally authored inputs retain declared-only provenance. No direct owner RPC.

Source vector indexing activates the same addressed Qdrant points only
after exact readback of the paid vector and the hash-verified text projection
from the attested PostgreSQL source preparation. The native Qdrant 1.20 BM25
full-text index and keyword payload indexes are installed once by the index
effect; search never creates indexes. The original source remains in PostgreSQL.
The existing source search policy selects semantic or hybrid explicitly.
Hybrid uses the original query text (hash-matched to the query vector receipt)
and native RRF with the same scope filter on both prefetch branches and grouped
source identity. Results distinguish dot-product scores from RRF; no score is
a probability or truth assessment. The independent `knowledge.source_text.search` contract uses the same native
BM25 corpus without a query vector, provider credential or paid budget. The
explicit document profile selects the installed corpus; this does not yet
index unembedded source documents.
Freshness/latest-revision reconciliation and cross-tenant corpus-statistics
isolation are not established by this index/filter alone.

The explicit `knowledge.embeddings.read` operation materializes a bounded
coordinate set for pure mathematics; it never invokes Voyage.
PostgreSQL stores SHA-256 request/result digests, original dispatch identity,
state, usage and the typed reference manifest of each confirmed original receipt;
never embedding coordinates or duplicate request text. Scoped reuse discovery
returns at most one original locator per requested computational input unit.
The owner must verify the exact Qdrant result before any reuse. The same
ledger records ordered-input-unit digests (one text or whole contextual
document). An unresolved overlapping paid attempt blocks another send even
when the item keys or batch arrangement differ. Unit-level admission locks
are acquired in stable order; unrelated requests remain independent. Discovery
and reservation share one transaction. Only the missing provider-input subset
is admitted for a new paid request; completely reused results require no
provider credential or cost reservation. Each result references immutable
physical Qdrant point addresses. Unchanged searchable identities share their
prior points; a changed source section has its own search projection, using
already verified coordinates without a second provider call. The
existing Knowledge Vector owner saves the exact paid vectors in a model/dimension
Qdrant Dot collection, reads them back before confirming SQL, and resolves reuse
from the original dispatch without a new provider call. Source indexing only
sets a checked search-visibility marker on those same points, never writes a
second copy. Missing or altered paid points deny reuse, not another charge.
No new service or per-request manual grant is needed for these routes.

### Semantic technology baseline (2026-12-09)

Use the current stable Qdrant server 1.20.3 (local Compose, Windows image
preflight and physical fixtures must agree) and the official Rust client
1.20.0. No floating image tags. See
https://github.com/qdrant/qdrant/releases/tag/v1.20.3 and
https://docs.rs/qdrant-client/1.20.0/qdrant_client/.

Native typed text profiles: voyage-4-large, voyage-4, voyage-4-lite and
voyage-code-4; contextual profile: voyage-context-4. V03 uses rerank-3 and
rerank-3-lite. Target multimodal profile: voyage-multimodal-3.5 including
text, images and video (not implemented by the text-only adapter). See
https://docs.voyageai.com/docs/choose-a-model. The legacy contextual
collection and historical evaluation evidence must not be relabeled as
new-model data: replace/reindex the legacy surface at cutover. No automatic
fallback to a retired model.

Stage 3 acceptance must cover scoped semantic and lexical/hybrid retrieval,
grouping, payload indexes and freshness, typed relevance feedback, source
and asset lineage, duplicate discovery and clustering, multilingual and
code retrieval, and multimodal retrieval. Use Qdrant native Query API,
BM25/full-text or sparse search as appropriate, rank fusion, exact readback,
and measured precision/recall, latency, memory and provider cost. Retain
exact float32 coordinates for receipts; evaluate server-side quantization
and rescoring without silently changing canonical vectors. Named vectors
and multivectors are only for a proven compatible representation, not
fabricated from pooled Voyage embeddings. Batch provider processing and
large-corpus limits require bounded typed execution and durable receipts.
Do not add another orchestrator, database, user-facing technical phase or
model inference service solely to exercise a feature. Existing plans #94
and #150 govern acceptance; this baseline is not a second plan.

For the existing vector login, apply canonical migrations and grant EXECUTE
on the following function-only capabilities in addition to the still
present legacy candidate-search functions:

- `pipeline.begin_knowledge_rerank_v1(uuid,text,text,text,text,bytea,bytea,boolean)`
- `pipeline.confirm_knowledge_rerank_v1(uuid,text,uuid,text,bytea,bigint,bigint)`
- `pipeline.begin_knowledge_multimodal_v1(uuid,text,text,text,text,bytea,bytea,bytea,jsonb,boolean)`
- `pipeline.confirm_knowledge_multimodal_v1(uuid,text,uuid,text,jsonb,bigint)`

Multimodal uses the same run budget and paid-dispatch ledger, with separate installed text-token and image/video-pixel ceilings and rates. A confirmed original manifest carries actual provider counters, while an exact reuse has zero new usage/cost. No new tariff or production grant is installed automatically.
- `pipeline.begin_knowledge_embedding_v2(uuid,text,text,text,text,bytea,bytea,text,boolean,jsonb)`
- `pipeline.confirm_knowledge_embedding_v2(uuid,text,uuid,text,text,bigint,bigint,bytea)`
- `pipeline.find_knowledge_embedding_reuse_v1(uuid,text,bytea,text,bytea,jsonb)`
- `pipeline.authorize_source_vector_search_v1(uuid,text,bytea,text,text,bytea)`
- `pipeline.authorize_source_text_search_v1(uuid,text,bytea,bytea,text)`
- `pipeline.authorize_source_discovery_v1(uuid,text,bytea,bytea,text)`
- `pipeline.authorize_source_matrix_v1(uuid,text,bytea,bytea,text)`
- `pipeline.load_source_matrix_receipt_v1(uuid,text,bytea,bytea,text,text)`
- `pipeline.record_source_matrix_receipt_v1(uuid,text,bytea,bytea,text,text,bytea)`
- `pipeline.authorize_source_vector_index_v1(uuid,text,bytea,text,text,bytea)`
- `pipeline.authorize_embedding_read_v1(uuid,text,bytea,text,text,bytea)`
- `pipeline.authorize_multimodal_read_v1(uuid,text,bytea,text,bytea)`
- `pipeline.authorize_multimodal_search_v1(uuid,text,bytea,text,bytea,bytea)`

Release Compose mounts only the `media-assets-v1` subdirectory of
`alegria_site_architect_publication_data` read-only for PostgreSQL document
imports and the vector worker. Provision that subdirectory before enabling
either profile. Docker requires an existing volume subpath. The publication
worker runs as UID/GID 65532 and needs a writable private volume root and
a `media-assets-v1` directory owned by 65532 with mode 0700. Use a Docker
Engine and Compose version supporting volume subpaths. The two readers
receive no mount of the incoming files, private builds or delivery state.

Multimodal read/search use the same vector worker and task queue. Search
accepts a confirmed query reference plus a modality and result count;
the owner reads the confirmed document snapshot in bounded batches.
No new provider request is made by either operation. Compute uses this
same worker, tariff and ledger. Set its installed `SEO_STATIC_RELEASE_ROOT`
to the same private content-addressed store as the publication owner,
with read-only access for the vector process. Text-only requests need
no media root. Missing or unsupported physical media is a known no-send
failure before the committed permit; exact reuse needs neither media
nor an API credential. The shared store retains its existing Unix
permission checks. Shared media DTOs live in the provider-free
`media_asset_contracts` crate; the store cannot depend on editorial or vector
owners. The native Windows reader opens only local drive roots, rejects
reparse points, pins directories during lookup and holds the exact final
file handle against write/delete sharing while hashing. Windows
installation must provision a private ACL-controlled media tree; the
reader does not grant or change ACLs. Native Windows materialization
and physical acceptance are not asserted by this implementation.

The existing History evidence login must remain distinct from that vector
effect login. Configure `KNOWLEDGE_VECTOR_HISTORY_DATABASE_URL` using the
restricted History login; never grant its recorder function to the vector
effect login. Allow the corresponding effects on the installed policy and
install explicit model tariffs and a per-run monetary limit. No implicit
tariff, paid credential, or production grant is created by a migration.
This is a provisioning contract, not live provider acceptance.

## Installed execution policy

### Site identity and settings

An authenticated principal starts work in the installed tenant-owned
`workspace|<key>`. The caller supplies the tenant and business keys. PostgreSQL
checks the installed policy and records site and topic ownership in the same
transaction as the first revision. A site can exist before any topics, pages
or search observations.

For `site.project.create@1`, send a single `input` such as

```json
{
  "tenant_id": "demo",
  "site_key": "guides",
  "settings": {
    "title": "Field guides",
    "purpose": "Help visitors choose walks",
    "audience": "Families",
    "visitor_tasks": ["Compare walking times", "Check trail access"],
    "locales": ["en", "fr"],
    "markets": ["GB", "FR"]
  }
}
```

The stable `site_key` is the creation key. Repeating the original settings
returns revision 1 even after edits. Different settings on the same key
conflict. A project title can be shared by multiple sites.

Use `site.project.commit@2` to change at least one field. An edit such as
`{"tenant_id":"demo","site_key":"guides","expected_revision":1,"markets":["CA"]}`
replaces the full market list and returns revision 2. Omitted or null fields
retain their previous values. The previous revision stays immutable. No
request publishes content or changes existing research observations.

Use `site.state.read@2` with `{"tenant_id":"demo","site_key":"guides"}`
for the current revision and settings. In the Worker, a UUID request with
`short: true` accepts `{"site_key":"guides"}` and uses the installed tenant.
Reading the result with `summary: true` returns the settings and revision
without looking up topic attempts. With a topic key, the operation
retains its topic view and attempt filters. The site view does not aggregate
topic histories or report a publication status. Use `site.project.list@1`
to discover keys and revisions or retrieve the original metadata for a saved
revision. It retains the v1 projection of title, purpose and locales.

Existing v1 projects remain readable. The first v2 edit of a legacy site
must supply audience, visitor tasks and markets. The site view omits
`project` until these fields exist. A v1 write cannot overwrite a revision
with the extended brief.

Use `site.topic.commit@2` to create a topic on a registered site. Supply
`tenant_id`, `site_key`, `topic_key`, `expected_revision: 0`, `title` and
`purpose`. To rename that topic after creation, send
`{"tenant_id":"demo","site_key":"guides","topic_key":"repairs","expected_revision":1,"title":"Maintenance"}`.
An edit must supply at least one of the two text fields. Omitted or null
fields retain their values. The response includes the complete topic and
its previous revision. Both versions of `site.topic.commit` share a revision
sequence. On a conflict, read the current topic with `site.topic.list@1`
and reconcile changes before retrying. Include `revision` to read a saved
version. These edits leave page assignments and knowledge records intact.

Apply `20261219_0001_site_identity.sql` and
`20261219_0002_topic_revision_patch.sql` before installing the updated owner
catalog and workers. Retain the existing grants and add EXECUTE on
`pipeline.create_site_project_v1`, `pipeline.commit_site_project_v2` and
`pipeline.commit_site_topic_v2` to
the knowledge writer and `pipeline.read_site_identity_for_run_v1` to the
separate observation reader. See the exact signatures in the disposable
web fixture. Keep the helper functions private. Authorize the required
effects individually in the installed policy (`postgres.site.project.create`,
`postgres.site.project.edit`, `postgres.site.project.list`,
`postgres.site.topic.edit`, `postgres.site.topic.list` and
`postgres.site_state.read`). Re-export the pinned schemas for both the
knowledge and observation owners.

Apply migrations through `20261219_0007_design_assignments.sql` before updating the catalog.
Grant EXECUTE on `pipeline.upload_site_plan_v1`, `pipeline.commit_site_plan_v2` and `pipeline.commit_page_route_v2`
to the knowledge writer and `pipeline.read_site_plan_v2` and
`pipeline.read_site_inventory_v2` to the knowledge reader. The exact signatures
are in the web fixture. Re-export both the knowledge-schema and SEO Steps
catalogs. Authorize the four effects individually as needed
(`postgres.site_plan.commit_v2`, `postgres.page_route.commit_v2`,
`postgres.site_plan.read_v2`, `postgres.site_inventory.read_v2`).

Use `planning.site_plan.author@2` for a pure assessment of a full proposed
site plan against the supplied inventory rows. Pass the approved `changes`
to `planning.site_plan.commit@2` with expected revision 0 for a new plan.
Use the returned revision for subsequent changes. Pages have stable keys
across the site and separate labels for the SEO title, H1, menu and breadcrumb.
Assignments may be deferred with a reason. The commit projects page identities
into the existing topic scopes and page nodes. An omitted existing page,
a changed identity or a changed path conflicts with the saved plan.

#### Multipart site plans

For plans larger than a single command, call `planning.site_plan.upload@1`
through `site_architect_execute`. It uses the same `postgres.site_plan.commit_v2`
permission. Each call gets a fresh request ID. Keep the same tenant, workspace,
principal, site, expected revision, upload ID (a lowercase UUID works) and
part count. The following example uses JavaScript objects as MCP inputs.

```js
const batch = {tenant_id, site_key, expected_revision: 0, upload_id, part_count: 2};
const first = {...batch, action: {kind: "part", index: 0, pages: firstPages, assignments: []}};
const second = {...batch, action: {kind: "part", index: 1, pages: remainingPages, assignments}};
const commit = {...batch, action: {kind: "commit", checksums: [firstHash, secondHash],
  reason: "Add product guides", exceptions: [], experiment: null}};
```

Send up to 64 parts in any order, each within the 384 KiB command limit.
Use each `staged` receipt's checksum at its zero-based index. Repeating an
identical part returns the same checksum. For changed content start a new
upload. Parts expire after 24 hours, with at most 128 active parts per site.
The next upload removes expired rows. A successful multipart commit clears
all uploads for that site's previous revision.

Commit checks the ordered manifest, validates the whole plan (up to 1,000
pages and 2,000 assignments), then saves one revision and its page nodes in
one transaction. Until `committed`, readers see the previous plan. On a
revision conflict, read the current plan before retrying. For an uncertain
outcome, use `get_run` with the original request ID.

#### Site routes and reads

Use `planning.page_route.commit@2` for desired moves, merges and retirements
on those keys. Pin the site revision, source path and any observed CMS
revision. Each decision advances the same site revision and records incoming
references. The reader keeps the original address and exposes pending 301
and 410 responses in the routes view. A pending redirect cannot be chained.
Publication and public readback belong to the release owner.

Start both readers with offset 0 and limit 1–50. For continuation pass
`snapshot` and `next_offset` as `offset` with the same filters or view.
`planning.site_plan.read@2` provides pages, menu, assignments, deferred,
routes and history. Pass a revision to open another view at the same point.
`planning.site_inventory.read@2` includes existing topic pages and CMS
revision IDs. Each site can hold 32 selections of up to 10,000 rows and
16 MiB each for 24 hours. Filter by topic_key, market or locale to narrow
a selection. An expired or mismatched reference requires a fresh selection.

`planning.site_plan.read@1` returns the complete current planning snapshot for
an exact topic/market/locale (or a saved visa scope) using the existing
`planning.site_snapshot` port, directly compatible with `planning.site_reconcile`.
A registered topic with a declared locale and no plan returns empty inventory;
reading never creates a scope. This is not a site-wide aggregate or historical
plan reader. The PG writer and reader use the same canonical projection.
Provision EXECUTE on the non-definer `pipeline.site_plan_snapshot_rows_v1(text)`
only to the existing plan writer in addition to its current table rights;
the restricted reader receives only `pipeline.read_site_plan_v1`, not the
projection helper. First-plan persistence under installed workspace authority
and site-wide discovery remain separate functional gaps.

The installed start context is the authority for the run, its monetary budget,
and Temporal History evidence. The concrete site or topic in the typed operation
is the authority for business storage, receipt lineage and reuse. Do not equate
them or replace target checks with tenant-wide access. Current workspace migration
covers metadata, scoped knowledge/source operations and exact target admission
for paid vector dispatch. The existing Web owner uses the installed Start policy
in addition to its independently configured egress policy. A Web capture is
bound to its original Start authority; raw registration explicitly selects an
owned site or topic and stores that target in the immutable registration receipt.
Catalog, observation history, section resolution and source policy use that
stored target, never a tenant-wide lookup. Reusing an existing Web attempt cannot
issue a second send permit. Historical registrations retain their exact original
context. Positive installed Web/Archive/History and paid provider verification,
downstream vector paths and the remaining effect-owner paths still require
separate exact tests. Existing administrative contexts must be adopted through
an explicit owned migration, not silently claimed by a new site key.

Policy is configured by the administrator once per authenticated principal and owned
context. A function-only Start login calls `authorize_site_architect_local_run_v1`
automatically for the exact compiled Start bytes. It records the existing business-run
identity and policy revision; it does not mint a user approval, one-use grant or
reservation. The independently attested owner binds the real Temporal parent Run ID
inside its effect transaction in the existing governance evidence table. Exact input,
scope, idempotency, revocation and revision checks remain mandatory.

Knowledge Schema Commit/Read, Scoped Observation (site state and knowledge
evidence), and Monitoring persist/query use the same installed policy. Their SQL paths do not consult one-step
approvals or grants, even if a historical grant exists. Scoped reads use one
read-committed function-only transaction to bind technical governance; lineage
checks and returned data share one SQL snapshot. The native PostgreSQL CI
fixtures exercise all six operations under the installed policy. The
native MCP and CLI Start share an automatic policy admission path in the
client-only `native-policy` build. The default Temporal worker is built without
this optional SQL dependency. Configure the function-only Start DSN via
`SITE_ARCHITECT_NATIVE_POLICY_DATABASE_URL_FILE`, the installed context via
`SITE_ARCHITECT_NATIVE_POLICY_CONTEXT` and the authenticated subject via
`SITE_ARCHITECT_NATIVE_MCP_SUBJECT`. Grant only EXECUTE on
`authorize_site_architect_local_run_v1(uuid,text,text,bytea)` and
`verify_site_architect_local_start_v1(uuid,text,text,bytea)`, and for archived
paid results `read_dataforseo_installed_archive_v1(uuid,text,text,bytea,text,text,bytea,text,uuid,bytea,text)`
plus schema USAGE.
No policy credentials or context-selection fields enter MCP commands.
The existing CI fixture starts a real five-node, cross-domain DAG via the native CLI
and checks exact History, duplicate refusal and foreign-context refusal.
The same fixture exercises signed native HTTP readback of that CLI run and a
fresh effectful single Start, then verifies duplicate refusal and no legacy
grants. CI loopback is not a deployed Cloudflare MCP connection.
The existing attested orchestrator image packages both executables:
`/usr/local/bin/temporal_orchestrator` remains the default provider-free
worker entrypoint, and `/usr/local/bin/temporal_orchestrator_native_policy`
is the policy-enabled command client. Launch the latter with the existing
`--serve-native-mcp` or native CLI arguments, not as a second Temporal worker.
The release workflow verifies both executable files and the client-only
worker-mode refusal without network access. No new image target, owner,
or public port is added. Only the authenticated command process receives
the function-only policy DSN and signing key; do not mount them into the
generic worker. Its exact source image, trusted catalog, owned context and
private network must be provisioned during installation. A successful PR
build is not an attested image or physical MCP acceptance.

### Automatic native effect registration
The existing immutable V3 owner export carries the typed optional
`native_effect_admission: "local_policy_v1"` capability for independently
enforced bounded local effects. The common catalog loader derives
native Start eligibility from that field and the registered contract,
never from a separate operation/effect-name list. Pure routes need no
capability marker. Unmarked effect routes, schema-only declarations and
unknown capability versions cannot enter the local native Start path.
Idempotency is independent of permission: an at-most-once contract may
Start under installed policy, but its effect Activity has one attempt;
idempotent effects may retry with the same execution key. Knowledge Schema,
Scoped Observation and Monitoring emit the capability in their existing owner exports
and check it at boot. Their existing contracts and fingerprints remain unchanged.
The catalog readiness projection exposes the derived `native_start_mode`
so callers do not have to guess whether an effect supports native Start.
Common owner preflight and single external DTO binding checks now live
in the existing operation protocol and are used by Knowledge Schema,
Monitoring and Scoped Observation; their business validation, History
attestation, SQL fences and domain failures remain independent. The same
three owners use one common single-output envelope and payload receipt
constructor. Output schema and port come from the trusted contract; the
owner retains its typed DTO and durable evidence. The existing receipt
wire fields and provenance namespace are preserved. The same three owners
share the actual ActivityInfo/Temporal History attestation boundary; each
still enforces its own provenance constraints and SQL authority.
The existing offline V3 release catalog audit automatically compiles one
structural DAG per routed contract and rejects a missing/extra input port.
These probes do not validate concrete owner DTOs or execute any business
operation, and cannot upgrade runtime readiness.
Registration is not permission or runtime evidence: SQL evaluates the
installed principal/context/effect policy and the actual owner still
verifies the exact Temporal History, domain scope, durable transaction
and receipt. Paid-provider and publication effects must not claim local
policy support before their dedicated metering or release fences exist.
The native command client's single policy adapter records a new request or returns
typed denial, exact duplicate, or unknown-outcome diagnostics. Exact duplicates
and uncertain SQL outcomes require original run reconciliation, never a new Start;
a changed payload with the same run ID is denied. The SQL function is the sole policy authority; neither transport replaces owner preflight. The initial
gate supports the marked Knowledge Schema, Scoped Observation and Monitoring effects, not other local
effects, provider spend or publication. The owner supplies the exact node
identity from independently attested History; SQL binds that node to its input.
Knowledge Schema and Monitoring write receipts are keyed by run and instance,
not the entire run. All three owners share the exact single external DTO
SQL fence; their domain validators and transactions remain independent. Repeated
commits and identical read inputs are covered by an actual Temporal DAG fixture.
The shared private SQL fence now recognizes Produced only with independently
recorded History evidence. Knowledge/Sources, Monitoring and Scoped
Observation all call the same PG technical adapter; it has no subject DTO
or separate policy. No additional SQL call is made for External delivery.
Other owners with distinct SQL admission contracts still reject Produced
where their existing admission requires External. There is no fallback to
legacy admission. The superseded run-wide SQL interfaces are removed; existing
receipt rows retain their dispatch keys.
Other owners retain their existing fences until their sequential cutover. No fallback
to old approvals is permitted for migrated owners; keep historical audit rows.

## Unified native MCP (stage 2, source integration)

The current nine-command Worker uses one private `NATIVE_COMMAND` VPC
binding and the policy-enabled command binary in the existing orchestrator image
in `--serve-native-mcp` mode. The same executable serves pure and supported
effectful requests; the Temporal worker entrypoint remains provider-free.
The old five-tool SQL-grant pilot is not the new public command surface.
Native authentication pins Access issuer, resource and subject to one
installed tenant, with a separate 32-byte HMAC key in a protected file.
No caller chooses the catalog, tenant, task queue, provider or SQL authority.
The listener is opt-in and loopback by default; its reported bound address
is listener evidence only, not owner/Temporal readiness.

`get_operation` returns the actual pinned V3 JSON Schema for input/output/
failure (or exact hex protobuf descriptor bytes); `validate` defaults to
structural-only and returns owner_validation=not_performed and
domain_outcome=not_evaluated. With `mode: owners` and a fresh caller-generated
request UUID it starts a distinct typed validation-only parent on the
existing V2 queue, using the same installed catalog, compiler, machine and
owner ValidateOnly workflows. No business execution child is reachable.
`get_run` reconstructs the successful report from the actual Child requests
and completions in parent History; Produced input ports remain explicitly
deferred. A rejected DTO fails that validation run without business execution.
The successful validation report is neither business output nor effect
admission and does not authorize later execution; an execution still runs
its own owner validation against its immutable plan.
`execute` / `execute_dag` are asynchronous Starts (Pure without SQL, migrated effects under installed policy in the client build), and any uncertain
Start (including owner validation) must be reconciled via the original
request UUID with `get_run`. Use a new UUID for a later execution.
An observed parent receipt does not independently attest its owner.

The native mixed-owner CI fixture also exercises this exact HTTP executable
against its disposable Temporal namespace and three independent owner workers.
This is not an installed Cloudflare tunnel or user acceptance. Private release
topology and effect admission remain separate work under #150; do not deploy
the changed Worker using legacy pilot bindings.

## Windows B: repeatable **transport-only** pilot lifecycle

Once the attested native image is imported and the operator has verified the
dedicated Cloudflare Access app, Worker, Tunnel and VPC Service, run this from
an **exact clean checkout of current GitHub `main`**. `-Commit` names an
attested owner image release already in the history of `main` (not necessarily
the current documentation commit). It must already exist in Docker.

```powershell
pwsh -NoProfile -File infra/local/windows_site_architect_transport.ps1 -Action Status
pwsh -NoProfile -File infra/local/windows_site_architect_transport.ps1 -Action Install -Commit '<40-hex-owner-image-SHA>'
pwsh -NoProfile -File infra/local/windows_site_architect_transport.ps1 -Action Update -Commit '<40-hex-new-owner-image-SHA>'
pwsh -NoProfile -File infra/local/windows_site_architect_transport.ps1 -Action Remove
```

`Install` requires three existing **new** named volumes (signed key, Tunnel
token, empty intents). When any of these are absent, supply both operator-
approved, existing read-only source volume names using `-SourceKeyVolume` and
`-SourceConnectorVolume`; the script copies only `admission.key` and `token`
into separate owner-0600 protected new volumes. It never prints those bytes.
The source volumes and database backups remain untouched. If transitioning
from the two historical non-Compose v2 containers, `Install` additionally
requires `-AdoptExistingTransport` and verifies confinement and empty intents
before removing those **two exact containers only**.

`Update` refuses to run while any private granted-intent file is present;
coordinate real operator starts separately and never replay unknown outcomes.
`Remove` removes only the Compose-owned ingress and connector **containers**;
it does not delete any Docker volume, private key, database or backup. All
operations use `--no-build --pull never` or read-only Docker queries. Windows
never compiles or pulls a mutable native owner release.

Native ingress readiness is a bounded probe of its private loopback TCP
listener; Cloudflare Tunnel readiness and authenticated Access/SQL/Temporal
admission require separate evidence. `cloudflared` has no fake healthcheck:
its service depends on a healthy ingress, and the installer verifies that its
network namespace points to the **current exact ingress container ID**. On
an ingress replacement, a mismatched cloudflared namespace requires a scoped
connector refresh and readback, never a broad orphan cleanup.

This Compose stack intentionally has no SQL credentials, tenant grants,
Temporal connection or published port. Its sole purpose is exercising
Access → Worker → VPC Service → Tunnel → localhost ingress in **fail-closed**
mode. A healthy Tunnel or HTTP 400 on malformed proof is *not* proof of an
accepted one-use SQL grant or a Temporal Start. The remaining five attested
native images are not started by this transport installer.

## Windows B: independent native pure-owner pilot lifecycle

### Direct pure steps, recipes and History readback on the closed native channel

After installing a GitHub-attested owner image that contains the direct
`--run-pure-one` command (PR #147 and newer), use one already-authorized
Windows B operator call for an arbitrary installed **pure** step:

```powershell
$step = @{
  operation = @{ id = 'semantic.entity_spans'; revision = 1 }
  input = @{ section_id = 's1'; raw_text = 'one EUR and Warsaw' }
} | ConvertTo-Json -Depth 10 -Compress

pwsh -NoProfile -File infra/local/windows_site_architect_direct_pure.ps1 -Action Status
pwsh -NoProfile -File infra/local/windows_site_architect_direct_pure.ps1 -Action Run -CommandJson $step
```

A native single-operation Execute uses the declared port set, not a
hardcoded input/output convention. For one input, `input` is the ordinary
owner DTO; for multiple inputs, it is an object keyed by the exact installed
input port names, each containing its own DTO object. Extra, missing or
non-object port values are rejected before Start. Multi-output operations
return all declared outputs in their normal DAG receipt. No caller-supplied
route, provider or additional operation is necessary.
GetOperation also reports `native_single_input`: the exact object shape,
input/output port schemas and canonical input JSON byte limit used by
the native authoring boundary. It is absent for uninstalled declarations.
The native command budget is 384 KiB of UTF-8 JSON, including the
operation reference, metadata and escaping. The MCP Worker also limits
a signed command to 65,536 JSON values (including arrays and objects)
and nesting depth 32. A full plan with 1,000 short pages and menus fits.
Longer text, assignments and inventory count toward the same limits.
Individual literal DTOs and
their aggregate share this upper bound. The checked serialized DAG Start
is bounded at 1536 KiB and the completed receipt at 1792 KiB, including
byte-array expansion and the retained external artifacts. Both fit the
existing 2 MiB individual History payload fence. Native readback supports
the full receipt, with a 2 MiB private reply cap. A normal complete 256 KiB
UTF-8 authored document needs no split, additional storage or command.
Pathological JSON escape expansion, a smaller installed policy source
budget or a large compound DAG may still be rejected. No truncation.

The same installed orchestrator also accepts a bounded, typed DAG recipe.
Structural `validate` returns `planned_steps`: the exact compiled node identity,
operation, owner, input bindings (External or Produced), output artifact IDs,
ordering constraints, permitted effects, typed input/output schemas, invalidated
artifact types and declared idempotency policy. This is an explanation of the
compiled plan, not actual execution order, owner validation, effect admission or
provider/runtime evidence. It is derived from the existing installed catalog and
plan, not a second registry; raw input and output DTO bytes are not echoed.
Use `get_operation` for full pinned owner schemas and `get_run` for observed
Temporal History and receipts.
The native GetOperation response derives `structural_port_compatibility` from
the installed route contracts: exact schema ID and revision matches for
each input and output, including empty match lists. Schema-only declarations
without an installed route have no such projection. A match is not proof of
live execution, producer provenance, scope or effect authority. The compiler
rejects incompatible Produced bindings at the port boundary before sealing
the graph. Installed-policy Knowledge, Monitoring and Scoped Observation
require exact External bytes or independently History-attested Produced
bytes; do not infer Produced admission from schema equality.

Example:

```powershell
$recipe = @{
  steps = @(
    @{ id = 'extract'; operation = @{ id = 'semantic.entity_spans'; revision = 1 }
       inputs = @{ input = @{ kind = 'literal'; value = @{
         section_id = 's1'; raw_text = 'one EUR'
       } } } },
    @{ id = 'canonical'; operation = @{ id = 'semantic.canonicalize_mentions'; revision = 1 }
       inputs = @{ input = @{ kind = 'produced'; step = 'extract'; port = 'output' } } }
  )
} | ConvertTo-Json -Depth 20 -Compress

pwsh -NoProfile -File infra/local/windows_site_architect_direct_pure.ps1 `
  -Action ValidateRecipe -CommandJson $recipe
pwsh -NoProfile -File infra/local/windows_site_architect_direct_pure.ps1 `
  -Action RunRecipe -CommandJson $recipe

# After an unknown Start, use ONLY the original request_id printed before Start:
pwsh -NoProfile -File infra/local/windows_site_architect_direct_pure.ps1 `
  -Action GetRun -RequestId '<canonical-v4-request-id-from-start>'
```

The compiler uses trusted installed port schemas (including `source`/`sections`),
checks produced links and cycles and enforces the same command and DAG
budgets described above. Effects require the installed native policy. `GetRun` reads the
parent Temporal History: it cannot grant, retry or start any operation. The
receipt remains owner-unverified until independent child-History corroboration.

The script sends execution JSON through bounded Docker **stdin**, not through the
container command line; the installed native catalog/owner rejects unknown,
effectful or non-pure routes. A new task/input uses the same binary and needs
no SQL approval, grant, Cloudflare Access login or rebuild. `-Action Validate`
only checks the outer envelope offline and **does not** prove the route/DTO is
valid or start a Workflow. `-Action Status` is read-only.

Before a Run the script verifies the Docker Desktop engine, internal Temporal
network, three running healthy same-SHA GitHub images, matching immutable
entrypoints, read-only trusted catalog and installed namespace/queue. It
prints a fresh canonical UUIDv4 and expected Temporal Workflow ID **before**
invoking Docker. A timeout or failed Start is an unknown effect: inspect that
exact History rather than blindly repeating the request. The JSON result is
the native Temporal receipt, not yet independent History attestation.

These commands are a **native Windows operator interface**, not an already
registered ChatGPT MCP `execute`/`get_run` pair. An authenticated integration
through the existing WindowsAdmin channel and physical Windows B acceptance
remain outstanding; the public Cloudflare/SQL ingress is unchanged.

This is a **closed local process transport**, invoked with the established
WindowsAdmin channel. It does not expose a public endpoint or change the
legacy Access-protected MCP Worker. Only operator-authorized local callers
can execute the Docker command. The semantic owner must already be healthy;
the existing non-pure/effectful commands remain outside this path.

The *other* long-lived part of the isolated pilot has three native containers:
Acquisition, Semantic extraction and the typed V2 DAG Orchestrator. The separate, GitHub-built
request/source issuers are deliberately **one-shot authorization commands**,
not permanently running daemons. The PostgreSQL image hosts the private
signed ingress already described above. Each of the six release artifacts
thus retains its real ownership boundary.

Create the separate `site-architect-pilot` **Temporal namespace** once, with
one-day retention; verify it exists before bringing up owner pollers. The
network `<temporal-project>_temporal_pure_control` must already exist as an
**internal-only** Compose bridge attached to the Temporal server. The Windows
operator resolves the project and verifies the bridge from Docker inventory. No port is
published, no provider can be contacted, and the base `default` namespace is
not used by these three new workers.

From a clean checkout of the current canonical GitHub `main`, with the three
attested native images already loaded on B:, use:

```powershell
pwsh -NoProfile -File infra/local/windows_site_architect_pure_owners.ps1 -Action Status
pwsh -NoProfile -File infra/local/windows_site_architect_pure_owners.ps1 -Action Install -Commit '<40-hex-GitHub-image-SHA>'
pwsh -NoProfile -File infra/local/windows_site_architect_pure_owners.ps1 -Action Update -Commit '<40-hex-new-GitHub-image-SHA>'
pwsh -NoProfile -File infra/local/windows_site_architect_pure_owners.ps1 -Action Remove
```

The three pure owners expose native `--healthcheck` commands that validate
approved local configuration/catalog and bounded TCP reachability of Temporal,
not registration of task-queue pollers or a completed Workflow. Their Compose
lifecycles use bounded `up --wait` and exact running/healthy readback. All
mutating lifecycles serialize their own Compose project with a native Windows
mutex and refuse ambiguous timeout outcomes. This does not create a cross-
principal authorization lease: no external issuer, private intent or Temporal
workflow may be presumed inactive simply because Docker is healthy.

`Install` exports the approved Acquisition and Semantic V3 routes **from their
separate native GitHub images**. It accepts the original three-route Acquisition
set or the expanded set with HTML section extraction, and exactly five Semantic
extraction routes including `semantic.entity_spans@1`. It provisions one combined
per-source-SHA, root-owned, immutable `/etc/alegria` catalog volume. Subsequent
runs check the exact catalog hash, ownership and permissions without replacing it.
The three independent workers
use the dedicated Temporal namespace and internal-only control network. The
first migration of manually launched v1 pilot workers requires the additional
explicit `-AdoptExistingOwners` switch; only those exact owner containers are
replaced, after confirming no running pilot Workflow. Repeated `Install` is
non-recreating. `Update` refuses to interrupt a running Workflow. `Remove`
preserves all Docker volumes, Temporal History and database data.

**Not authorized by this owner lifecycle:** creating SQL users/policies,
issuing one-use approvals/grants, accepting a remote MCP user login, performing
Temporal Start, or claiming more than the image-exported approved routes
as ready. Those are separate, physical acceptance gates for issue #94.

## ACQ-01: isolated synthetic Temporal smoke (no SQL roles)

The native Acquisition owner image has an **explicitly opt-in, one-shot CLI**
`--synthetic-classify-once-v1 <new-canonical-UUID>`. Unlike the offline fixture
export below, this command actually starts one generic V2 parent Workflow in
the already-running `site-architect-pilot` namespace. It uses the compiled V3
contract for **only** `acquisition.classify_source_page@1`, a fixed
`https://example.test/directory` input, zero effects and the installed native
Acquisition Child. It waits for the typed result and reads the actual parent
Temporal History, proving that the exact ValidateOnly and execution Children
completed in order. It reconstructs the typed receipt from their results and
checks it against the parent completion and the expected fixed classification.
It does not contact PostgreSQL, any crawler or an external supplier.

This is a **technical operator smoke**, not a remotely authorized user run.
It does not bypass the existing protected `site_architect_run_one` MCP route,
authorize arbitrary inputs, provision SQL principals, create grants or assert
that the real Cloudflare Access → signed ingress boundary has been accepted.
Both original owner and orchestrator must already be healthy and use the
same attested image SHA/catalog. No container needs to be restarted.

On Windows B, use the existing bounded native process helper after verifying
the image/owner with `windows_site_architect_pilot_acceptance.ps1 -Action Plan`:

```powershell
$repo = 'B:\Alegria\runtime\<exact-clean-current-main-checkout>'
. (Join-Path $repo 'infra/local/windows_site_architect_process.ps1')
$docker = 'B:\Alegria\docker\app\resources\bin\docker.exe'
$id = [guid]::NewGuid().ToString()
$workflowId = "alegria-operation-dag-v2-$id"
Write-Output "ACQ01_REQUEST_ID=$id TEMPORAL_WORKFLOW_ID=$workflowId"
$check = Invoke-BoundedSiteArchitectProcess -Executable $docker -TimeoutSeconds 75 -Arguments @(
    '--context','desktop-linux','exec','--env','ALEGRIA_ENABLE_SYNTHETIC_ACQ_ONE_V1=true',
    'alegria_site_architect_acquisition_pilot_v1',
    '/usr/local/bin/temporal_acquisition_pure','--synthetic-classify-once-v1',$id)
if ($check.timed_out -or $check.error_kind -or $check.exit_code -ne 0) {
    throw "ACQ01_NOT_VERIFIED; inspect exact Temporal Workflow $workflowId; NEVER repeat this ID"
}
$check.stdout | ConvertFrom-Json
```

The output is one bounded JSON object with `status=completed`, the fixed
operation, workflow/run identifiers, typed classification, and parent-observed
Child Workflow IDs, Run IDs and relevant event IDs. A failure or lost acknowledgement is **not** a retry permit;
look up the printed deterministic Workflow ID before any new operation.
This CLI must run inside the already-installed, internal-networked image;
it rejects the wrong namespace, endpoint, build ID and missing opt-in flag.

Real MCP user admission and arbitrary source work still require their own
explicit authorization and are **not** made ready by this smoke.

## Bounded, offline ACQ-01 acceptance fixture (not a Start)

The native Acquisition binary also accepts
`--export-pilot-classify-fixture-v1 <private-input-json|->` with
`WORKER_BUILD_ID=<exact attested source SHA>`. This is an offline,
provider-free **authoring** command. It returns a typed/sealed V6 one-node
run, exact source snapshot, per-run hashes, the distinct source/request
issuer intents, private operator intent, and canonical operator-owned
catalog bytes. It creates **no** SQL roles, approvals, grants, Temporal
Workflow, HTTP request or signed OAuth proof. It can never authorize itself.
On Windows, the operator helper sends the ACL-protected JSON through standard
input (`-`). The disposable container needs no host folder sharing or bind
mount and can be launched without a Docker Desktop file-sharing dialog.

Its strictly bounded JSON input has schema revision 1 and requires
`context_key` (`sitearch-pilot-*`), `source_page_id` (an already captured
row in isolated pilot PostgreSQL), `source_record_id`, `run_id`, `request_id`,
`authorization_event_id` (all separate canonical nonnil UUIDs), and
`expires_at_unix_seconds` (within ten minutes). Tenant is **always**
`site-architect-pilot`; source content and its `.example.test` URL are
compiled synthetic fixtures; the installed operation is exclusively
`acquisition.classify_source_page@1`; resource limits permit zero external
effects, zero provider requests and zero spend. Inputs with unknown fields,
stale expiry, alternate tenant/context or unpinned build are rejected.

The operator must still independently create the synthetic source row,
tenant ownership, separate least-privilege SQL identities, trusted catalog
and exact one-use approval/issuer records, read back the real Access subject,
and confirm server Temporal History/receipt. Do not treat the fixture's own
hashes or successful export as independent authorization evidence. Production
and real-source Start remain **NO-GO**.

## Prepare ACQ-01 from a captured page

The native Acquisition binary accepts one JSON object on stdin with
`--prepare-pilot-classify-source-v1`. Pin `WORKER_BUILD_ID` to the installed
owner image. Pass the same fields used by the offline fixture in the
`parameters` object. In `source` pass `url`, `final_url`, `content_type`,
`status_code`, `raw_html`, `raw_html_bytes` and `content_hash` (the BLAKE3 of
the exact stored UTF-8 HTML bytes). Read those fields from the tenant's
captured row. The native transform checks the snapshot and computes the
typed input and plan hashes. Its output reports
`captured_source_prepared_not_authorized_not_started` and includes the source
issuer, request issuer and private Start candidate intents.

The source issuer must independently re-read that row under its tenant-bound
SQL identity. The request issuer still requires a separate human approval of
the exact request and plan. The preparation command opens no connection and
does not write or grant anything.

## ACQ-01 Windows B: operator-prepared, seven-owner physical admission

The repeatable preparation command is separate from container lifecycle,
Cloudflare login, SQL authorization and the native Temporal Start. It runs
only on **Windows B** against previously imported GitHub-native images. `Plan`
performs no writes; `ExportFixture` writes one synthetic private JSON file
and cannot create/refresh a grant or start a Workflow.

```powershell
$sha = '<accepted-full-40-hex-GitHub-image-SHA>'
pwsh -NoProfile -File infra/local/windows_site_architect_pilot_acceptance.ps1 `
  -Action Plan -SourceSha $sha
```

The script checks that the running Acquisition container uses the exact
attested SHA **and matching image ID**, is healthy, is managed by the dedicated
owner Compose project, and has a read-only root, no capabilities/ports and an internal-only network. Existing
SQL roles or a fixture do **not** by themselves make this a `GO`. A Plan
failure does not install, remove or restart anything.

An independent operator first provisions the directory
`B:\Alegria\runtime\site-architect-pilot` with inheritance **disabled** and
read/write access only for the operator, Windows Administrators and SYSTEM;
the exporter refuses a broadly readable or inherited ACL and refuses links.
The input and output must be direct `.json` children of this folder. No
password, Access token or private HMAC key belongs in this fixture input.
After the DBA has reserved/recorded a positive, unique `raw.pages.id`,
the operator creates an input using four *different* new canonical UUIDs:

```powershell
$dir = 'B:\Alegria\runtime\site-architect-pilot' # independently ACL-protected
$input = Join-Path $dir 'acq01-input.json'
$output = Join-Path $dir 'acq01-offline.json'
$reservedPageId = [int64](Read-Host 'DBA-reserved positive raw.pages.id')
$parameters = [ordered]@{
  schema_revision = 1
  context_key = 'sitearch-pilot-acq-01'
  source_page_id = $reservedPageId
  source_record_id = [guid]::NewGuid().ToString()
  run_id = [guid]::NewGuid().ToString()
  request_id = [guid]::NewGuid().ToString()
  authorization_event_id = [guid]::NewGuid().ToString()
  expires_at_unix_seconds = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds() + 300
}
$parameters | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $input -NoNewline
pwsh -NoProfile -File infra/local/windows_site_architect_pilot_acceptance.ps1 `
  -Action ExportFixture -SourceSha $sha -InputPath $input -OutputPath $output
```

The native Acquisition binary runs once with `--network none`, `--pull never`, read-only
filesystem and no extra capabilities. Every Docker call uses the exact
`desktop-linux` context and the bounded native-process helper. Fixture export
has a 30-second deadline and a unique container name for manual readback. If
Docker times out, its external effect is **unknown**: inspect that exact name
and Docker Engine before any new attempt; the script never retries, deletes or
claims success automatically. The output contains separate source
and request issuer intents, a native canonical operator catalog, and a
*private candidate Start intent*. All are **unsigned, unapproved and
unstarted**. Repeating the identical command for the same output is a
no-op; different contents at the same path are refused. The example expires
in **five minutes** (the native upper bound is ten minutes). If that expiry
has elapsed, create a **new** set of identifiers and filename; never
reuse an expired authorization or overwrite an existing private intent.

### Independent DBA provisioning (manual, never triggered by the fixture)

The DBA reviews the isolated pilot database and applied native admission
migrations first, then executes exactly the checked-in
`infra/site_architect/pilot_seven_principals.sql` under a **separate DBA
superuser LOGIN**, in one transaction, from a controlled PostgreSQL client:

```sh
psql -X -v ON_ERROR_STOP=1 -1 -d alegria \
  -f infra/site_architect/pilot_seven_principals.sql
```

This repeatable SQL template checks its database/migrations, creates **seven
distinct roles as `NOLOGIN`, with `PASSWORD NULL`**, binds them immutably
to `site-architect-pilot`, grants only role-specific permissions, and
checks for inherited/membership/cross-authority privileges. It does not
provision credentials. The DBA must separately enable each LOGIN using a
different secret or independent client certificate, securely distributing
only its own credential to each owner. Privileges must be re-audited after
the LOGIN setup. Never put seven DSNs into one process, script, fixture,
environment file, container or shared secret volume.

Repeated execution recognizes only the original DB role **OIDs** recorded
in the DBA-owned `pipeline.site_architect_pilot_role_provision_v1` marker.
An existing same-name role without this marker, a dropped/recreated role,
or a role with unexpected table, column-level or authorization-function
rights causes a hard failure and transaction rollback. The template never
silently adopts an earlier role or strips suspicious ACLs. A DBA must
investigate any collision and explicitly drain/reconcile it outside this
bootstrap; preserving an unsafe role is **NO-GO**.

| SQL LOGIN | Allowed authority | May **not** do |
| --- | --- | --- |
| `sa_pilot_business` | Insert exact DBA-bound business run | Approve request or attest source |
| `sa_pilot_source` | Select `raw.pages`, attest independently checked source and revoke its own attestation | Change raw HTML or issue request grant |
| `sa_pilot_approver` | Insert independently authenticated human approval | Issue grant or reserve Start |
| `sa_pilot_request_issuer` | Read approval, issue one-use grant | Access raw source, approve or Start |
| `sa_pilot_operator` | Reserve/mark unknown/confirm exact one-use Start | Issue grant or human approval |
| `sa_pilot_reader` | Select approved business run and source attestation | Reserve or issue any authority |
| `sa_pilot_status` | Select grant state only | Reserve, mark unknown, confirm or edit grant |

Separately, the DBA establishes `kb.visa_contexts` and the immutable
`pipeline.tenant_context_ownership` binding for a unique synthetic
`sitearch-pilot-*` key. The DBA reserves the raw page ID and, after checking
the approved synthetic `.example.test` URL, compiled HTML, raw byte count,
BLAKE3 digest and tenant, inserts an **actual** tenant-scoped `raw.pages`
row. The output's `source_snapshot` supplies expected *data bytes* for
comparison; it is **never** source authority by itself. A different SQL
LOGIN (`sa_pilot_source`) must read this existing row through tenant RLS,
re-derive the exact typed payload and issue the native attestation with
`--issue-source-v1`; forged/missing/foreign-tenant raw pages must fail.

The DBA must independently review the live Cloudflare Access application,
its preserved policies and actual authenticated subject, then explicitly
install one principal policy for `sa_pilot_approver` and a separate Start
principal policy for `sa_pilot_operator`, each pinned to tenant, context,
verified principal, immutable policy ID and zero-provider limits. The
principal is **not** inferred from an arbitrary JSON `principal_id` or
an unsigned fixture. A human approver, authenticated to the *approver*
SQL LOGIN and verified Access subject, records a specific one-use approval.

#### Isolated Access-bound pure-step approval (opt-in; no live cutover)

`one_step_access_approver` is a **separate binary/image** with no Start,
provider client, grant issuer or business-root INSERT. Its entrypoint is
`--approve-access-proof-v1 /absolute/0600/signed-approval.json` and requires
`ALEGRIA_ENABLE_ONE_STEP_ACCESS_APPROVER_V1=true`. A previously authenticated
Cloudflare Access Worker signs a canonical, 30-second proof with the independent
`site_architect.approve_pure` HMAC scope, including the exact installed operation,
raw input bytes (SHA-256), nonce, request UUID and verified Access subject.
`site_architect.preview_pure` and `site_architect.run_one` proofs cannot be
replayed here. The proof file is an operator-controlled, private handoff; the
binary does **not** accept arbitrary network requests or unauthenticated JSON.

Provision each environment independently (separate container/credentials):

| Approver setting | Role |
| --- | --- |
| `ONE_STEP_ACCESS_APPROVER_DATABASE_URL_FILE` | Private 0600 DSN file containing *only* `sa_pilot_approver` LOGIN |
| `ONE_STEP_ACCESS_APPROVER_TRUSTED_CATALOG_FILE` | Private exact installed owner catalog, never user-supplied |
| `ONE_STEP_ACCESS_APPROVER_SIGNING_KEY_FILE` | Private 0600 HMAC key matching the verified Access signer |
| `ONE_STEP_ACCESS_APPROVER_ISSUER`, `..._AUDIENCE`, `..._SUBJECT` | Verified and independently pinned Access identity |
| `ONE_STEP_ACCESS_APPROVER_TENANT_ID`, `..._CONTEXT_KEY` | DBA-provisioned tenant/context |
| `ONE_STEP_ACCESS_APPROVER_PRINCIPAL_ID`, `..._POLICY_ID` | DBA principal and policy; principal must equal verified Access subject |
| `ONE_STEP_ACCESS_APPROVER_CURRENCY_CODE` | Three uppercase letters, matching the DBA policy ceiling |

The role must have approval INSERT but no SELECT on the DBA policy or business
root, and no mutations outside approvals. SQL SECURITY DEFINER guards check
the separately minted business root, DBA ACL, exact plan hash, zero-effect
budget and expiration. A successful response is `approved_not_granted` with
an `authorization_event_id`; it is **not** owner ValidateOnly, a one-use grant,
Temporal Start or a typed EX-02 result. Run this immediately after the separate
business-root issuer and before the *different* request-grant issuer, within
the 30-second proof and the live SQL root/approval TTL. The operator must
reserve and start once; only exact Temporal History plus durable SQL result
can confirm execution. Do not mount the three SQL DSNs into one process or
compose a self-authorizing chain.
If the SQL COMMIT acknowledgment is lost, the report is
`approval_outcome_unknown`, never `approval_refused`: reconcile the exact
request through an independent authorized SQL read before attempting any
further issuance. Unique `request_id` prevents replay from approving twice.

The public MCP does not expose approval or automatically orchestrate
business-root → approval → grant → Start. The **source-only**
`site_architect_execute_one({request_id,operation,input})` path signs a
distinct Access-bound 30-second execution proof and forwards the exact
selected pure JSON to native `POST /v1/one-step/execute`. The independently
configured operator compiles it from the installed catalog in memory and
requires the already-issued SQL business root and matching one-use grant.
Its source bytes are canonicalized in the Worker for stable hashing, but
an input mismatch, wrong subject, missing grant or duplicate UUID cannot
create authority. The proof cannot be replayed as approval, preview or the
legacy Start proof. This new path is opt-in and **not deployed**. A further
isolated end-to-end acceptance and authorized Cloudflare deployment are
required before claiming self-service execution; typed EX-02 output requires
an independently verified owner receipt, not just Temporal Start History.

Only then may the **different** request-issuer binary use
`--issue-request-v1` with its own DSN-file and exact GitHub-derived trusted
catalog. The expected initial grant state is `unclaimed`, not running.

Finally, an independently credentialed read-only status principal checks
the grant and a separately keyed signed ingress verifies the actual Access
subject. Only the dedicated `sa_pilot_operator` can atomically reserve the
single request against the pinned run/plan/hash and native V2 queue. The
durable row's `reserved_by` must be the operator SQL LOGIN; it enters
`start_outcome_unknown` until independently checked native Temporal History
and governance evidence permit a confirmation. The grant itself must pin
zero effect dispatches, zero provider requests and zero charge. A replay
must not reserve or Start a second Workflow.
**No operator Start is performed by these bootstrap scripts.** A later,
explicit live acceptance must check native parent/Acquisition Child Temporal
Histories, the durable PostgreSQL receipt, one-use replay refusal, and
unknown-outcome behavior. Readiness from transport health, image import,
offline fixture export or SQL role existence alone is always **NO-GO**.

### Search candidate freshness

Dense, BM25 and hybrid searches return the same typed `knowledge.source_search_candidates` artifact. `evidence.sources.review_search` independently reads exact sections and the latest two distinct snapshot observations on the PostgreSQL owner at one statement time. Current/latest requires a unique newest observed snapshot with current policy; historical mode explicitly permits superseded/stale/unassessed material, never withdrawn/future/missing or changed text. Excluded hits remain diagnostic, not evidence. The review does not certify vector scores, complete index coverage or refill excluded candidates. A search followed by review is a normal typed Temporal DAG, not a new workflow or direct Qdrant-to-PG call.

Native `knowledge.source_vectors.discover` accepts one confirmed query target and selected positive/negative pairs from confirmed source-prepared document references in the same model, dimension and scope. Uses Qdrant universal Query API Discover (not legacy Discover endpoint), excludes examples by logical source identity, groups and scope-filters the remaining candidates, preserves signed native scores under a distinct score kind, and emits the same candidate schema for PostgreSQL freshness review. No new provider send. The complete request digest includes selected examples; the target text alone is not the discovery identity. Per-request bounds are 8 pairs, 16 references and 32 candidates. Inputs are currently authored references; independently produced composite input preparation and full physical acceptance remain open.

Native `knowledge.source_vectors.analyze` performs a full similarity matrix on explicitly selected confirmed source-prepared document references (2–32 sections per request), not a random corpus sample. Qdrant Search Matrix is constrained by exact IDs and scope, and every directed pair must be present. Compare scores with exact stored vectors; reject missing, foreign, inconsistent or duplicate pairs. Reuse the same deterministic complete-link grouping algorithm as peer analysis. Return all unordered pairs, exact text-hash equality, same-source versus distinct-source identity, threshold and groups. This is advisory similarity analysis, not a finding of plagiarism, factual contradiction or SEO cannibalization; page/query/intent and Search Console evidence remain necessary for SEO conclusions. No provider send or new storage. Larger corpus analysis needs explicit typed batches and cross-batch coverage, not silent truncation.

The knowledge-history graph producer uses `postgres.graph.knowledge_history.prepare` in the installed topic policy. Its output is a typed historical corpus, not present-day fact eligibility or a grant to read other topics.

### Native graph operation invocation

ChatGPT is the planner and initiator through the single MCP interface. Temporal executes the chosen single operation or typed DAG; no database determines the sequence. `graph.knowledge_history.prepare@1`, `graph.projection.materialize@1` and `graph.neighborhood.read@1` are independently addressable contracts. Materialization accepts a previously receipted whole snapshot or the compatible produced snapshot; neighborhood accepts an already materialized, exact receipted revision or a produced revision and an authored bounded selection. An example combining all three proves typed dataflow, not a mandatory product workflow. Reuse does not require rerunning the producer, but does require scope, receipt, physical revision and applicable freshness checks. Historical identity alone is not evidence that a revision is current. No direct subject-data call between owners, no new orchestration service, no per-step user grant.

The native graph owner currently accepts topic knowledge history only. Before installed acceptance, prove independent and composed execution against real PostgreSQL, Neo4j and Temporal; verify exact History, receipt, repeated materialization, cross-scope and stale/fabricated-artifact rejection. The owner-side ValidateOnly tests prove shape and binding modes, not execution or authority. Release packaging, installed catalog discovery and MCP operation invocation must also be verified. A source build or fixture result is not installed readiness.

### Graph release activation

The existing main-only release packages the independent `graph` image and exports its native V3 contracts into the same signed catalog, with the same exact source SHA. The Windows importer validates all fifteen image identities; it does not start workflows. The release Compose profile `graph` joins only the existing Temporal/PostgreSQL network and an operator-provisioned internal Neo4j network (`SITE_ARCHITECT_GRAPH_DATA_NETWORK`). There is no new egress, orchestrator, public port or database. Keep `graph.env` in the protected operator configuration directory, never in Git: `GRAPH_OWNER_DATABASE_URL` (only graph admission functions), `GRAPH_HISTORY_DATABASE_URL` (separate existing History writer), `NEO4J_URI`, `NEO4J_USER`, `NEO4J_PASSWORD`. Apply canonical migrations and verify separate tenant-bound roles before activation. Exact-version graph capability/schema checks and the signed catalog are required at worker startup. Packaging and Compose resolution do not establish installed operation readiness.

`graph.pagerank.analyze@1` is a native independently addressable graph
operation with exact `graph.revision` and `graph.pagerank_selection` ports.
Use a one-node typed recipe for independent execution or a compatible
Produced revision from the materializer. The graph login needs EXECUTE on
`pipeline.authorize_graph_pagerank_v1(uuid,text,bytea,text,bytea,bytea)`
in addition to the two existing graph admission functions. The private
selected-revision helper is not granted to runtime roles. The same installed
policy checks the exact `neo4j.graph.pagerank.analyze` effect; no per-call
approval is introduced. Physical execution and catalog acceptance remain open.

`graph.communities.analyze@1` uses the same graph revision and selected-revision
admission. It accepts a typed choice of WCC, Louvain, or Leiden (explicit seed),
relation types and evidence selection, and returns a complete canonical partition,
including isolated nodes. No raw Cypher or GDS internal ID is a caller parameter.
The graph login requires EXECUTE on
`pipeline.authorize_graph_communities_v1(uuid,text,bytea,text,bytea,bytea)`;
its History login must not have that authority. Installed topic policy must include
`neo4j.graph.communities.analyze`. Both G03 and G04 use the same verified temporary
projection lifecycle. No result is represented as complete if the typed transport
budget is exceeded. Physical acceptance and production sizing remain open.

`graph.similarity.analyze@1` accepts the same exact graph revision and a typed
selection of Jaccard, Overlap or Cosine, outgoing relationship types, evidence,
minimum degree, cutoff and native top-K/top-N. Results are ordered directed pairs,
not an exhaustive matrix or semantic document similarity. The graph login needs
EXECUTE on `pipeline.authorize_graph_similarity_v1(uuid,text,bytea,text,bytea,bytea)`;
its History login must not have it. Installed topic policy must permit the
`neo4j.graph.similarity.analyze` effect. No new queue or caller approval.

`graph.impact.analyze@1` uses the same revision port and an explicit changed
business identity plus hop/node/edge bounds. It follows all incoming dependency
kinds, returns confirmed and possible shortest paths separately, and includes
the exact evidence snapshot whose edge ordinals explain every path. A bounded
result is never asserted complete when the dependency closure crosses a boundary.
This describes the exact revision and corpus, not current site-wide impact.
The graph login requires EXECUTE on
`pipeline.authorize_graph_impact_v1(uuid,text,bytea,text,bytea,bytea)` and the
installed topic policy must permit `neo4j.graph.impact.analyze`. No new user grant.

G07 structural evidence is implemented at the graph contract/adapter layer,
not yet declared in the installed operation catalog. Reuse the existing
planning.links.recommend operation for editorial plans; do not treat graph
evidence as a confirmed link or publishable recommendation. Before exposing
G07, provide a receipted authoritative SiteRevision with actual links and
exact eligible page revision identities. Separately prove G02-produced
snapshot consumption in G06, rather than only its revision-based
convenience route.

`graph.page_inventory.prepare@1` extends the existing PostgreSQL graph
source and immutable receipt, with a separate TopicPageInventory corpus.
It reads all planning/CMS pages in the owned topic, current revision
identity, query-group and blueprint identities, navigation hierarchy, and
in-topic planned links. Planned links and blueprint assignments remain
candidate evidence. No current-public-link claim or whole-site claim is
made. The same materializer accepts either exact producer by corpus and
History; no new queue or storage is introduced. The schema reader needs
EXECUTE on `pipeline.prepare_page_inventory_graph_v1(uuid,text,bytea,bytea,text)`
and the installed topic policy must include `postgres.graph.page_inventory.prepare`.
Physical verification, actual rendered links and cross-topic site assembly
remain open.

G06 final contract (unreleased stage 4): `graph.impact.analyze@1` consumes
`snapshot:graph.snapshot@1` (G02 output) and `selection:graph.impact_selection@1`.
A Produced snapshot is tied to `graph.neighborhood.read@1` by actual
Temporal History and exact SQL admission; no second graph traversal.
A saved External snapshot is independently compared with the immutable
physical neighborhood before returning the same evidence and completeness.
This supersedes the earlier revision-based convenience contract, not the
native traversal helper. No extra operation or owner is introduced.

G07 is now `graph.links.discover@1`, using the native graph owner and
existing selected-revision admission, with a saved or produced revision and
explicit eligible page revisions. TopicPageInventory is supported without
claiming full-site coverage. It returns shared confirmed neighbors and
excludes observed actual and planned links by page identity; the result
explicitly states `link_absence_verified: false`. Editorial approval and
planning persistence remain with L03, not the graph owner. Install only
`pipeline.authorize_graph_links_v1(uuid,text,bytea,text,bytea,bytea)` for the
graph principal and `neo4j.graph.links.discover` in the relevant policy.

The graph executable also exposes explicit operator bootstrap
`--install-schema` using the existing canonical Neo4j constraint installer
and exact capability check. Normal worker startup still verifies rather
than creates constraints. The PG/Temporal CI fixture runs the independently
built and source-authenticated graph binary against disposable Neo4j,
without linking a graph driver into the PG harness. The fixture exercises
saved projection/read/impact and a four-operation composition with actual
History replay. This is CI acceptance, not proof of installed readiness.

### Site plan commit under installed policy (stage 5 cutover)

`planning.site_plan.commit@1` uses its existing typed `changes` port, the
existing restricted planning writer and the same atomic canonical transaction.
The compiled owner declares LocalPolicyV1. The input may be External or a
Produced result with the independently attested Temporal History proof; the
existing technical History login records proof for the actual port. No
one-step plan grant, manual topic scope provisioning or second writer.

Apply `20261210_0009_site_plan_installed_policy.sql` before starting the new
worker. The old prepare function is replaced (its six result columns are the
receipt fields; legacy grant hashes are removed). Re-establish EXECUTE on
`pipeline.prepare_site_plan_commit_v1(uuid,text,text,text,bytea,bytea,text)`
for the existing restricted planning writer only; retain its existing finish
and snapshot capabilities and restricted table grants. The installed policy
must allow `postgres.site_plan.commit`. The technical History role needs its
existing Produced-input recording function, not planning table grants. Stop
old in-flight plan commits before applying the cutover. Historical receipts
remain unchanged and do not provide authorization for a new effect.

The first nonempty plan for an owned registered topic and declared locale
creates the exact scope inside the page/link/navigation transaction. Read
never provisions. Failure or stale snapshot leaves no partial initial scope.
Independent readback returns the same projection. New CI acceptance must prove
this behavior, including the actual signed native MCP first-write scenario.


### Authored site structure

`planning.site_plan.author@1` accepts the current planning snapshot and typed edits. It can be composed after `planning.site_plan.read@1` using an independently History-attested Produced input. Its output is the same `planning.site_changes@1` accepted by the canonical atomic writer; it creates no separate store or runtime. Use human-assigned keys for new pages, independent of URLs. For existing pages use either their observed identity or a typed URL reference, for example `{"kind":"url","path":"/guides/"}`. URL references resolve only against the exact input snapshot (trailing slash aliases are equivalent); unknown paths fail rather than creating a page. Parent and link references follow the same rule. New pages in the same edit set continue to use their authored keys. Edits can create, move, or retire unpublished plan pages and add or remove optional planned links. The owner derives scope-bound identifiers, slug and hierarchy depth, preserves untouched entries, and delegates to the existing reconciliation policy. No demand data or external provider is required. Published and editorially protected pages are not rewritten; actual publication and redirect management are separate acceptance requirements. New operation acceptance requires exact-head CI and native History-backed execution, not just declaration in the catalog.


### Site-wide planning inventory

`planning.site_inventory.read@1` is an independent current observation by the registered site key, with optional exact topic, market and locale filters. It returns a keyset page (up to 50 records) of actual canonical page identities, URLs, parents, hierarchy depth, menu group, planning lifecycle and observed CMS publication fields. Each call observes current state; pagination is not a frozen export. An empty registered site returns an empty inventory, while an unauthorized or unregistered site is denied. Exact per-topic snapshots and planned links remain available through `planning.site_plan.read@1`; this operation does not observe public delivery. Apply migration `20261210_0010_site_inventory.sql`, grant EXECUTE on `pipeline.read_site_inventory_v1(uuid,text,bytea,bytea,text)` only to the existing function-only reader and include `postgres.site_inventory.read` in the installed site/workspace policy. No data table, new service or per-topic grant.


### Site URL namespace

For native topic-based site planning, the existing atomic commit reserves paths across every topic, market and locale of a single site, including deprecated rows. A trailing slash is not a distinct path. Different registered sites remain separate namespaces; a future published domain mapping must enforce its own unique host ownership. The existing locked prepare transaction rejects a conflicting path before the staged receipt with typed `UrlConflict`, not a retry or scope grant. Apply `20261210_0011_site_url_namespace.sql` after the installed-policy prepare migration; the same function signature and EXECUTE rights are retained. The change does not rewrite published URLs, release deprecated paths, or claim a deployed redirect. This is the native planning write fence, not a general constraint on administrative SQL or historical non-native writes.


### Desired public route changes (planning only)

`planning.page_route.read@1` reads the exact current published page address and content revision plus its latest desired route revision. `planning.page_route.commit@1` records Move, Retire, or Keep (cancel pending changes), with exact expected public path, published content revision and route revision. Move reserves an unoccupied destination and describes a permanent redirect to the same stable page; Retire describes removal with Gone; Keep releases an unapplied destination. No redirect chain is authored between pages. Stale revision and occupied destination are rejected as RevisionConflict. New destinations use the same authored URL rules as new plan pages, including Unicode; percent-encoded segments, whitespace, controls, dot segments and opaque technical slugs are rejected. Historical observed addresses are not normalized by this change. The old address and content remain untouched; neither receipt is proof of external delivery. Only currently published, consistent CMS revisions in registered sites are eligible. Native planning and route writes share the canonical table locks and pending path reservation. Apply `20261210_0012_page_route_plan.sql`; grant only EXECUTE on its commit function to the existing function-only writer and read function to the existing function-only reader, and include the corresponding postgres.page_route effects in installed policy. The immutable route revision table is canonical desired state, not a second CMS. Stage 8 must consume the exact route revision in the Astro/Cloudflare release, validate the route map, deploy and independently verify it before changing observed publication state. No claim of live redirect or retirement at stage 5.


### Authored CMS (stage 6, source in development)

Use the existing native MCP `execute` / `get_run` with these operation IDs. A new session can list registered sites and inspect their inventory, or open a known current page path directly. No knowledge of SQL keys, workflow IDs (other than the returned execution locator), or SEO tasks is required. Example single-operation inputs below use the authenticated workspace tenant and an existing site.

- `cms.content.read@1`: `{"page":{"tenant_id":"tenant","site_key":"example","url_path":"/contact/"},"revision_id":null}`. Returns canonical page key and path, selected content, latest authored revision, observed public revision and review sequence. A page key can be used instead of the URL; an unknown or ambiguous URL is denied. Exact historical content is read by revision ID. Trailing slash aliases are equivalent, not redirects.
- `cms.content.commit@1`: take the returned canonical `page`, supply its `latest_authored_revision_id` as `expected_revision_id` (null only for a new empty page), a reason, and full typed content. For example `{"title":"Contact","meta_description":null,"blocks":[{"key":"intro","body":{"kind":"text","runs":[{"kind":"text","text":"Contact us"}]}}]}`. The owner assigns revision identity and verifies dependencies. No manual digest, brief or provider call. The revision is immutable; this does not change public delivery.
- `cms.content.history@1`: pass canonical page, `before_number:null` and `limit:20`; use the returned cursor to continue. Read exact content only when needed.
- `cms.content.review@1`: pass canonical page, exact latest revision ID, observed `expected_review_number`, action (request/approve/block/reopen), and reason. Use the returned review sequence for the next action. Review uses a distinct installed effect permission and does not authorize public delivery.

All four use the existing function-only PG owner and installed workspace policy. Apply `20261210_0013_authored_cms_revisions.sql`, grant EXECUTE only on corresponding functions to existing restricted roles; provision in the final installation stage. Known source gaps: old-format content adoption, media resolution, native acceptance. No claim of installed/live readiness. Do not retry an uncertain effect with a fresh request ID; observe the original request through `get_run`.

For a compact edit use the same `cms.content.commit@1` with `edits` instead of `content`, e.g. `{"page":{"tenant_id":"tenant","site_key":"example","page_key":"contact"},"expected_revision_id":"observed-revision","reason":"Update title","edits":[{"kind":"set_title","title":"Contact us"}]}`. Actions: set_title, set_description, replace_block, insert_block, remove_block, move_block. Replacement supplies the complete changed block with its evidence, not the complete page; insert/move use an existing anchor or null for first position. Up to 64 ordered changes. The typed owner reconstructs the exact base under the same transaction/page lock and calls the existing canonical snapshot write; stale bases fail, no second writable content representation. Grant only the revised eight-argument commit function to the existing writer.

Read exact changes between two authored revisions with `cms.content.compare@1` (canonical page, from_revision_id, to_revision_id). It reports changed metadata and changed/added/removed/position-shifted blocks using stable keys; no duplicate full body. Positions are zero-based and shifts do not necessarily imply an explicit move. Use `cms.content.review_history@1` (canonical page, revision_id, before_number, limit) for immutable editorial decisions, including after a new working revision is created. Both use the same existing restricted reader; provision their function-only grants and effects alongside the other CMS operations. Neither read changes content or confers release permission.

`cms.content.approved@1` selects only the exact latest authored revision while its last immutable review decision is approval. It returns the saved revision, exact decision and current verified-knowledge findings (current, held, superseded or revoked), plus exact source fragment observations. `knowledge_current` describes only knowledge eligibility; it does not certify source reproduction rights, media, content quality, human public-release permission or public delivery. Blocked/reopened/older revisions are denied. No release artifact is created. Provision the existing reader's EXECUTE on `pipeline.select_cms_authored_approved_v1(uuid,text,bytea,bytea,text)` and the installed effect `postgres.cms.content.approved`.

Existing legacy CMS revisions can now be read through the same `cms.content.read@1`: the legacy variant exposes the stored title, description, status and Markdown when present. To deliberately adopt the current legacy CMS revision, use full typed `cms.content.commit@1` with its exact `current_legacy_revision_id` as expected_revision_id. The first authored revision records the legacy base and preserves all old rows and public pointer; no automatic conversion or inherited approval. Legacy draft-only pages without a canonical revision and full legacy structured-payload reconstruction remain unsupported. Media bytes belong to the existing publication_runtime owner; CMS must not open its private files directly. Stage 7 must expose verified media identity through the existing typed Temporal boundary before CMS can accept media references. Until then media writes are explicitly denied.

CMS operations advertise their own `cms.content.failure@1` descriptor. Invalid authored structure retains the typed issue code and zero-based block index (or document-level location) in the existing Temporal failure message, including errors found when materializing an edit against its stored base. It is not retried. Shared storage failure classifications retain their retry policy; no additional diagnostic service or operation is required.

The existing native `get_run` readback includes `failure_observations` for failed parent executions: exact failed child operation, instance, phase, History event ID and a bounded owner-authored diagnostic (code and optional zero-based item index), or null when the owner has not supplied a safe diagnostic. No raw provider error, input DTO or stack trace is exported. CMS structural codes identify the invalid block index or null for a document-level error. Failure observation does not attest that an external effect did or did not occur; reconcile uncertain effects before retrying.

#### Stage 6 batches, comparison and review

Apply `20261219_0004_authored_batches.sql` after site planning. Grant
EXECUTE on the first three functions below to the restricted schema writer
and on the last three to the restricted reader,
then re-export the PostgreSQL and SEO Steps catalogs. Existing v1 function
grants stay in place. Grant each effect only to its intended principals.

| Function in pipeline | Installed effect |
|---|---|
| `commit_cms_content_v2(uuid,text,bytea,bytea,text,text,jsonb)` | `postgres.cms.content.commit_v2` |
| `request_cms_review_v1(uuid,text,bytea,bytea,text,text)` | `postgres.cms.content.request_review` |
| `review_cms_content_v2(uuid,text,bytea,bytea,text,text)` | `postgres.cms.content.review_v2` |
| `list_cms_content_history_v2(uuid,text,bytea,bytea,text)` | `postgres.cms.content.history` |
| `list_cms_content_review_history_v2(uuid,text,bytea,bytea,text)` | `postgres.cms.content.review_history` |
| `compare_saved_content_v1(uuid,text,bytea,bytea,text)` | `postgres.cms.content.compare_saved` |

1. Read page identities with `planning.site_inventory.read@2`. Resolve the
   current working revision with `cms.content.read@1` before editing. The
   public pointer can differ. Check content against C01 as appropriate.
2. Send `cms.content.commit@2` with tenant_id, site_key, batch_id and 1–25
   distinct pages per call. Each item contains a v1 full or patch request
   in `change` and an editorial `context`. Include locale, manual, brief,
   required_answers, constraints, unique_fields and template_exceptions.
   For a translation, pin original.page_key and original.revision_id.
   The owner validates scope, media and evidence before committing.
3. Keep the same batch ID across chunks. A repeat of the same item returns
   its recorded outcome. Reusing the ID with a changed item for that page
   fails. Use a new batch ID after resolving conflicts. An automated change
   skips manual, v1 and legacy revisions at the expected base. Only use
   `manual=true` for an explicit human edit. Stale versions return a conflict
   per page. Invalid input, scope or evidence aborts the submitted chunk.
   A selective restore is a replace_block edit from a historical snapshot
   against the current base. It creates a new draft.
4. Both v1 history operations keep their original response. In
   `cms.content.history@2`, read the same page under `history` and look up
   batch metadata in `origins[revision_id]`. For saved pages, send
   `cms.content.compare_saved@1` with `tenant_id`, `site_key` and two
   references `from` and `to`, each containing `page_key` and `revision_id`.
   Both snapshots stay inside the PostgreSQL owner. Only the diff crosses MCP.
   For inline comparisons use `cms.content.compare@2` with two snapshots.
   Each contains `revision` (the receipt), `history` (the matching entry)
   and optionally `origin`. Both paths use the same pure comparator.
5. Submit the latest draft through `cms.content.request_review@1` with
   page, revision_id, reason, comments and assessment_refs. Recover the
   event from `cms.content.review_history@2` under `history.entries`. Find
   the comments in `contexts[dispatch_key]`. The dispatch key is the
   `previous_event` for `cms.content.review@2`. Supply page, revision_id,
   expected_review_number, reason and approve, block or reopen as action.
   The installed effect determines the role, and the run binds the actor.
   Legacy review cannot bypass the split permissions on batch revisions.
   Each edit requires a fresh review. Publishing has separate authorization.

### Stage 7 — authored site design revisions

The existing PostgreSQL owner exposes `design.site_spec.commit`, `design.site_spec.read`, and `design.site_spec.history` @1 through native MCP/Temporal. Commit supplies a registered site identity, exact expected revision (0 for the first), reason and typed design snapshot. Read selects latest authored or exact historical revision; history returns bounded metadata only. The site identity is reused, revisions are immutable, and no public release pointer changes. Design validation checks the full authored token/component contract; private font assets are denied pending independently admitted media rights. Actual Astro rendering remains separate. The installed policy requires the three corresponding postgres effects and existing restricted reader/writer function grants; the disposable CI fixture is not production installation.

Independent `design.site_spec.validate@2` accepts the exact `SiteDesignV2` object used as the commit's `design` field. Both call the same structural validator. A structured needs_revision result reports the first invalid field and issue code. It does not claim installed media rights or actual rendered accessibility. The previous narrow validation contract @1 is retired, not a second design model.

### Stage 7 — template assignment and preview

Install through `20261219_0007_design_assignments.sql` and refresh the
PostgreSQL knowledge-schema catalogue. Grant execution separately on the
two pipeline functions. Keep the internal basis and projection functions
private. Enable only the corresponding effects for the workspace.

| Login | Function | Installed effect |
| --- | --- | --- |
| Reader | `resolve_site_design_v1(uuid,text,bytea,bytea,text)` | `postgres.design.site_spec.resolve` |
| Writer | `commit_site_design_v2(uuid,text,bytea,bytea,text,text,jsonb)` | `postgres.design.site_spec.commit_v2` |

1. Read the site plan and design revision. Validate the complete design
   with `design.site_spec.validate@2`. Supply the site scope, expected design
   revision, current plan revision, reason, design, `set` and `remove`.
   Each set entry has a target and a named template. Remove takes targets.
   A shared edit keeps omitted assignments. To preserve a local component
   override, keep its template in the design. Removing a referenced template
   requires an explicit reassignment or removal.
2. Use `design.site_spec.resolve@1` with that patch as `preview`, the same
   scope, base `revision`, `plan_revision`, increasing `widths_px` (1–4 values
   from 240 to 7680), offset and limit (1–50). Revision zero previews the first
   design. Optionally select one plan page key with `page` and offset zero.
   Each screen reports a grid and a change flag for the resolved style,
   including referenced tokens. The flag measures design dependencies even
   if a page currently has no blocks of the affected kind.
3. Execute `design.site_spec.commit@2` with the previewed patch. Either a
   stale design or a stale plan causes a revision conflict. The immutable
   history and `design.site_spec.read@1` still serve the original DTOs.
   Read the new revision through `resolve` without `preview` or `plan_revision`
   to recover its pinned plan. For older unbound designs specify a plan.
   The v1 writer declines edits that would discard assignments.

A page rule (`by: page`, `key`) wins over the nearest branch rule
(`by: branch`, `root`, including the root itself), then locale, page kind
and finally the site default. Each selector can occur once per patch.
Up to 256 assignments can be active. Astro selects the template from the
same pinned plan even for a partial build. Rebind the design to a new
plan before including pages added later. Editing design never creates a
CMS revision, grants publication rights or changes a public pointer.

### Stage 7 — site media catalogue

`media.library.commit`, `media.library.read`, and `media.library.list` @1 use the existing restricted PostgreSQL owner and native MCP/Temporal. Commit supplies site, asset key, expected revision, title/source/reason, rights statement and confirmed materialization references (run ID and dispatch key). The restricted function resolves original and each optional raster variant exclusively from the existing immutable publication owner attempt/result ledger in the exact site/tenant. Rust checks the typed manifest identity and complete receipt before committing the transaction. No arbitrary path or caller manifest, no second byte store. Read selects exact/current; list selects current by key/title substring or paginated history. Rights are authored claims, not legal certification or release authorization. No automatic transform or CMS admission is claimed. Installed policy uses the three postgres.media.library effects and existing function-only reader/writer roles. Physical owner integration remains an acceptance obligation.

### Stage 7 — versioned media rights and placements

Apply `20261219_0008_media_versions.sql` after the design migration. Rebuild
the PostgreSQL and publication owners and install their matching trusted
catalogue and DTOs together. Grant only the operations needed by each role
and its installed start policy.

| Owner | Function in `pipeline` | Allowed effect |
| --- | --- | --- |
| Writer | `commit_media_library_v2(uuid,text,bytea,bytea,text,text)` | `postgres.media.library.commit_v2` |
| Reader | `list_media_library_v2(uuid,text,bytea,bytea,text)` | `postgres.media.library.list_v2` |
| Reader | `read_media_usage_v2(uuid,text,bytea,bytea,text)` | `postgres.media.library.usage_v2` |
| Publication | Existing exact begin and confirm functions | `publication.media.rendition_v2` |

Keep the private SQL helpers ungranted. The legacy `publication.media.rendition`
permission still authorizes the original physical-file operation. Omit
that permission from roles restricted to licensed catalogue transforms.
Existing v1 records have no purpose or locale and default to no derivative
permission. A v2 registration can add these fields to a new revision.

1. Inspect and materialize an authorized source with the existing site-scoped
   v2 operations. Take the manifest and `dispatch_references.one_step` from
   observed history. Submit `media.library.commit@2` with `draft` (the v1
   document including source, rights, expected revision and original reference),
   the exact `inspection`, `purpose`, optional `locale` and `allow_derivatives`.
   Keep the returned version reference. Read the immutable record through
   `media.library.read@1`. Rights are owner declarations. Unknown and restricted
   files remain private. License expiry is exclusive, in UTC seconds.
2. For each desired bound, pass `asset_key`, `asset_revision` and `transform`
   to `media.asset.rendition@2`. The latter contains the registered site and
   original manifest, maximum width and height, and JPEG quality or lossless
   WebP. The worker checks current rights and permission on each new dispatch.
   The 64-entry process cache verifies original and variant bytes again on a hit.
   A cold worker can encode again and reuse the verified content-addressed file.
   Register variant references together in the next revision of that asset.
3. Filter current records with `media.library.list@2` by purpose, locale,
   original format or hash, rights, named variant or `has_variants`. Follow
   `next` as `after` with the same filters, up to 50 records per call.
   Licensing status and byte identity are independent. If multiple current
   records match a CMS byte reference, binding fails closed.
4. Use `media.library.usage@2` with a site, asset key, exact asset revision,
   optional variant and limit. Follow the opaque cursor until null. Rows identify
   CMS block keys, one-based card positions and design font slots with template
   names. A delivery key identifies a finalized release containing that revision.
   Historical use does not imply the resource is live. A new restricted revision
   retains the old placements and blocks their release in Astro preflight.
   Existing public artifacts require a separate approved replacement or removal.

### Stage 7 — exact media binding on authored revisions

CMS media blocks/cards and asset fonts retain the existing exact byte identity (storage_key, content_hash). On a new commit the PostgreSQL owner resolves it against a unique current site media catalogue object, checks format and authored rights eligibility at observed time, and pins the asset key, catalogue revision and variant in immutable `media_bindings` on the existing CMS/design revision. No change to the already accepted CMS wire contract; no physical read in PostgreSQL. Unknown, ambiguous, foreign or restricted resources fail before a revision is written. WOFF/WOFF2 font identity is admitted; signature recognition is not full font decoding. Historical reads remain unchanged. Current rights and exact bytes must be independently rechecked at release, not inferred from historical admission. Usage discovery and the positive physical media/CMS/design scenario remain to be implemented and accepted.

`media.library.usage@1` is the independent read of exact authored CMS/design revision bindings. It selects a site asset key and optionally a catalogue revision, returns keyset-paginated current/historical references with the stored CMS publication pointer distinguished from actual HTTPS evidence, and requires the installed `postgres.media.library.usage` effect. The query reads the existing immutable revision snapshots through GIN indexes, not a new mutable usage registry. An empty result is not proof that no legacy/public external artifact uses the file. The site policy capacity is now 256 named effects (not 256 executions); exact membership, authenticated scope and the existing per-run dispatch bounds remain unchanged.

### Stage 7 — physical media on installed policy

The physical inspect/materialize operations now use the explicit site-scoped source contract at operation revision 2 and input schema revision 2. They resolve a registered owned site through the same installed native policy as the catalogue. The shared exact node admission verifies the operation and schema revision and exact Start bytes, including site identity. The existing publication attempt/result ledger, separate authority LOGIN, content-addressed storage and independent physical readback are retained. The typed Rust authority checks the exact source SHA-256 and site context for these operations; other publication effects retain their existing admission. No per-operation approval is required for these two site media operations beyond the installed policy's explicit effects. The subsequent `20261211_0002_publication_dispatch_ledger.sql` migration generalizes the same ledger to `(run_id, dispatch_key)` with a unique run/instance fence, preserving existing bytes and nonces. Site-media admission identifies the exact node from the attested parent; identical inputs in different nodes remain independent. Catalogue resolution joins the exact dispatch. The native CI scenario exercises two materializations within one DAG and a catalogue reference to the second result. CI success and physical installation remain separate obligations. The local physical media operations are independent of a public HTTPS origin: a site can prepare its private files before choosing or provisioning a domain. Public release origin checks remain unchanged. The native media store now contains a bounded image rendition implementation using image-rs (PNG/JPEG/WebP input, explicit WebP lossless or JPEG output, aspect-ratio bounds, orientation, immutable source/output manifests, decoded output verification). Unit tests cover pixel decoding, alpha, no upscaling, deterministic retry and site isolation. `media.asset.rendition@1` now uses the same native publication route, site policy, dispatch ledger and typed DTOs. The catalogue resolves variants only from confirmed rendition results whose exact original manifest matches the registered original. The signed native E2E scenario includes physical rendition, rejection of unrelated variants, catalogue readback and CMS use of the derivative. The existing `get_run` exposes `dispatch_references` by caller-defined step ID (for single-operation execution, `one_step`). Each value is the exact `{run_id, dispatch_key}` ready to use as an original or variant reference in `media.library.commit`. This is a convenience view of the observed parent receipt, not a new authorization, database record, independent owner proof or automatic cross-run DAG dependency. The receiving catalogue independently verifies it against the durable owner result. Execution and installation still require CI/runtime acceptance.

### Этап 8. Приватная сборка по снимку плана

Эти три операции можно вызвать по отдельности через `execute`. Каждая проходит
собственную проверку входа, запуск Temporal и проверку результата через
`get_run`. Исходные операции `publishing.preview.build@1` и
`publishing.preview.read@1` сохраняют свои схемы, ограничения и разрешения.

| Операция | Владелец и разрешение | Что передать |
|---|---|---|
| `publishing.snapshot.read@1` | postgres_store · `postgres.publishing.snapshot.read` | `scope` с tenant_id и site_key, `plan_revision`, `design_revision`, `overrides`, необязательный `base_delivery_key` |
| `publishing.astro.build@1` | publication_runtime · `publication.astro.build` | Полный выход первой операции без изменений, в отдельном запуске |
| `publishing.preview.read@2` | publication_runtime · `publication.preview.read_v2` | Ссылка на страницу, хеш манифеста, размеры окна и режим наблюдения |

Выберите план и привязанный к нему дизайн. Без `base_delivery_key` P04
берёт последние авторские редакции, включая черновики. Чтобы взять контент
из подтверждённого выпуска, передайте его `delivery_key` в поле
`base_delivery_key` (64 строчные шестнадцатеричные цифры). Для того же tenant
и сайта нужны допуск Astro, доказательство проверки и зафиксированные события
CMS с совпадающими ключами и хешем кандидата. Одна лишь доставка не подходит.
Ссылка на выпуск возвращается в квитанции и проверяется при сборке.

В обоих режимах `overrides` содержит до 512 пар `page_key` и `revision_id`.
Используйте стабильный `page_node_key` из инвентаря. Явная редакция имеет
приоритет. В режиме базового выпуска для новых страниц она обязательна.
Состав страниц определяет выбранный план. Страницы вне плана в сборку
не входят. Дизайн, маршруты и привязки медиа читаются по правилам приватного
снимка. Выбор прошлых текстов не возвращает публичный указатель назад
и не переносит согласования или права предыдущего выпуска.

PostgreSQL при READ COMMITTED проверяет точный Start и в одной STABLE-функции
читает все части по 512 страниц. Сохраняются исходные байты, привязки медиа,
маршруты, версии дизайна и контента. Квитанция содержит число страниц и частей,
SHA-256 конкатенации двоичных SHA-256 частей по порядку, версию Astro, SHA
сборщика и срок 24 часа. Повтор того же запуска возвращает исходную ссылку.
Истечение срока запрещает новую сборку и открытие через P06. Ранее выданные
результаты в History сохраняются по правилам хранения Temporal.

P05 проверяет проект, версию сборщика, порядок, хеши, общие зависимости
и уникальность страниц. Перед рендером Astro рассчитывает ключи для всех
страниц. Они учитывают код сборщика, Node, зависимости проекта, дизайн,
медиа, маршруты, редакцию страницы, цели внутренних ссылок, меню и хлебные
крошки. Общие данные могут вызвать пересборку всего сайта. Rust проверяет
соответствие путей и повторно читает HTML по BLAKE3 из доверенных записей
PostgreSQL. При повреждении или потере файла страница рендерится заново.
Изменённые страницы собираются пакетами до 256 с полным контекстом сайта.
Стили, служебные файлы и медиа проверяются и при полном попадании в кеш.

**Возобновление P05.** Сначала проверьте исходный запуск через `get_run`.
После подтверждённого сбоя запустите P05 с новым request_id и той же
неизменённой квитанцией P04. Действуют срок снимка и исходный WORKER_BUILD_ID.
Каждый проверенный пакет записывается атомарно. Незавершённый запуск
может передать страницы только тому же снимку. Для другого снимка нужны
подтверждённый результат P05, тот же tenant, сайт и сборщик, действующая
исходная ссылка и совпадающий ключ зависимостей. В `progress` указаны
`rendered` (пересобрано), `reused` (из завершённых запусков) и `resumed`
(из незавершённых). Счётчики не меняют хеш манифеста. Для P06 используйте
ссылку на новый успешный запуск. Частичный результат недоступен для чтения.

Файл `manifest.json` в приватном рабочем каталоге связывает ссылку, BLAKE3
снимка и упорядоченную карту путей с длинами и BLAKE3 файлов. В Temporal
попадает компактная квитанция. Расчёт превышения 20 000 и 100 000 файлов
исключает служебный маркер. Для внешней доставки потребуется отдельный
расчёт с фактическими картами сайта и правилами выбранной цели.

Для P06 передайте объект `page` с полями `scope`, `build_run_id` (UUID запроса
P05), `dispatch_key` из `get_run.result.dispatch_references.one_step`,
`snapshot_hash` из результата P05, `page_key` и `byte_offset` (первый равен 0).
На верхнем уровне укажите `manifest_hash` из P05, `viewport_width_css_px`,
`viewport_height_css_px` и `observe_browser`. Значение false даёт статический
HTML с продолжением по `next_byte_offset`, заголовок, описание, canonical,
число ссылок и первые ссылки в пределах 64 записей и 8 КиБ. Значение true
дополнительно требует работающий встроенный Chromium с изоляцией. Замер
относится к полной странице. При ошибке браузера операция завершается отказом.
Оба режима сверяют весь физический набор файлов. Публичный URL не создаётся.

**Проверка A9.** Поле `audit` относится к полному HTML выбранной страницы,
включая чтение с ненулевым `page.byte_offset`. Для ссылки на доказательство
сохраните UUID запуска P06 и выход `one_step/output` из `get_run`. В нём
есть ссылка на P05, хеш манифеста, путь, редакция, BLAKE3 страницы и
параметры окна. Старые квитанции до A9 остаются без `audit`.

- `routes_checked` учитывает все страницы закреплённого плана. Проверяются
  соответствие ключей, путей и локалей снимку и наличие файлов по манифесту.
  Расхождения пути и языка видны в строках `route`. Пара `locale_mismatch`
  содержит сначала язык плана, затем язык снимка. Текст, метаданные и
  исходящие переходы проверяются для запрошенной страницы. Для обхода всего
  сайта повторите P06 для каждого ключа с одним манифестом.
- `metadata.issues` показывает расхождения с редакцией CMS и режимом сборки,
  `issues` с планом, структурой навигации и правилами маршрутов. При включённой
  навигации проверяются цепочка родителей, подписи хлебных крошек и явно
  заданное меню локали и рынка. Автоматическое меню без задания в плане
  проверяется по наличию целей. Отдельно видны якоря `id` и `a[name]`.
- `transitions` содержит выведенные ссылки в порядке документа, затем
  пропущенные связи и расхождения маршрутов. Сверяются зона, блок, текст,
  href, декодированный фрагмент на целевой странице, путь и редакция цели.
  Файл цели повторно проверяется по хешу при чтении якорей. `planned` и
  `reached` считают уникальные связи плана в основном содержимом. Ссылка
  в меню не заменяет авторскую. `rendered` включает все зоны и повторы.
- Для продолжения передайте `audit.next_offset` как верхнеуровневый
  `audit_offset` нового запроса до получения null. Это независимый от HTML
  индекс строки с нуля. Окно содержит до 16 строк в пределах 20 КиБ.
  `total_rows` и `total_findings` относятся ко всей проверке.
  `g07_rows` выделяет редакционные расхождения для
  `planning.links.recommend@2`. `q01_rows` выделяет все проблемные
  строки окна для технического аудита вместе с обоими списками проблем
  страницы. Индексы абсолютные. Передайте ссылку на результат и номера строк
  в задачу анализа. Сам P06 не запускает G07 или будущий Q01 и не меняет граф.
- Конечная цель после переноса и снятие определяются по закреплённым решениям
  и проверенным файлам. `redirect`, `gone` и `missing` описывают локальный
  результат. `external_unchecked` означает отсутствие внешнего запроса.
  Проверка ответов провайдера по HTTPS относится к P10.

В закрытом профиле ожидаются `noindex,nofollow`, отсутствие canonical и
JSON-LD. В режиме подготовки выпуска проверяется единственный canonical
на заданном origin и граф schema.org с WebPage, BreadcrumbList и FAQPage
при наличии соответствующего содержимого. Сверяются адрес, язык, название,
описание, порядок и ссылки крошек, вопросы и ответы. Контексты JSON-LD
из сети не загружаются. Это проверка формата, который выпускает данный
рендерер. Она не доказывает индексацию или поддержку поисковиком.

P06 проверяет срок при повторном обращении и после браузерного замера.
Каталог сборки должен оставаться доступным только владельцу. Не раздавайте
его через HTTP. Уже выданные копии и история Temporal живут по правилам
хранения установки. В браузере служебный адрес на `preview.invalid`
сохраняет реальный путь страницы. Разрешены только локальные ресурсы сборки.

**Установка.** После `20261219_0008_media_versions.sql` примените
`20261219_0009_private_astro.sql`, `20261219_0010_astro_incremental.sql` и
`20261219_0011_astro_preview_plan.sql`. Роли чтения PG выдайте EXECUTE только
на новый вход `pipeline.pin_astro_snapshot_v1(uuid,text,bytea,bytea,text,text,text)`.
Доверенному runtime Publishing нужен SELECT на `pipeline.astro_snapshots_v1`
и `pipeline.astro_snapshot_parts_v1`, SELECT на представления
`pipeline.astro_render_sources_v1` и `pipeline.astro_preview_plan_v1`,
а также INSERT на `pipeline.astro_render_pages_v1`.
Удаление снимка при очистке также удаляет его записи кеша. Приватные
каталоги результатов очищайте отдельно с учётом срока ссылок.
Отдельная роль авторизации Publishing
сохраняет только begin/confirm. Обновите оба каталога с одним WORKER_BUILD_ID
и выдайте необходимые разрешения из таблицы. Публичные назначения не требуются.
Предусмотрите удаление просроченных копий согласно политике установки.

**Границы.** До 16 МиБ на часть и 256 МиБ на весь вход, 512 МиБ на файлы
результата и 120 секунд на выборочную сборку P05 за один запуск. Действуют также ограничения плана,
процесса и History. Части читаются в память. Локальный тест большого
рендера не доказывает прохождение этих ограничений. Стенд большого рендера проверяет Astro отдельно.
Для публичного режима нужны отдельные проверка цели, решение человека,
допуск, доставка, внешняя сверка и фиксация.

### Stage 8: private Astro input (source implementation)

The private `AstroSiteSnapshotV1` reuses persisted authored CMS receipts,
design revisions and exact media pins. `20261211_0004_astro_snapshot.sql`
loads explicitly selected page and design revisions in one PostgreSQL
statement, including only their referenced media library revisions. It
rejects unknown, duplicate or out-of-site selections, never selects a
newer revision implicitly, and grants no new LOGIN privileges. This
internal source-read boundary does not authorize public delivery. The
current planned URL/locale are captured alongside each immutable page.
A latest move decision projects its exact destination into a private preview
only while the original public path and revision still agree. The selected
retired page can still be inspected privately; omit it explicitly for a
prospective site preview. Neither preview changes public CMS state.
The release preflight requires exact live route base and selected destination
for Move, or explicit omission for Retire. The verified site release applies
the route and its canonical Outbox in the existing transaction. Applied
decisions are reconstructed from finalized admissions for subsequent releases.
The route lifecycle still requires CI and controlled physical acceptance.
The default authored design template is explicit until per-page selection
is connected. The E2E uses the actual stage 7 authored CMS and media rows.
Physical Astro build, link/navigation/SEO export, current rights and
release admission, output verification and installed tool acceptance remain
open. Do not treat a valid source snapshot as a rendered candidate.

The private build adapter now loads the exact persisted snapshot, stages
verified selected media, invokes the installed Astro process with an empty
inherited environment and a bounded execution deadline, and independently
observes the resulting HTML and binary file inventory. The compact typed
candidate contains source selection, snapshot BLAKE3, builder version/source
SHA and file size/digest map, not file bodies. Readback rejects modified files,
unexpected output, wrong page/revision markers and media content mismatches.
Private robots and preview markers prevent this candidate from being treated
as a public artifact. The process log is private. The native Temporal operation is wired and CI #1958 independently
confirmed exact PostgreSQL input, real Astro output and binary readback.
The public delivery contract and fresh-chat preview remain open.

The new subject operation `publishing.preview.build@1` uses the existing
`execute` / `get_run` commands, installed site policy effect
`publication.preview.build` and exact publication dispatch receipt.
It accepts only site scope, design revision and page/revision selection.
The installed owner requires absolute `ALEGRIA_ASTRO_NODE` and
`ALEGRIA_ASTRO_ENTRYPOINT` paths and its existing `WORKER_BUILD_ID`.
The private work directory is derived from the exact dispatch key under the
existing release root, never from a caller path. Confirmed receipt replay
independently rereads the private candidate. An uncertain attempt is not
restarted. The existing Temporal Worker image now installs the committed Astro
package-lock with npm ci and supplies both absolute builder paths by
image defaults. CI also checks the immutable source tree with an
unprivileged Node process, no network and the existing read-only runtime
security model. These source changes still require CI confirmation and
physical installed MCP acceptance; there is no public delivery authority.

The independent operation `publishing.preview.read@1` uses the same
MCP execute/get_run and publication owner. Supply site scope, the completed
build request UUID and dispatch key, snapshot hash, page key and byte offset.
It recovers the confirmed candidate from the existing ledger, rereads
the exact scoped snapshot and actual HTML, checks file identity and returns
bounded UTF-8 chunks with the canonical path, revision, full size/hash and
next offset. It exposes no arbitrary filesystem path, new public URL,
permission to publish, or browser screenshot. CI proves exact HTML readback
and rejection of wrong candidate, foreign site, missing page and offset
when the new native scenario passes.

The independent `quality.browser.observe_private@1` operation accepts
the same confirmed page reference (offset zero) plus viewport dimensions.
The existing publication owner resolves the same ledger and verifies the
complete private artifact. The existing native Playwright/CDP browser
loads exact local HTML, CSS, image and font bytes from an offline synthetic
origin, not from HTTPS. It reports scoped page identity and actual geometry,
resource and alt observations; no public network status or permission to
publish is inferred. The native MCP fixture covers 390 and 1280 px viewports.
This does not yet expose screenshots in ChatGPT.

The installed Astro builder supports the owner-supplied internal
`ALEGRIA_ASTRO_RELEASE_ORIGIN` mode for preparing indexable release bytes.
Both modes use the same templates and exact selected resources. Release mode
emits canonical links, sitemap and robots for the configured HTTPS origin;
private preview remains noindex and disallows crawling. Neither mode may
write the immutable public marker or claim published CMS state. Both retain
the private staging marker; the existing deployment adapter rejects it.
The next owner slice must verify the public-mode artifact and admission
before delivery. The Astro test exercises both modes without network access.

The native `publishing.release.prepare@1` operation takes only a confirmed
preview reference (site scope, build run ID, dispatch key, snapshot hash).
The same publication owner rechecks physical bytes and current CMS
approvals, renders the configured public origin with the same Astro
installation, checks canonical HTML, sitemap, robots, selected media and
exact file inventory, and repeats eligibility checks after rendering.
Its result lists the exact prepared files, still with the private marker.
This is not a delivery authorization or a published release.

The prepared Astro receipt binds the deterministic delivery manifest hash.
The existing publication adapter's `PublicReleaseFile` representation is
projected directly from the independently reread Astro bytes, with exact
routes, per-asset SHA-256, snapshot and approval identity. The projection
excludes the private marker, logs, snapshot and staged input files.
It creates neither a deployable directory nor a public marker. The same
verified projection is available for the existing immutable release
writer after separate delivery admission. No CMS state changes here.

The Astro-specific `publishing.release.check_astro@1` replaces reliance
on caller manifests with a confirmed preparation reference plus its
delivery manifest hash. The existing publication owner ledger persists
the result binding the exact prepared receipt, origin and current approval
hash. This is the multi-page Astro check, not an external effect reservation
or provider acknowledgement. The legacy one-page check remains until the
delivery/finalization migration is complete. Future delivery must recover
this check from the ledger and revalidate current decisions before reserving
the upload. The fixture tests a mismatched manifest, reapproval and revocation.

The Astro delivery manifest now also contains exact SHA-256 and byte lengths
for all page HTML, robots.txt and sitemap.xml documents, not only CSS/media.
Its hash therefore binds every public file. Existing Cloudflare preflight,
asset staging and HTTPS acceptance verify these observations through the
same manifest validation code. The legacy manifest remains supported only
until the planned removal of its renderer. This is not a delivery reservation.

The Astro release check persists its site-wide admission in the existing
`publishing_release_admissions_v1` ledger and returns its admission key.
The existing reservation function accepts both page and site admissions;
for Astro it reobserves exact snapshot and approvals under the origin lock.
The same durable attempt fence rejects a second upload. The following
native delivery and finalization operations use this ledger.

The typed `publishing.release.deliver_astro@1` accepts the exact admission
returned by the check, with no caller-supplied path, origin override or file
bodies. The full admission is stored unchanged in the existing SQL ledger.
The owner recovers the confirmed preparation, independently verifies bytes,
and requires the installed exact tenant/site binding from
`SEO_STATIC_SITE_DESTINATIONS_JSON` to match the Cloudflare destination. The explicit `publication.deliver`
effect must be allowed by the installed policy. The existing reservation,
origin lock, immutable writer, activation, transport and delivery receipt
are reused; retries never authorize a second upload. Site journal identity
is distinct from a legacy page identity. An acknowledged delivery is not a
verified publication. Site finalization and startup reconciliation are implemented in the
verification path below; do not authorize actual public delivery until
the full chain is accepted. CI tests exact typed receipt shape in a discarded
transaction and refusal before reservation when the provider is not installed.

The typed `publishing.release.verify_astro@1` accepts the exact delivery
receipt, reopens the confirmed preparation, and checks its immutable
deployed counterpart and pending site journal. The existing public
readback transport must independently compare all HTTP response bytes,
including CSS and media, before the existing verification ledger records
the typed whole-site proof. Neither upload acknowledgement nor the caller
can supply public observations. The operation has no upload effect. The same proof ledger remains
authoritative; the installed owner finalizes CMS in the proof transaction
and retains the pending journal until durable finalization and readback.

Whole-site preparation accepts an unchanged exact current published authored
revision with its original, independently revalidated editorial approval.
The ordinary CMS approved-working-revision selector remains strict. This
allows subsequent site releases without reapproving unchanged live pages;
stale historical revisions and missing/currently invalid evidence still fail.

Whole-site CMS finalization uses the existing immutable
`pipeline.publishing_finalizations_v1` record. The restricted SQL transaction
locks the exact authored state, rechecks snapshot and approval identity,
records all selected revisions, their artifacts and canonical CMS events.
A deferred constraint checks every page's exact protobuf Outbox identity
before commit, not only the first page. Existing verified graph link
evidence remains attached to the same release. The test exercises the
private SQL transaction and refusal to commit without Outbox. The runtime supplies independently extracted evidence and exact
protobuf Outbox envelopes in the same transaction. The common verified
link extractor accepts actual binary media and external stylesheet bytes;
no second HTML renderer is used. Site journal recovery reconstructs the
exact admitted deployed file set, corroborates the committed CMS and
proof, and performs readback before removing the journal. Startup never
uploads. This implementation requires CI and controlled physical
acceptance; it does not authorize real public publication.

#### Installed site destinations

Configure the existing Publishing owner's private `publishing.env` once:
```dotenv
SEO_STATIC_SITE_DESTINATIONS_JSON=[{"scope":{"tenant_id":"tenant","site_key":"travel"},"origin":"https://alegria-seo-travel.alegria-site.workers.dev"},{"scope":{"tenant_id":"tenant","site_key":"catalog"},"origin":"https://alegria-seo-catalog.alegria-site.workers.dev"}]
```
The examples are illustrative, not authorized deployment requests. An absent
configuration permits private preview but not site release preparation or
public effect. Every binding has one exact tenant/site and unique dedicated
static Worker origin. One owner resolves preparation, check, delivery and
verification by that same binding; each public pointer and pending journal
lives below the existing release root in `site-output-<site_key>/`. The
Cloudflare subprocess receives its origin through a child-local environment,
never through shared mutable process settings. Startup reconciles each bound
site independently, with the existing durable ledger and origin lock; it
never uploads. Provider credentials and approval remain required. A site
with an existing delivery reservation cannot switch origins merely by
editing the installed configuration, and the local pointer must agree
with the exact reserved predecessor even for first delivery. This is
installed transport configuration, not a new CMS or a user-selectable target.

### Google owner: installed policy cutover

The Google owner uses the canonical installed execution policy (one Start per
single operation or DAG) and its existing separately provisioned resource
policy. Explicitly allow the necessary Google effects in the installed site
policy, and provision each Google resource policy row with the exact tenant,
`context_key`, operation, resource, timeout and response budget. Legacy rows
without a context are retained as history and do not authorize a new call.
Sitemap submission requires its own explicitly authorized mutation and write
credential; a read policy or credential does not authorize submission.

The restricted Google owner LOGIN needs EXECUTE on exactly these entrypoints
(in addition to its ordinary connection/schema access):

- `pipeline.read_google_owner_authority_v2(uuid,text,bytea,text,bytea,text)`
- `pipeline.begin_google_owner_v2(uuid,text,text,text,bytea,text,bytea,jsonb,text)`
- `pipeline.confirm_google_owner_v2(uuid,text,uuid,bytea,text)`

Do not grant direct table access to provider evidence or policy writes. The
migration retains legacy attempt/result rows, removes the old grant-based
Google entrypoints, and makes permits and receipts independent per DAG node.
No external provider call or Windows installation is established by migration
or catalog export alone.

### Monitoring: confirmed HTTPS probe measurements

Use the existing `monitoring.observations.persist@1` with a measurement
`provider_source` of kind `http_probe` containing the source run ID,
dispatch key and Web owner result SHA-256 (from its durable owner receipt).
The subject is the exact requested URL; segment is `https_probe`.
The measurement timestamp is the observation's UTC milliseconds truncated
to whole seconds. `http_probe_availability` is 1 for a final 2xx response
and 0 for a measured non-success HTTP response. `http_probe_latency_ms`
is the entire probe duration, not browser or body transfer time. Transport
failure without an HTTP observation must not be recorded as a zero sample.
No continuous uptime or causal attribution is implied.

PostgreSQL independently resolves the immutable receipt and checks tenant,
context, operation, URL, time, status and value. It records
`confirmed_http_probe` only on a match. Without the typed locator, the
measurement remains `caller_supplied`. Free-form source labels never confer
trust. A conflicting sample is rejected; old rows are not retroactively
promoted. Two observations in the same series within the same UTC second
may conflict; the source receipt retains millisecond precision.

Read back with the existing `monitoring.observations.query@1`. No additional
database role, MCP command or table access is required. This mechanism
certifies matching owner receipt provenance, not live provider acceptance.
The integration fixture supplies a controlled upstream SQL receipt and
exercises the native monitoring owner separately.

### Monitoring: PageSpeed category scores

Use the same persist/query operations with a `provider_source` of kind
`google_page_speed`: source run ID, dispatch key and the output BLAKE3 hash
from the Google owner receipt. The database resolves the committed Google
result and checks the installed policy's tenant, context, resource, exact
operation and receipt identity. The projected metric is one of
`lighthouse_performance_ratio`, `lighthouse_accessibility_ratio`,
`lighthouse_seo_ratio`. Scores remain ratios (0–1), not percentages.
A null/missing score is not a measurement; a measured zero is valid.

The subject must exactly match both the requested URL and final URL.
The segment is `lighthouse:<strategy>:<version>:locale=<locale-or-empty>`,
for example `lighthouse:mobile:13.0.0:locale=`. The sample timestamp is
the provider Lighthouse fetch time in whole UTC seconds, not the receipt
commit time. This intentionally rejects redirected URLs and separates
mobile/desktop, Lighthouse versions and requested locales. The original
report remains intact in the existing Google ledger. This is lab data,
not CrUX field measurements or evidence of a particular site revision.
The native monitoring integration test uses a controlled SQL-only
upstream receipt; real external Google acceptance remains separate.

### Monitoring: CrUX field percentiles

Use the existing persist/query operations with a `google_crux` source
locator: run ID, dispatch key, Google output hash, and exact
`collection_start_date` / `collection_end_date` from the receipt. The
subject is the exact requested and observed URL or origin. Segment is
`crux:p75:<url|origin>:<all|phone|desktop|tablet>`. The supported
metrics are `crux_lcp_ms`, `crux_inp_ms` and `crux_cls`. LCP and INP
are milliseconds; CLS is dimensionless. Missing percentiles are refused,
not converted to zero. The observation timestamp is the actual UTC
retrieval instant (whole seconds); the collection calendar dates remain
in the typed locator and are not represented as a fictitious UTC sample.
Repeated retrievals can cover overlapping collection periods; simple
sample means do not establish independent windows or causal effects.

PageSpeed and CrUX share one private Google receipt resolver. Only
provider-specific metric and resource/period checks differ. The exact
original report is retained in the Google ledger. Normalized/redirected
targets are not silently combined. The controlled SQL upstream fixtures
are not live provider acceptance.

### Monitoring: Search Console and GA4 reported aggregates

The same persist/query operations accept `google_search_console` and
`google_analytics` source locators containing the exact source run ID,
dispatch key, output hash and inclusive `period.start_date` /
`period.end_date`. For GA4, also provide `coverage` with the exact
`time_zone`, `sampled`, `subject_to_thresholding` and
`data_loss_from_other_row` fields of the typed observation. Null means
unknown, not false. The retrieval UTC instant (whole seconds) is the
sample time; calendar periods stay separate. No midnight conversion.

Search Console subject is the canonical property ID (`sc-domain:example.org`
or the exact URL-prefix property), and segment is
`gsc:total:<search_type>:<observed_aggregation>:days=<inclusive-days>`.
Only unfiltered, ungrouped final reports with one aggregate row and zero
pagination offset qualify; no client-side summation of query/page rows.
The supported metrics are clicks, impressions, CTR ratio and position.
Zero observed counts are valid; no row is not zero, and CTR/position
without impressions are undefined.

GA4 subject is `ga4:<property_id>`; segment is
`ga4:total:<time_zone>:days=<inclusive-days>:sampled=<true|false|unknown>:thresholded=<true|false|unknown>:other=<true|false|unknown>`.
Only a single ungrouped total row at offset zero qualifies; metric
headers and exact integer cells must match the request. The users
metric is explicitly `totalUsers`, not activeUsers. Counts outside
the safe integer range of the existing numeric contract are refused.
Known sampling/thresholding/data loss is preserved and separated from
false or unknown; an authenticated receipt is not a completeness claim.

Original provider reports (including grouped/paginated reports) remain
available from the existing owner. Projection of arbitrary row/dimension
series, independent reporting-period comparisons, automatic composition,
site-revision linkage and live provider acceptance are separate work.

### Monitoring: DataForSEO organic rank

The existing persist/query operations accept the
`data_for_seo_organic_rank` metric. Its value is an integer 1–100.
For authenticated provenance use the `data_for_seo_serp` locator
with source run ID, dispatch key and the provider response hash from
the completed paid discovery. Subject is the exact direct HTTPS URL;
segment is `dataforseo:organic:<location_code>:<language_code>:depth=<depth>:keyword=<keyword>`.
The private PostgreSQL check resolves the already committed paid
receipt in the same tenant/context; its typed output and raw response
must agree on the best observed organic rank_group for that URL.
An absolute rank fallback is not accepted as a group rank; absence
is not a numeric rank. The sample time is the durable receipt commit
instant, not a purported provider observation timestamp. This is
SERP discovery evidence, not proof of page contents or a site's
Search Console average position. No new provider charge is made by
the projection; manually supplied measurements remain caller_supplied.

The production paid owner uses installed execution policy and its
existing budget fence. Monthly keyword demand projection is described below.
SQL-only paid ledger fixtures and native monitoring refusal/readback tests
do not establish live paid acceptance or an automatically composed
provider-to-monitoring DAG.

### DataForSEO installed spending and automatic execution

See [DataForSEO access and free balance diagnostics](../../docs/DATAFORSEO_CONNECTION.md) for cloud and file credentials.

The existing `site_architect_execution_policies_v1` has two additional
administrator-owned limits, expressed in integer USD micros:
`dataforseo_max_run_cost_usd_micros` and
`dataforseo_max_day_cost_usd_micros`. Both default to zero (disabled).
The run ceiling must not exceed the UTC-day ceiling. No real tariff
or paid budget is inferred from test values.

The private owner admission function `admit_dataforseo_installed_v1`
requires the exact installed Start, exact parent and child History
payloads, child Started event identity, and typed external query.
It creates an immutable admission in the existing paid ledger without
a one-use grant. It is not callable by the Start principal or through
public SQL; only the isolated paid owner may be granted EXECUTE.

The first POST fence rechecks the active policy and locks the
tenant/context before counting the existing immutable attempts.
A committed first attempt conservatively reserves the full query
cost cap for both run and UTC day, including uncertain or cancelled
attempts. It is never refunded within that day. A policy revision
does not reset historical reservations. Exact posted/confirmed reads
do not initiate a new charge. SQLSTATE AV006 identifies a spend
ceiling refusal. This is a conservative reservation limit, not a
claim that provider billing equals the cap or occurs at a specific
UTC instant. Multi-context account-wide spend limits are not provided.

The production worker automatically attests the exact Temporal parent
and Child histories and the complete ValidateOnly wave before admission.
All five native catalog entries advertise installed policy. The release
profile never registers the old signal-driven workflow. It requires the
root-owned exact-source catalog and an independent function-only tenant
login. Grant only the following paid capabilities (no direct table access
and no legacy admission lookup):

- `pipeline.admit_dataforseo_installed_v1(uuid,text,bytea,text,bytea,bigint,bytea,text)`
- `pipeline.begin_dataforseo_paid_owner_v2(uuid,bytea,text,bigint)`
- `pipeline.record_dataforseo_paid_task_v2(uuid,bytea,text,text,bytea,bigint)`
- `pipeline.read_dataforseo_paid_evidence_v2(uuid,bytea,text)`
- `pipeline.confirm_dataforseo_paid_owner_v2(uuid,bytea,text,text,bytea,bytea,bytea,bigint)`

Provider configuration is loaded only after admission. Missing or invalid
configuration produces `dataforseo.paid.provider_unavailable` without
reserving a first attempt. Installed histories replay with `--replay-history`.
The historical local-only acceptance fixture still explicitly selects its
old independent grant path and uses `--replay-fixture-history`; this is not
a release fallback. The native negative tests cover SERP and both Demand operations without
credentials, exhausted budget, absent Start and valid admission with no
provider configuration; the two Research operations have independent
native zero-budget refusal and History replay tests. No live paid POST
or billing is claimed.

The existing operator-owned `dataforseo.env` may specify positive ceilings
in integer USD micros for `DATAFORSEO_COMPETITORS_TASK_CEILING_USD_MICROS`
and `DATAFORSEO_BACKLINKS_TASK_CEILING_USD_MICROS`. Set each only from a
verified conservative full-task tariff for the corresponding Live method.
Missing ceilings cannot authorize a new POST; no fixture tariff or
provider credentials are installed by default.

Competitor discovery retains the full paid Live response in the existing
immutable paid ledger. Its compact output records the exact query,
provider task/cost/hash, total matching count, returned count and archive
identity (raw and normalized lengths and digest). Provider offset/limit
choose the paid query; archive offset/limit read only those already paid
rows in provider order, without another request. Backlinks summary stays
a bounded inline result. The existing signed `site_architect_get_run` accepts
`archive_page: {step, offset, limit}` alongside the original request UUID.
Use `one_step` for an independent execute or the exact recipe step ID;
offset selects already returned rows. The command client independently
attests the completed parent and Child History and checks the immutable
ledger receipt before returning a verified page (competitors 1–100 rows,
demand 1–250). Only the existing function-only native Start login receives
EXECUTE on
`pipeline.read_dataforseo_installed_archive_v1(uuid,text,text,bytea,text,text,bytea,text,uuid,bytea,text)`.
No direct ledger access, provider credentials or per-operation grant is
needed by the client. The private evidence helper is never granted.
The default Temporal worker remains provider-neutral; archive codec and
History reader are optional dependencies of the non-worker native-policy
client only. The new signed archive route requires exact-source CI and
installed acceptance; real paid-provider results are not yet claimed.

### Monitoring: DataForSEO monthly keyword demand

Use the existing persist/query operations with metric
`data_for_seo_monthly_searches`, exact provider-returned keyword as
subject, and segment
`dataforseo:demand:<location_code>:<language_code>:partners=<true|false>:<year>-<MM>`.
The `data_for_seo_demand` locator contains source run ID, dispatch key,
provider response hash, normalized archive hash, year and month. The
private common paid-receipt lookup is shared with SERP. The projection
checks the compact owner result, exact raw archive scope and month cell.
It accepts a measured zero, not null, missing keywords/months, ambiguous
rows or report-wide search_volume. Counts are provider estimates, not
site traffic; only exact nonnegative safe integers are accepted.
Observation time is receipt commit UTC seconds; the calendar month is
part of the segment, so revisions of an estimate for the same month
can be read together without conflating different months.

Both existing Demand operations and Standard/Live modes share this
projection. The SQL-only controlled upstream tests do not represent
actual provider responses. The raw archive is parsed on demand (bounded
by the existing 128 MiB receipt limit); throughput for large archives
still needs measurement. Cross-month comparison, automatic typed
projection, positive native provider composition, and external paid
acceptance remain unproven. CPC and competition remain available in the
original typed archive, not in this monthly-count series.

### Monitoring: compare complete query pages

The existing pure SEO owner exposes `monitoring.series.compare_pages@1`
with two typed ports (`baseline` and `current`), each accepting the exact
`monitoring.observations.page@1` emitted by the existing PostgreSQL query.
Use two Produced edges in the same native DAG to avoid copying samples
into a new request. Both edges require the exact query operation/output
and independent server History attestation before comparison. Two external
pages are also accepted as an independent operation, but only with
caller-supplied rows; mixed bindings and externally asserted provider
confirmation are refused. The pure result describes row basis, not
independent provider authenticity or causation.

Both pages must be complete, nonempty, same tenant/context and same series
identity with homogeneous equal evidence basis. Retrieval windows must
not overlap. For Google calendar-period reports, require one sample per
page and disjoint equal-length reporting periods; repeated CrUX rolling
reports or repeated overlapping aggregate reports cannot be averaged as
independent data. Same-month DataForSEO demand comparisons represent
estimate revisions, not cross-month demand growth. The existing raw
sample comparison remains available for explicitly caller-supplied values.
There is no new service, storage, MCP command or orchestration runtime.

### Monitoring: project a saved DataForSEO receipt

`monitoring.projection.dataforseo_receipt@1` accepts the site scope, original
canonical run ID and dispatch key, and a typed selection (organic rank URL or
monthly keyword/year/month). It returns `monitoring.observations.persist_request@1`,
which can be bound to the existing persistence operation. It does not send a
provider request or accept a caller-authored value or timestamp. The original
receipt must belong to the same tenant and context. The installed policy must
allow `postgres.monitoring.project_dataforseo`. The existing function-only
monitoring-reader LOGIN requires EXECUTE on both
`pipeline.query_monitoring_observations_v2(uuid,text,bytea,bytea,text,text)` and
`pipeline.project_monitoring_dataforseo_v1(uuid,text,bytea,bytea,text)`, and no
private projection functions. A fresh paid result still needs its own exact
Produced binding into the projection; the historical locator path does not
assert that automatic composition is complete.

Fresh paid results use `monitoring.projection.dataforseo_rank@1`,
`monitoring.projection.dataforseo_ideas@1`, or
`monitoring.projection.dataforseo_metrics@1`. Each requires an external
`monitoring.projection.dataforseo_selection@1` and the specific Produced
provider output. No run/dispatch IDs are accepted in the selection. PostgreSQL
checks the exact parent, selection bytes, separate History writer, producer
operation/output port and original paid receipt bytes before using the same
measurement derivation as historical reads. The monitoring reader additionally
requires EXECUTE on
`pipeline.project_monitoring_dataforseo_fresh_v1(uuid,text,bytea,bytea,bytea,text)`.

### Monitoring: resolve publication revision

`monitoring.revision.resolve@1` reads an existing immutable sample by site
scope, series identity and observation second. It uses the existing
`postgres.monitoring.query` authority and the same monitoring-reader LOGIN
(EXECUTE on `pipeline.resolve_monitoring_revision_v1(uuid,text,bytea,bytea,text)`).
Only confirmed HTTPS and PageSpeed page observations can be associated with
a verified Astro release at the exact canonical URL. The entire observation
second must follow canonical finalization and precede any next delivery
reservation. Unknown transitions, retired or missing pages, caller-supplied
samples and aggregate/provider-period reports do not get an invented link.
An association identifies the verified historical publication and HTML hash;
it does not prove that the sampled response had that hash or that a revision
caused a change. No second revision history or measurement mutation.

### Schedule authoring (stage 9, protocol slice)

Scheduling is a caller-selected execution mode of a generic recipe, not a
monitoring-specific timer. No default interval or scheduled monitoring is
installed by the application. The user/ChatGPT chooses once, interval, or
calendar timing, including its timezone and optional end. The typed
`operation_protocol::scheduled_recipe::ScheduledRecipeV1` is an unadmitted
recipe definition. Each trusted nominal firing compiles a fresh run against
the installed catalog. A saved recipe is not a permanent effect grant: every
occurrence must pass the same current installed Start policy and provider
budgets. The caller supplies literal business inputs; a recurring schedule
does not silently rewrite report dates. Actual Temporal Schedule lifecycle,
server-attested firing identity and automatic Start are not exposed by this
protocol slice. Keep the existing nine MCP tools; schedule creation, read and
cancellation must be execution-control modes, not new per-provider tools.

The native runtime now has a candidate Schedule adapter: `execute_dag` with
an explicit `schedule` creates a native Temporal Schedule, `get_run` with
`target: "schedule"` reads its status and recent occurrence request IDs,
and `cancel_run` with the same target pauses future firings (preserves history,
does not cancel started runs). The already installed native command process
hosts the internal schedule Workflow/Activity poller when its policy is
configured. Definitions are sealed with a domain-separated MAC using the
installed native key and bound to the tenant, context and principal. A firing
is matched to its actual Temporal Schedule action and Start History; the
server-assigned launcher Run ID is the ordinary business request UUID. The
current catalog and installed Start policy are evaluated per firing. No
provider is called by the Schedule adapter itself. No schedules are installed
by default. Schedule update/resume and real server acceptance are still open.
The launcher uses the existing bounded parent-result observer; an ambiguous
or failed result does not trigger a new Start. A Schedule's overlap behavior
is not proof that all underlying business effects are terminal.

### Проверка приватной страницы Astro на Linux

Для отдельного теста обработчика нужны Playwright, Chromium с включённой
песочницей и каталог `SEO_STATIC_RELEASE_ROOT` на машине сборки. В JSON-файл
поместите два поля. В `candidate` сохраните выход `publishing.preview.build`,
в `page` — поле `request` из результата `publishing.preview.read` того же
предпросмотра с `byte_offset: 0`. Укажите путь к файлу через переменную
`ALEGRIA_TEST_PRIVATE_PREVIEW`. Из каталога `app/rust` выполните

```sh
cargo test --locked -p infrastructure --lib private_preview_renders_at_mobile_and_desktop_widths -- --ignored
```

Тест сверяет файлы со снимком и проверяет ширину документа и ошибки загрузки
при 375 и 1280 пикселях. Он не публикует сайт. Для сквозного теста установленного
образа выполните через MCP `quality.browser.observe_private@1` и проверьте
результат через `get_run`. Для динамических сценариев с JavaScript у CI есть
отдельный тест с системным профилем изоляции.

### Optional editorial suggestion (C07)

Direct C02 editing works with the provider disabled. To enable
`editorial.draft.suggest@1`, apply `20261219_0005_editorial_suggestion.sql`
after the authored batch migration. The release and CI catalog builder automatically runs both
`temporal_editorial_provider --export-trusted-catalog-v3` and
`temporal_editorial_provider --export-suggestion-catalog-v3` from the same
build. Allow `editorial.provider.suggest` only for authorized principals.
Add EXECUTE on the following pipeline functions to the independent editorial
provider login. Keep all three suggestion tables inaccessible to the worker.

- `begin_editorial_suggestion_v1(uuid,text,bytea,bytea,text,text,text,bytea)`
- `confirm_editorial_suggestion_v1(uuid,text,bytea,bytea,bigint,integer,bigint)`

An operator must independently approve the exact input JSON in
`pipeline.editorial_suggestion_grants_v1.brief`, with a unique
`authorization_id`, tenant, principal, expiry, and verified model tariff.
Use the full model context ceiling for `max_input_tokens` including framing.
The fixed two-message text request must also fit a conservative allowance
of one token per serialized UTF-8 byte plus 128 framing tokens.
The input and output rates are USD micros per million tokens. The owner
reserves the maximum input and requested output cost, rounding each up
separately. Set `revoked` to cancel an unused grant. Keep sensitive input
out of the brief unless its disclosure to the provider and retention in
Temporal History and PostgreSQL are approved.

Use the inventory page key, locale, instructions, exact model, output and
cost caps. For each requested block include a unique key, instruction,
topic context, bare authored source and snapshot keys, zero-based section
ID and exact section text. The site scope supplies
the lowercase market and locale for the source edition. Both an import
receipt for that exact snapshot and an enabled source policy are required
in that edition. Unscoped imports and policies from other editions cannot
authorize disclosure. The fixed OpenAI endpoint
receives the brief, locale and section keys, instructions and text.
The worker binds citations from the checked input and reports token usage
and calculated cost. Check factual support before saving. Discarding the
result leaves the page unchanged. To accept or edit it, pass its
`content` to C02 against the expected revision. Review and publication
remain separate. An unusable proposal with verified usage has a charged
receipt and a null result. A reservation without a verified receipt blocks another
send. Reconcile it with the provider before approving a new grant.
