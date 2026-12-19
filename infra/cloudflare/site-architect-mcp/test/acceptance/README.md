# Stage 2.5 Worker MCP evidence (#240)

From `infra/cloudflare/site-architect-mcp`, run the installed Worker dependencies and the build from the same clean checkout as the native binaries:

```sh
npm run build >&2 && node --experimental-strip-types test/acceptance/run.mjs /path/to/fixture.json > /path/to/report.json
```

Use an isolated PostgreSQL and Temporal installation. Install the exact-source owner
catalog and active routes. Start the native policy listener on loopback with the
issuer, resource, subject and signing key below. The Worker runs in Miniflare.
The fixture supplies the Access identity locally. Native signatures, admissions,
Temporal history and owners use the installed application.

Start D with room for six fresh windows in the fixture tenant. The owner
allows 32 active windows per tenant for 24 hours. An exhausted tenant returns
`result_too_large` even for a selection within the row and byte limits.

The fixture is an operator input. The editor calls MCP with names and choices.
The test carries returned typed references between calls. Use a fresh `run_name`
for each trial. The local signing key file is disposable and contains 32 bytes
encoded as lowercase hex. Set `STAGE25_OBSERVER_SERVICE` for D and E to a PostgreSQL
service with read access to the tables listed below in the disposable fixture.
The tester needs the PostgreSQL client on PATH. The observer only performs reads.

```json
{
  "source_sha": "<git rev-parse HEAD>",
  "run_name": "stage25-1",
  "cases": ["catalog", "E"],
  "native": {
    "address": "http://127.0.0.1:3100/v1/site-architect/command",
    "issuer": "https://stage-25-auth.example.test",
    "resource": "https://stage-25.example.test/mcp",
    "subject": "32085907-1ada-4de0-89da-642cb58cbcba",
    "keyFile": "/path/to/disposable-key.hex"
  },
  "site": {"site_key": "catalog", "topic_key": "delivery"},
  "authored_source": {
    "edition": {"market": "ch", "language": "de"},
    "request": {"kind": "text", "material": {
      "origin": "author_statement",
      "origin_reference": "Stage 2.5 test delivery policy",
      "observed_at_utc_seconds": 1797465600,
      "permission": "internal_research",
      "text": "Delivery within three days."
    }}
  }
}
```

Provision the fixture scopes and permissions as an operator before running:

| Case | Fixture data |
|---|---|
| catalog | Catalog exports for all stage 2 E/K owners at `source_sha`. The table checks all 36 exact versions and reports shape support and advertised examples. A row marked `catalog: passed` confirms MCP discovery and schema readback. `structural_preflight` records a structure-only plan with every declared port bound and rejection of an unknown binding. The literal placeholders do not exercise owner DTO validation. |
| discovery | Select explicitly in `cases`. In two fresh sessions, measure natural-language searches for A and B and one brief example read per search. Requires the installed catalog and routes. No public connection or business execution is needed. |
| A | Two accessible projects with titles matching `site_title_filter`, `site` and `similar_site`, each with a crawl-enabled topic. `crawl.first` and `crawl.other` are short E02 inputs. Use an admitted link-bearing public seed with a page limit of one for the former and an admitted one-page seed for the latter. Keep the two scopes distinct and use only the operator-approved hosts. |
| B | `sources.page` and `sources.pdf` each contain `input` for E01's short form and `expected_quote` from the first section. Enable web capture, registration, reading and authored import in the chosen topic. Use actual publicly reachable HTTPS sources with readable and stable contents, along with `authored_source`. |
| C | `compatibility.editions` contains at least three items spanning two markets sharing a language and two languages sharing a market. Each item contains an `edition`, `verified_count` and `question_count` from the isolated fixture. Optionally supply `compatibility.question` with the short K08 input to record a new question in one edition before reopening the session. Include that question in the expected count. |
| C-schema | Select explicitly in `cases`. Supply `schema_revisions.earlier` and `later` as two schema bodies with the same unused key, different predicates and revisions 1 and 2. Omit scope and edition. Enable K02 and K03 in the topic. |
| C-held | Select explicitly in `cases` with a fresh `run_name`. Enable E03, E06, E07, K02, K05, K09, K11 and K14 in the topic. The runner creates the source and candidate through MCP, reads the prior expert decision in a new session, and checks that all three withheld confirmations write zero rows. The observer service needs SELECT access to `kb.verified_knowledge_revisions_v1`. |
| C-readbacks | Select explicitly in `cases` with a fresh `run_name` and the installed fixture `tenant_id`. Enable the C-held routes and the exact dictionary, policy, candidate, fact, admissibility and decision-history readers. The legacy readers use the default edition, so the runner prepares its decision through `knowledge.expert_decision.record@1`. It checks one verified write, absence, and equality of full and short reads. Use the same observer grant as for C-held. |
| pure-acquisition | Start the pinned Acquisition pure owner. Check HTML extraction, movement versus new wording, unavailability, and PDF page anchors with and without a textless second page. These local parser inputs cannot establish public HTTPS capture. |
| paired-held, paired-confirm | Select one at a time with a fresh `run_name`, `tenant_id`, and `peer_site` with a distinct disposable topic key. Both topics need the C-held and C-readbacks routes plus question commit, question query and verified search. See the observer grants below. |
| pure-knowledge | Select explicitly and supply the installed fixture `tenant_id`. Start the pinned Truth pure owner. The runner supplies exact section bytes and tests schema validation, quote validation, fact construction, coverage, conflicting widths, explicit mass conversion, distinct variants, adjacent date intervals and adjudication, including invalid or incomplete inputs. |
| pure-semantics | Select explicitly and start the pinned Semantic pure owner. The runner supplies UTF-8 text and an ambiguous alias, checks byte offsets and checks missing matches without choosing an entity. |
| fragment-decisions | Select explicitly with the installed fixture `tenant_id`. Enable authored source import, section listing, and source fragment decision read and write. The observer needs SELECT access to `kb.source_fragment_decision_revisions_v1` to check two isolated writes and zero rows for a changed quote. |
| evidence-query | Select explicitly with the installed fixture `tenant_id` and an empty disposable product topic or the isolated observation fixture below. Configure the separate scoped observation reader and its pinned routes. The runner compares two read forms and checks that an invalid page is rejected before execution. |
| edition-windows | Select explicitly with a fresh `run_name` and the installed fixture `tenant_id`. Enable authored source and question writes and the edition-scoped source and question readers. Leave room for six windows. The runner compares short and full reads per record and checks that the same market in another language returns no rows. |
| D | `reviews` contains six items in ascending size. Each has `scope`, the short `input` for K12 review, `count`, `pair_count` set to 1, and optionally the two expected claim keys `expected_pair`. Prepare fixture sets of 100, 1,025, 9,999, 10,000, 10,001 and 10,011 rows using [the sparse SQL fixture](../../../../../app/rust/crates/integration_pg_v3_e2e/src/tests/verified_review_capacity.sql) as a model. Count rows and self-join by subject separately in the isolated database to derive the expected first and last claim keys. |
| E | Use a fresh topic with E03 text import allowed, `authored_source` as shown, and the independent observer service. |
| D-boundaries | Select explicitly in `cases`. Supply `review_boundaries.expired`, `missing`, and `oversized` as full K12 review inputs. Generate the first two references from a successful K12 review using `psql -XqAt -v ON_ERROR_STOP=1 -v snapshot_id=... -f test/acceptance/window-boundary-fixtures.sql` as the isolated fixture installer. Keep scope, edition and review schema identical to the originating selection. For `oversized`, seed an edition under 12,288 rows whose projected JSON is over 16 MiB. Verify the input size independently, for example by summing just the evidence excerpt bytes when those bytes already exceed the limit. |

### Independent A2 runs

For nonempty `evidence-query`, use an isolated database and an operator-provisioned
visa topic for the ES tourist fixture. The legacy candidates reference
`kb.visa_contexts`. Never classify an unrelated product topic as a visa topic.
Load the synthetic records once as fixture installer before the MCP run:

```sh
psql -X -v tenant_id="$TENANT" -v site_key="$SITE" -v topic_key="$TOPIC" \
  -f test/acceptance/observation-fixture.sql
```

Set `observation_fixture: true` in the operator JSON and use this topic as
`site`. The two candidates have different roles and the rule is pending.
The test compares both forms in new sessions, including two one-row pages,
the quote, span, recorded digest and lack of policy confirmation. Omit the
flag for the empty product control.

For the paired cases, grant the observer SELECT on
`pipeline.{knowledge_schema_commit,knowledge_entity_dictionary,authored_source,source_policy,knowledge_candidate}_receipts_v1`
and `kb.{research_question_revisions,candidate_expert_decisions,verified_knowledge_revisions}_v1`.
The read-only role must actually see fixture rows under row-level security.
Check visibility against a known fixture receipt before interpreting a zero.
Both topics must belong to projects registered in the installed workspace.
Use the same names, observation time, authored material and decisions in
separate topics. The second trial supplies explicit scope to the writes.
Check the recorded outcomes, receipt or revision counts and fresh reads.
Invalid revisions or empty material must fail validation with no corresponding
row. The V1 decision that prepares uneditioned exact reads is a prerequisite,
outside the 36-version table. Only the edition-aware case exercises K09 V2.
Give both topics unused keys and room for fresh windows. A fresh run name
also distinguishes the question text, since identical open questions are
deduplicated even when their keys differ.

D runs [the independent SQL comparison](sparse-review-oracle.sql) for each
selection before the second session reads it. Give the observer SELECT on
`pipeline.knowledge_windows_v2`, `pipeline.knowledge_window_items_v2`,
`kb.verified_knowledge_revisions_v1` and `kb.knowledge_candidate_revisions_v1`.
Keep the source fixture unchanged until the comparison completes. It checks
one snapshot, all ordered claims and revisions, exactly five examples and
one comparable pair across the first and last rows. Each check fails on
missing or unexpected rows even when the totals agree. Run the independent
checker tests with `node --test test/acceptance/review-checks.test.mjs`.
The oracle is specific to the sparse fixture. It does not evaluate arbitrary
unit conversions or applicability rules.

B checks that the exact source identity and section digest match the list
entry. Citation offsets are UTF-8 bytes within the returned section. Page
coordinates and verification of archived bytes require separate evidence.

For E, set `STAGE25_RECEIPT_GATE_SERVICE` to a fixture installer connection when
testing loss after native admission and before the owner commits. Run against
an exclusive disposable database. The test briefly holds a PostgreSQL table
lock, waits until the owner's insert is blocked, loses the reply, and verifies
the running state in a new session before releasing the lock. The independent
observer records counts on both sides of the commit.
Set `STAGE25_OBSERVE_DEBITS=1` when the observer also has SELECT access to
`pipeline.knowledge_vector_paid_dispatches_v2` to check the absence of paid
dispatches for the authored import.

Run the cases independently so one external failure does not hide other
results. The report counts non-poll MCP tool calls, including discovery
searches, example reads and diagnostic comparison calls. It reports session
initialization and polls separately. Byte totals include all protocol
responses, and elapsed time is wall time. The scripted run cannot count
editor turns, editor corrections or session cost. Each workflow
uses only MCP for user operations. Reads performed by the observer do
not feed inputs to the Worker. A failed assertion sets a nonzero exit
status.

The catalog case and targeted scenario checks report their own level of
evidence. The version table records completed history for operations run
through the shared execution helper. Effect verification and complete
per-version execution remain open. Cases A–E are partial.
The native `public-web-acceptance` workflow is a separate
diagnostic for HTTPS, archive bytes and PostgreSQL receipts.

### Isolated live Worker check

Use the explicit `public-web-acceptance` dispatch with the branch head as
`expected_source_sha`. The Worker check uses a fresh Linux runner with Docker,
a loopback-only native listener, local fixture identities and no paid provider.
The project and topic are created through signed MCP before the fixture
operator admits only example.org, www.iana.org and www.w3.org for ten minutes.
The web and register owners share a private archive. The report distinguishes
actual citations and resumed attempts from the independent native HTTPS job.

For D-boundaries, include the fixture tenant ID. The expired and damaged
snapshots use the same site and topic as the control. A fresh oversized
selection can use another topic of that site. Each label is constructed
from the actual input scope, so a scope error cannot count as a size failure.
E passes only with both the receipt gate and independent debit observations.

The HTTPS job also rejects a cross-site continuation before native Start,
requests cancellation after completion and reopens the unchanged result.
The read-only web-receipts.sql checks the first queued URL against the next
round, distinct archives, the exact number of attempts, and two registrations
with matching receipt digests and nonempty stored sections.

## Stage 5 site identity and topic revisions

Use the disposable web fixture with the installed policy and current native
binaries described above. Supply a fixture file with `tenant_id` and the
same `native` connection settings. The test creates a fresh site key and
two revisions in the isolated database. It checks creation, edits, both
conflict paths, the site overview in another session, and a historical read.
It also rejects a topic on an unregistered site, edits title and purpose
separately, and reads all four revisions across both topic write contracts.
Two competing writes then start from revision 4. Exactly one must produce
revision 5 and the other must return a revision conflict.

```sh
npm run build
node --experimental-strip-types test/acceptance/site-identity.mjs /path/to/fixture.json
```

## Stage 5 site-wide planning

Install the migrations through `20261219_0006_site_plan_upload.sql` and
the web fixture on a fresh PostgreSQL instance. Include the current
`temporal_seo_steps_pure --export-trusted-catalog-v3` entries alongside
the knowledge-schema and site-knowledge-reads exports. Start that owner
with `ALEGRIA_ENABLE_SEO_STEPS_PURE_OWNER_V1=true` on the same namespace
as the PostgreSQL owner and the parent. Use the same signed MCP fixture
as the site identity test.

```sh
node --experimental-strip-types test/acceptance/site-planning.mjs /path/to/fixture.json
```

The test creates two topics and four pages in two languages, races two
edits, reopens the plan by project title, checks pagination across the
edit, and tests route and scope conflicts. Each successful planning call
is delivered twice with the same request ID and read through both sessions.
The final site has five revisions and three pending route decisions.

### Multipart plan acceptance

On the same isolated stand, run
`node test/acceptance/site-plan-upload.mjs /path/to/fixture.json`.
This writes a fresh site through signed MCP, stages 1,000 pages in five parts
across sessions and reads back every field. It checks missing, changed and
repeated parts, wrong checksum order, rollback after an unknown topic on the
last page, concurrent commits and rejection of a stale retry.

## Stage 6 content batches and editorial review

Use the stage 5 signed MCP setup with a fresh disposable database, migrations
through `20261219_0006_site_plan_upload.sql`, the current web fixture and
both current owner catalogs. The first command checks initial authoring,
translation lineage, separate review rights, comparison, stale edits,
session recovery and restoration of one selected block.

```sh
node --experimental-strip-types test/acceptance/content-batch.mjs /path/to/fixture.json
node --experimental-strip-types test/acceptance/content-batch.mjs /path/to/fixture.json --thousand
```

The first command also checks the unchanged v1 history payloads, the v2
metadata and a comparison whose two saved snapshots exceed 384 KiB together.
The second command creates a fresh site through MCP, uploads 1,000 synthetic
models in five parts and commits one plan without SQL seeding.
The test obtains all keys through a pinned inventory selection and writes
all content through MCP. It protects 20 manual revisions, checks a pilot of
five, simulates three intervening edits, then resumes from another session
with the same batch ID. Expected outcomes are 977 saved, 20 excluded and
three stale. Replayed pilot receipts must match and still have one revision.

### C07 on the disposable stage 6 stand

Install the migrations and web fixture first. Apply `suggestion-fixture.sql`
with the same psql `pass` variable. Assemble both editorial catalog exports
as described in the [installation notes](../../../../site_architect/README.md).
Build the isolated test executable with
`cargo test --locked -p temporal_editorial_provider --no-run`.
Run it alongside the other owners with the same catalog, build and Temporal
settings, `ALEGRIA_ENABLE_EDITORIAL_PROVIDER_OWNER_V1=true`,
`EDITORIAL_PROVIDER_DATABASE_URL` for b3editorial,
`EDITORIAL_PROVIDER_OPENAI_API_KEY=fixture-only` and `EDITORIAL_TEST_RESPONSE`
pointing to the absolute path of `suggestion-response.json`. Use the test
executable arguments `--ignored --exact tests::isolated_suggestion_worker --nocapture`.
Only this test build replaces the outbound HTTP call. Keep real credentials
out of the stand. From the Worker directory run

```sh
node --experimental-strip-types test/acceptance/suggestion.mjs /path/to/fixture.json /path/to/test-psql
```

The test checks missing and altered approvals, a withdrawn GB policy with
a higher enabled FR revision, missing local imports, undersized input
allowances, verified charges for rejected drafts, source substitution,
an invalid response after reservation, single use, receipt cost, an unchanged
page before acceptance and an edited C02 save with the original evidence.
It makes no paid request and does not verify a live provider.

### Stage 7 design and independent media reads

Apply through `20261219_0011_astro_preview_plan.sql` before the current web
fixture. Use the signed local Worker setup above with the PostgreSQL owner,
SEO Steps pure owner and publication owner. Include their exact catalogue
exports in the installed bundle. The disposable publication login needs
tenant ownership, pipeline usage and execution of `begin_publishing_owner_v1`
and `confirm_publishing_owner_v1` only. Keep the publication runtime login
separate. Use an empty private release directory and no public destinations.

```sh
node --experimental-strip-types test/acceptance/design.mjs /path/to/fixture.json
```

The test creates a fresh site, checks empty catalogue and design reads,
inspects known and unknown bytes, checks contrast, saves three authored
pages and previews a component edit at 390 and 1440 pixels. It checks the
concurrent writer, pinned plan recovery in a new session, removal of an
exception, the legacy writer fence and unchanged CMS history.

For an independent check on the disposable database, run
`psql -XqAt -v ON_ERROR_STOP=1 -v site=SITE_KEY -v revision=2 -f test/acceptance/design-snapshot.sql`
as the fixture installer. Use the printed site key. Pass the JSON to the
private Astro build with an empty staged assets directory. Compare revisions
1, 2 and 3. Text padding on care and repair should be 8, 24 and 24 pixels.
On setup it should be 8, 8 and 24 pixels. No public delivery is involved.

### Media revisions and release refusal

On the disposable design fixture above, use the matching v2 publication and
PG owners with the updated policy in `web-fixture.sql`. The publication role
uses the existing begin and confirm functions and an empty private release
root. Run from the Worker directory.

```sh
node --experimental-strip-types test/acceptance/media.mjs "$CONFIG"
psql -X -v ON_ERROR_STOP=1 -v site="$SITE" -f test/acceptance/media-preflight.sql
```

Set `SITE` to the fresh site key printed by the first command. Run the second
command as the disposable database owner. The signed scenario registers the
test image and font, renders a WebP twice, binds it to a block and card,
approves both pages and withdraws the license. It checks paged usage, a font
template override, independent reads and rejection of expired, unauthorized,
stale and mismatched variant registrations. The SQL assertion requires the
exact media denial after checking the pinned snapshot and approvals. Neither
command delivers a release or changes any public pointer.

### Stage 8 private Astro

Use the disposable database and signed Worker above. Apply migrations through
`20261219_0011_astro_preview_plan.sql` before `web-fixture.sql`. Install the knowledge
schema and Publishing catalogues with matching build IDs and the stage 7
publication roles. Grant the runtime SELECT on the snapshot tables and the render source and preview plan views, and INSERT on the page checkpoint table
as described in the [installation notes](../../../../site_architect/README.md).
Keep public destinations empty. From the Worker directory run:

```sh
node --experimental-strip-types test/acceptance/astro-private.mjs "$CONFIG" 3
node --experimental-strip-types test/acceptance/astro-private.mjs "$CONFIG" 512
node --experimental-strip-types test/acceptance/astro-private.mjs "$CONFIG" 513
node --experimental-strip-types test/acceptance/astro-private.mjs "$CONFIG" 3 --browser
```

Each scenario creates a new plan and author drafts. It checks refusal before
content exists, verifies the parts count and build reference, rejects changed
part and manifest hashes, then reads the same HTML in another MCP session.
The three-page run also checks a missing finalization, identical manifests on
a warm build, one changed description, a changed shared menu and explicit
selection of the original revision. The A9 fixture deliberately disagrees with
the plan on the title, breadcrumb and one editorial link. It checks an
authored anchor, a real and missing fragment on another generated page,
an external URL without network access, and an invalid evidence offset.
Large sites check the first and final transition windows of the directory
against the same file hash, beyond the initial HTML chunk and link sample.
The first three runs check static readback. The last requires the sandboxed
browser driver on the Publishing worker and asserts real measurements.

For recovery testing, use a separate disposable worker. Copy
`test/acceptance/interrupt-astro.mjs` next to `build.mjs` in an isolated
copy of the Astro project and set only this worker's `ALEGRIA_ASTRO_ENTRYPOINT`
to that absolute file. Run
`node --experimental-strip-types test/acceptance/astro-private.mjs "$CONFIG" 513 --interrupt`.
The fixture exits on the second cold batch. Two different snapshot keys
must each encounter the fault. Reissuing the first pin recovers 256 pages,
renders 257 and allows a subsequent all-hit run with the same manifest.
The normal installation always uses `build.mjs`.

The PostgreSQL workspace test checks the actual ledger before and after
finalization, a moved and a retired page, and wrong tenant and site scopes.

For a separate local renderer test, run
`node ../seo-static/astro/test/scale.mjs 512 513 10011 100000` with Node 26.
This compares all paths and SHA-256 hashes after one edit with a clean build
in a private directory. It uses synthetic snapshots, a reserved .test origin
and no Cloudflare credentials. It does not exercise Temporal or a provider.
