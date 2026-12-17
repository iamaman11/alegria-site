# V6 Voyage Retrieval Policy

**Status:** current runtime satellite  
**Class:** `current-runtime-satellite`  
**Owner:** Alegria retrieval and semantic-support plane  
**Priority rule:** this file owns current-versus-target Voyage usage policy under `V6`. When it conflicts with historical `V5` retrieval wording, this file wins.

---

## 1. Purpose

This file defines:

- which Voyage models Alegria uses by surface;
- which Qdrant collections belong to each retrieval surface;
- parameter policy for `input_type`, `truncation`, vector dimension, and dtype;
- the non-authority boundary between retrieval and truth;
- which parts are active now and which remain externally blocked.

---

## 2. Non-Authority Boundary

Voyage and Qdrant are retrieval support only.

They may:

- improve recall,
- improve clustering,
- improve support ordering,
- widen diagnostics,
- surface semantic neighbors,
- widen planning and rebuild advisory sets.

They may not:

- write `verified.rule_instances`,
- assign `verified` truth,
- override `candidate_validation`,
- override `truth_adjudication`,
- override `publish_*`,
- act as final authority in canonical mapping.

Retrieval may widen analysis. It may not redefine truth authority.

---

## 3. Canonical Model Policy

### 3.1 Historical runtime defaults awaiting replacement

- general embeddings: `voyage-4-large`
- contextualized chunk embeddings: `voyage-context-3`
- reranker: `rerank-2.5`

Historical defaults such as `voyage-3-large` and `voyage-multilingual-2` are not current target policy.

### 3.2 Stage 3 target profiles (checked 09 December 2026)

The provider's [model lifecycle](https://docs.voyageai.com/docs/choose-a-model)
lists the following active models: `voyage-4-large`, `voyage-4`,
`voyage-4-lite`, `voyage-code-4`, `voyage-context-4`, `voyage-multimodal-3.5`,
`rerank-3` and `rerank-3-lite`. The current runtime defaults above
remain descriptive until the corresponding owner, tariff and collection
migration are accepted. In particular, never query an existing contextual
index with a different embedding model solely because its dimension matches.

The native Stage 3 target server is Qdrant 1.20.3, with Rust SDK 1.20.0.
Use `voyage-4-large`, `voyage-context-4` and `rerank-3` as explicit quality
profiles; `voyage-4` and lite profiles are available for deliberate selection,
never automatic fallback. `voyage-code-4` is a distinct code retrieval profile.
General 4-series embeddings are provider-compatible at equal dimensions;
explicit typed query/document profile selection must preserve model identity.
Do not infer compatibility of code, contextual and multimodal vector spaces.

Stage 3 uses the existing single-send, metered Voyage transport:
text batches and contextual documents use exact response indexes, dimensions,
model identity and provider usage. The contextual request disables provider
auto-chunking for already identified fragments. The native embedding owner is implemented and its physical SQL/Qdrant
fixtures passed CI #1717. Live provider and independent mixed Temporal
acceptance remain pending; transport alone never grants paid-call authority.
Independent rerank is implemented at the subject-contract/adapter level only.

### 3.3 Full native retrieval capabilities

Use Qdrant Query API, payload indexes, scoped filters, grouping, dense and
BM25/full-text or sparse search, hybrid rank fusion and example-based discovery
for actual search tasks. Use exact source readback and freshness checks before
returning evidence. Preserve full-precision canonical vectors; evaluate native
quantization/rescoring, dimensions, latency, memory and recall on the same
labeled corpus. Named vectors and multivectors require a justified real
representation. Support multilingual/code retrieval, contextual passages,
text/image/video multimodal retrieval, duplicate/cannibalization analysis and
clustering. Large corpora use bounded typed composition and supported batch
inference, not an arbitrary global record ceiling or hidden truncation.
Acceptance follows #150 (2026-12-09 clarification), not a new workflow.

### User-facing acceptance of Stage 3

The operation count is not a quota. Add or consolidate capabilities according
to distinct user tasks, using the existing owner catalog and Temporal route.
The user must be able to discover and understand each available semantic
operation, its input/output, model/profile, provenance, effect, estimated
cost ceiling, actual usage and limitations. Search returns readable source
references and scores, not an unexplained vector array; independent embedding
computation remains available for composition. Clustering and duplicate
analysis must work on explicitly supplied compatible data without an
unnecessary paid call. A contextual embedding set must preserve the same
ordered document identity across its chunks. Do not mix document revisions or
query incompatible vector spaces. A source hit is a candidate, not verified
truth. Reuse the saved source catalog for exact material and dates.

For a bounded search, the source review returns a typed continuation with
logical hit keys already examined, including rejected stale hits. Repeat
the same search with these exclusions to request additional candidates
without recomputing the query embedding. Dense, BM25, hybrid and Discovery
apply exclusions inside their existing scoped Qdrant filters. An empty
candidate set or exhausted exclusion budget is explicit, never a proof
of complete current-index coverage. The per-request exclusion bound is
128 keys, not a corpus limit. Re-running a filtered query may change RRF
ranks; the continuation does not freeze a corpus snapshot or establish
cross-request score comparability. Authoritative freshness is re-assessed
for each returned set.

Empty searches report the native exact physical count of active points in
the selected scope and profile before exclusions. An optional bounded list
of exact source section references and hashes returned by the source
catalog requests an additional per-section observation of active and
inactive physical points. This distinguishes no matching stored vector,
a stored vector awaiting activation and a marked indexed vector for the
specified immutable section. Counts may include duplicate physical copies;
they are not a global index revision, proof of exact vector bytes or
authoritative freshness. Counts and queries are separate reads and may
observe concurrent updates. Normal nonempty searches without inspection
do not incur the additional count requests. The current per-batch
inspection bound is the embedding batch limit, not a corpus limit.

Review also reconciles each explicitly inspected section with the
authoritative PostgreSQL catalog, at the same assessment time as ranked
hits. It returns the original physical counts, actual saved section hash
and catalog eligibility reason, plus a typed state: not eligible, no
matching point, awaiting activation, or active marker observed. A marked
point from an obsolete, missing, changed or otherwise ineligible source
never counts as an eligible section. These are bounded observations, not
a whole-corpus coverage proof or a transaction shared by both stores.

The existing source catalog read also lists exact section identities for
one immutable snapshot in document order, with an explicit next offset.
Each page returns the exact saved text hash and reference without copying
source text into the output. Use catalog snapshot pages followed by section
pages (up to 16 per request) as the input for index inspection. The catalog
is still the only authority; concurrent changes to the set of snapshots
mean a multi-request walk is not one global snapshot.

For the whole scope, `list_corpus_sections` accepts a single continuation:
start with no cursor, then use `within_snapshot` for the next document
offset or `after_snapshot` for the next immutable snapshot in catalog order.
The response includes the scope and exact section identities, and
`corpus_end` explicitly terminates enumeration. No snapshot-list call is
needed per document. All saved revisions are enumerated; authoritative
review decides eligibility. Insertions behind the cursor are not covered
by a completed walk. A client must not claim a consistent global snapshot
or complete current index on that basis alone.

The existing non-paid source text read supports an explicit `inspect_index`
selection instead of lexical search. No query text, query embedding, ranking,
or continuation of ranked hits is required. A confirmed missing collection is
reported explicitly with zero observed points; transport errors remain errors,
and inspection never creates a collection. Use the same typed review to assess
catalog eligibility for the selected sections.

The provider-free peer-analysis core compares cosine similarity within one
validated embedding profile, returns exact item identities and qualifying
pairs, and groups by deterministic complete-link membership. It includes
singletons and does not infer duplication or Truth. The pure operation
still accepts one bounded embedding set. The existing native matrix owner
also accepts explicitly selected confirmed peer receipts from multiple
embedding batches (2–32 logical items), using the same scope, model,
dimension and mode. It preserves distinct query keys, compares all pairs
including cross-batch pairs, reads exact vector receipts and uses native
Qdrant Search Matrix over distinct physical points. Reused vectors are
expanded to their logical items without additional inference. Peer items
do not need source-index activation or fabricated source references.
Every matrix report has an explicit stable-key complete-link algorithm
revision and a content-addressed analysis revision. Each logical member
retains its confirmed result origin, request/result digest, result ordinal
and physical point address. A group is addressable by analysis revision and
ordinal; a structural verifier reconstructs all pairs and groups against
the exact input, rejecting duplicate or missing pairs, altered identities
and lineage. The native matrix owner saves the exact typed request and
report bytes under its already History-attested dispatch in PostgreSQL.
Retry reads only the receipt of that exact execution; a changed receipt
is refused. An independent `knowledge.semantic_analysis.read` selects
one exact analysis revision in its authenticated scope, verifies the
original request and report and returns the computation locator. It needs
neither Qdrant nor Voyage. This is a computed result, not an editorial
decision or a new current-version pointer. The typed read selection
`compare` compares two exact saved reports without inference:
added, removed and changed identities, retained members, and connected
group transitions (unchanged, membership changed, split, merged,
reorganized, appeared, disappeared). Both profiles and thresholds are
explicit; membership comparison is not a claim that different models'
scores are comparable, or proof of a historical predecessor relation.
The same read supports `assemble` with an explicit corpus (whole confirmed
embedding manifests and a single policy) and exact saved matrix revisions.
It validates the supplied selection, partitions whole manifests into
half-matrix blocks and returns the first missing native matrix request.
Call the existing analyze operation for that request and supply its saved
revision on the next read. Every report is authenticated through the
existing PG receipt, and checked against the exact planned input. Overlap
must agree; duplicate, unrelated or incomplete reports are refused.
No partial groups are promoted to a complete result. After every required
pair is present, stable-key complete-link is applied to the entire selected
corpus, with a content-addressed assembly result and exact matrix revision
references. This is coverage of the caller's explicit selection, not proof
of the entire demand archive. One assembly is bounded to 256 logical items,
496 matrices, half of the existing input byte limit for its manifest plan,
and 64 MiB of stored request/report bytes. These are quadratic execution
budgets, not the size limit of a site; larger global grouping and durable
assembly revisions still need implementation. The assemble read does not
write a new business revision or independently verify demand archive provenance.
These groups are advisory and bounded. The existing MCP demand-page reader
can also prepare a peer batch from the exact verified archived rows:
select the target site/topic, explicit general-text model and dimension,
and a page of at most 16 observations. The tenant is inherited from the
verified page. Stable item keys bind the run, archive, row offset and exact
row; duplicate phrases in distinct observations retain their own keys.
The returned request and member offsets are accompanied by the verified
page, not an inference receipt or authority to Start. An empty page returns
no request. Durable demand-observation binding at the execution owner,
predecessor relationships for business groups and coverage across larger corpus partitions
still require implementation and acceptance.

These are acceptance requirements, not evidence that the operations or live
provider calls have already been accepted.

### Multimodal transport and monetary boundary

Official Voyage API and pricing documentation checked 2026-12-09:
https://docs.voyageai.com/reference/multimodal-embeddings-api and
https://docs.voyageai.com/docs/pricing. The active model is
`voyage-multimodal-3.5`. The transport accepts ordered text, image and MP4
parts, using only inline data URLs for media: no mutable remote URL is
accepted as immutable content. It sends once, explicitly disables
truncation, checks every returned index, finite float32 vector and the
documented default 1024 dimension, and retains text tokens, image pixels,
video pixels and total model tokens separately. Other advertised
dimensions require verified REST parameter support before enabling them.
Syntax validation is not media provenance or decoded-image validation.
The typed tariff accounts for text and pixel charges separately with
checked arithmetic; it does not treat the combined context token count
as the invoice quantity or assume free-tier credits. At the checked date
the published rates are USD 0.12 per million text tokens and USD 0.60 per
billion visual pixels, with provider image resizing/billing rules.
Actual rates and resource ceilings must be installed by the trusted
owner. The new transport and tariff alone grant no execution authority:
the existing private media adapter now prepares an exact materialized
asset for the provider from the authenticated tenant/context and canonical
manifest. It reads once with a byte ceiling, verifies the content digest
and inspection on the same bytes, and then encodes those exact bytes.
Raster headers must stay within the provider's 16 million pixel limit;
PNG/JPEG/WebP/GIF are supported. MP4 requires an allowed major brand and
video handler; generic BMFF or audio-only data is not treated as video.
This is container/header validation, not decoded frame verification or
licensing. It uses the existing storage and existing provider wire adapter,
without a new download or public path. The subject contract now describes a scoped ordered text/media request
using exact materialized content hash, byte length and typed format,
without a caller-selected URL or path. It binds the model, dimension,
mode, order, original dispatch, provider usage and actual vectors into
a separate multimodal result digest and locator. The trusted tariff
checks actual usage against the exact reserved amount and requested
modalities. One request is bounded to 16 items, 128 parts, 128 KiB text
and 20 MB aggregate media, counting repeated parts; these are transport
budgets, not a media library limit. The local batch adapter resolves every typed asset address in the exact
authenticated topic, independently checks the bytes and physical format,
then preserves item and part order and maps query/document/peer mode to
the provider input type. It performs no provider send. The same canonical
storage reader is shared with manifest readback. Neither the typed media
address nor this result digest independently proves a stored asset or
paid receipt.
Independent paid admission/usage persistence, vector owner wiring,
model-specific storage and cross-modal retrieval remain to be integrated
and accepted. No live paid request
was made.

### 3.3 Parameter policy

- retrieval indexing:
  - `input_type=document`
- retrieval query:
  - `input_type=query`
- peer clustering / similarity among same-class texts:
  - `input_type` omitted
- truth- and draft-adjacent evidence text:
  - `truncation=false`
- semantic rebuild-neighbor widening only:
  - the non-authoritative rerank may explicitly set `truncation=true` to stay
    within Voyage's query/document token budget; the original candidate
    payload is never truncated or promoted to verified truth
  - the rebuild reason records `rerank_input_policy=advisory_provider_truncation_allowed`
  - all other shared retrieval/rerank callers retain `truncation=false` and
    fail closed on oversized evidence instead of silently shortening it
- primary quality vectors:
  - `output_dimension=1024`
  - `output_dtype=float`

Quantized outputs and reduced dimensions remain optional later optimization lanes, not primary quality policy.

---

## 4. Collection Policy

The current accepted collection families are:

- `raw_chunks_4`
- `raw_chunks_ctx`
- `kb_canonical_4`
- `verified_rules_4`
- `editorial_topics_4`
- `seo_keyword_clusters_4`
- `whole_page_advisory_prototypes`

Legacy SEO retrieval collection names are not accepted in the final runtime contract. `seo_keyword_clusters`, `seo_draft_support_sections`, and `seo_link_targets` are migrated into voyage4 collections and rejected for new `kb.qdrant_points` rows. `ontology` may exist only as a non-canonical concept materialization surface; canonical vector mapping may not use it as a substitute for `kb_canonical_4`.

Named vectors are not part of the accepted first full migration. Alegria uses separate collections per retrieval surface.

## 4.1 Hard-required retrieval contract

When the hard-required retrieval lane is enabled, these env flags govern canonical runtime:

- `RETRIEVAL_CAPABILITY_REQUIRED=true`
- `CANONICAL_VECTOR_RETRIEVAL_REQUIRED=true`
- `CONTEXTUAL_RAW_CHUNK_RETRIEVAL_REQUIRED=true`
- `VOYAGE_RERANK_REQUIRED=true`

In that mode:

- `seo_preflight` must return `pass` for the retrieval contract;
- missing provider capability, missing collections, stale collections, or incomplete projection state block canonical runtime;
- production gate must fail instead of silently downgrading retrieval quality;
- blocked verdicts must be emitted as machine-readable evidence, not only log lines.

---

## 5. Surface Map

### 5.1 Active now

#### Raw crawl / source context retrieval

- `raw_crawl_adapter` writes:
  - `raw_chunks_4`
  - `raw_chunks_ctx`
- `raw_chunks_4` uses `voyage-4-large` with `input_type=document`
- `raw_chunks_ctx` uses `voyage-context-3` with one list-of-lists request per page, `input_type=document`
- production-quality retrieval lanes are contract-required; missing provider capability yields explicit block status rather than silent projection continuity fallback
- raw chunk projection no longer emits deterministic fingerprint vectors for `raw_chunks_4` or `raw_chunks_ctx`; missing Voyage embeddings/contextualized embeddings hard-block the projection

#### Whole-page semantic advisory

- `whole_page_semantic_pass` uses:
  - `voyage-4-large` prototype retrieval from `whole_page_advisory_prototypes`
  - `rerank-2.5` as optional second-stage advisory rerank
- this lane remains non-authoritative

#### Generic semantic search

- generic text retrieval uses `voyage-4-large`
- query embeddings use `input_type=query`

#### Ontology / canonical concept materialization

- concept vectors may still be materialized into legacy collection `ontology` for migration and replay continuity
- canonical runtime mapping does not use `ontology` as a vector substitute
- canonical vector retrieval targets `kb_canonical_4` only; missing `kb_canonical_4` under required contract is a hard block

#### Voyage4 projection producers

- `verified_truth_write` emits verified rule projections to `verified_rules_4` with `voyage-4-large`, `input_type=document`, `truncation=false`, float 1024-d vectors, and typed Qdrant outbox payloads when Voyage credentials are present; under `RETRIEVAL_CAPABILITY_REQUIRED=true`, missing Voyage credentials hard-block instead of falling back to fake vectors
- `verified_truth_write` deletes demoted/rejected rule projections from `verified_rules_4` ledger and, under the hard-required contract, from Qdrant itself
- `opportunity_build` emits keyword cluster projections to `seo_keyword_clusters_4`
- IA page-node projection, draft assembly, QA persistence, and semantic link search use `editorial_topics_4` instead of `seo_link_targets` or `seo_draft_support_sections`
- Qdrant materialization for `kb_canonical_4`, `editorial_topics_4`, and `seo_keyword_clusters_4` replaces bootstrap fingerprint payloads with `voyage-4-large`, `input_type=document`, `truncation=false`, float 1024-d vectors at dispatch time; missing Voyage credentials block materialization
- `draft_assemble` source-context assembly reads and reranks support blocks in this order: `verified_rules_4`, `raw_chunks_ctx`, `editorial_topics_4`, `raw_chunks_4`
- DB collection contracts migrate legacy `seo_keyword_clusters`, `seo_draft_support_sections`, and `seo_link_targets` ledger rows into voyage4 collection names and reject those legacy names for new `kb.qdrant_points` rows

These producers are active projection surfaces. Their retrieval consumers remain bounded by the step policy below and may not become authority paths.

### 5.2 External closure blockers (non-runtime-policy)

- live evidence proving every required collection is populated, fresh, and projection-complete under the hard-required retrieval contract for each target environment
- live-provider production gate pass can still be blocked by external infra incidents (for example registry/network outages) even when runtime policy is active in code

`kb_canonical_4` remains the only accepted canonical vector retrieval surface in runtime policy.

---

## 6. Step Policy

### Step 0

Search-demand clustering uses:

- `voyage-4-large`
- `input_type` omitted
- float 1024-d vectors

This applies to Russian, mixed Russian/English, and multilingual demand text. `voyage-multilingual-2` is not the target model for this surface.

### Steps 1-12

- `seo_preflight` reports retrieval capability readiness
- `crawl_sources` projects both standard and contextualized raw chunk lanes
- `whole_page_semantic_pass` may use advisory retrieval and rerank, but remains non-authoritative

### Steps 13-17

- canonical mapping stays symbolic-first
- once symbolic tiers are exhausted, runtime must resolve against `kb_canonical_4` with rerank; pseudo-vector scoring is not allowed
- under required contract, unresolved vector retrieval yields explicit block state and cannot silently downgrade

### Steps 18-31

- retrieval may improve support recall and diagnostics
- `completeness_judge` now records non-authoritative semantic neighborhood diagnostics (`raw_chunks_ctx` with policy-allowed fallback to `raw_chunks_4`) and reranked evidence refs
- `resolution_loop` now records machine-readable retrieval trace refs from `verified_rules_4` and `kb_canonical_4` for blocked/needs_hitl branches
- `contradiction_gate` now records semantic-neighbor retrieval refs from `verified_rules_4` for conflict review pressure
- retrieval may not assign truth verdicts

### Steps 32-36

- retrieval projection remains downstream-only from admissible runtime artifacts

### Steps 37-42

- planning projection to `seo_keyword_clusters_4` is active
- `serp_normalize` attaches demand-cluster refs from Step 0 clustering
- `opportunity_build` uses retrieval+rerank-backed `seo_keyword_clusters_4` affinity and writes support refs
- `ia_build` uses retrieval-backed ownership conflict surfacing for topic families
- `link_recommend` and `global_site_reconcile` use retrieval+rerank neighbor lanes as active runtime behavior (non-authoritative)

### Steps 43-56

- draft/topical support projection to `editorial_topics_4` is active
- `draft_assemble` active retrieval order: `verified_rules_4 -> raw_chunks_ctx -> editorial_topics_4 -> raw_chunks_4` with rerank
- `draft_qa` appends machine-readable retrieval diagnostics traces for unsupported-claim retrieval, semantic duplication, and plagiarism/boilerplate risk; verdict authority remains deterministic
- `rebuild_detect` includes active retrieval-based semantic-neighbor widening evidence as advisory-only reason enrichment

---

## 7. Active vs Historical Docs

Historical `V5` retrieval documents may still describe:

- `voyage-context-3` as the intended retrieval-ready vector surface,
- `kb_canonical` or other older collection naming,
- earlier model defaults.

Those documents are reference or target context only.

Current-runtime truth under `V6` is:

- `voyage-4-large` is the active general embedding default,
- `voyage-context-3` remains a first-class contextualized capability,
- `rerank-2.5` is the accepted reranker target,
- `voyage-multilingual-2` is not the target architecture default.

---

## 8. Machine-Verification Expectations

Policy changes here require alignment with:

- live Rust adapters under `app/rust/crates/infrastructure/src/adapters/**`,
- `temporal_starter` preflight / ontology tooling,
- `OPS_RUNTIME_RUNBOOK.md`,
- `V6_Expert_Truth_Graph_Runtime.md`,
- `V6_SeoSiteBuildWorkflow_Working_Plan.md`,
- Voyage retrieval surface checks in `automation/**`.

## Stage 3 retrieval evidence for #242

The baseline is `5754103bc174d96e028deb32ab26b133dcdca7c9`. The held-out
[corpus](../app/rust/crates/vector_qdrant/tests/stage3/corpus.json) fixes the
expected evidence, forbidden matches and peer labels. The
[runner](../automation/measure_stage3_retrieval.py) compares
literal overlap with Qdrant word/lowercase BM25, dense dot product and
native RRF. It uses nine synthetic sections, three scored queries, two
topics, two sites, two revisions and three languages. The long manual is
represented by synthetic extracted text and page metadata. Duplicate
mirrors count as redundant when the target is independent evidence.
The exact-code query uses an exact keyword filter in every ranker.
Each measured request checks the five-result bound, distinct IDs and forbidden
matches. The exact-code result must equal its reference set. The fixed dense
and hybrid vectors must retrieve every required section. Lexical misses
remain visible in the scores. The citation check reopens the original section
and checks its complete payload and UTF-8 byte interval, including the clause
at bytes [17000, 17072) on synthetic page 47. This measures locator integrity.
End-to-end PDF extraction and model quality require separate evidence.

```bash
python3 automation/measure_stage3_retrieval.py
cd app/rust
cargo test --locked -p truth_domain -p knowledge_vector_core -p vector_qdrant -p voyage_api --lib
cargo test --locked -p integration_qdrant_e2e --features e2e --lib -- --nocapture
cargo test --locked -p integration_qdrant_temporal_e2e --features e2e --lib semantic_pure_native_v2_entity_spans_and_canonicalize_produced -- --nocapture
cargo test --locked -p integration_pg_v3_e2e --features e2e --lib pg_v3_site_vector_receipts -- --nocapture
cargo test --locked -p integration_pg_v3_e2e --features e2e --lib pg_v3_mixed_site_planning_and_sources -- --nocapture
```

The Python runner defaults to the local Qdrant REST API on port 6333.
`STAGE3_QDRANT_HTTP` selects a disposable test server. It creates a uniquely
named collection and deletes it after measurement. The native Temporal/PG
targets use the existing CI exact-source binaries and trusted root catalog.

Qdrant server 1.20.3, client crate 1.20.0, Rust 1.100.1, PG 18.7 and
Temporal 1.32.2 were available in Cloud. These are local round-trip p95
values from one run, using 25 samples per query per mode. The in-memory
literal baseline includes tokenization and lookup. The Qdrant figures
include a localhost HTTP call. Precision@5 uses five slots per query.
Returned precision divides by actual returned hits.

| Mode | Evidence | Returned | Precision@5 | Returned precision | Recall@5 | p95 ms, n=75 | Voyage sends |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Literal overlap | 5/7 | 5 | 0.333 | 1.000 | 0.714 | 0.950 | 0 |
| Native BM25 | 5/7 | 5 | 0.333 | 1.000 | 0.714 | 2.506 | 0 |
| Dense with fixed vectors | 7/7 | 14 | 0.467 | 0.500 | 1.000 | 9.196 | 0 |
| Hybrid with fixed vectors | 7/7 | 14 | 0.467 | 0.500 | 1.000 | 2.670 | 0 |

The fixture files contribute 4,739 bytes of source JSON. Nine 3D f32
vectors contribute 108 raw bytes. The local mixed Qdrant collection
snapshot occupied 572,928 bytes, including payloads, indexes and storage
overhead. This size is for the shared test collection and does not
estimate per-profile production storage.

The Russian paraphrase retrieves zero results with BM25 and two annotated
foreign-language sections in the top five with dense or hybrid. The
rankers can also return incompatible material within scope. The grouped
test returns two independent source families in two slots, with zero
forbidden family hits, using the fixture's exact product filter. Native
nested filtering returned one legitimate row and zero cross-element matches
for both branches and their fusion. An independent RRF calculation
reproduced the native scores and the sorted result with one empty branch.
A wrong-dimensional branch caused an explicit failure. The peer fixture
produced one group, one candidate pair and three explicit outside items
with zero group or pair errors at the predeclared threshold. The Qdrant
Rust E2E checks the scoped dictionary, analysis pairs and exact allowed
media version against real vectors. The PG fixture asserts quote bytes,
snapshot provenance, mirror membership and history replay.

For the user, a simple text request remains the first option. In the
example, a saved compatible query vector allows a separate dense or hybrid
read, followed by one PostgreSQL review for the supplied set. Review
returns one exact-section catalog input per hit, a quote of up to 4,096
UTF-8 bytes per eligible hit (up to 32), the section size, candidate
coverage and the provenance of each mirror. Longer sections can be read
through the returned catalog input. Grouping and pair analysis are separate
calls. The user chooses which evidence to rely on, whether two materials
are duplicates and whether any editorial or page change is needed.

The scoring fixture reopens citations by site, revision, source and page.
A payload check against the original clause measures locator fidelity
separately from relevance. It also checks a disposable Qdrant alias:
a missing point and a corrupt vector prevent cutover, repeated upserts
preserve cardinality, and the previous generation remains readable after
rollback. This does not certify a production deployment, live PDF ingestion
or the installed MCP route. Native source V1 now restricts dense and lexical ranking to paired
source and snapshot keys and their registered section IDs admitted by PostgreSQL. V1 cannot select a
market or language, so a labelled authored observation alone cannot
establish eligibility. Review rechecks freshness and exact content. The benchmark's exact
product-code, nested revision, language and family filters use the
disposable fixture projection. They do not establish that the existing
source projection stores those fields or applies them in its native route.
The controlled rerank tests check bounded requests, provider result
identity and reuse. Live provider accuracy, incremental rerank lift,
availability and billed cost are Gate A measurements.

### Separate live measurement on the Stage 3 queries

Using the nine long-form fixture documents with Voyage 4 Large (256
dimensions, separate document and query roles), both semantic queries
retrieved all three labels in total. Rerank 3 was given all seven eligible
RRF candidates per query, so promotion from below rank five was possible.
Before and after reranking, the two queries together had precision@5 of
0.30 and recall@5 of 1.0. The additional calls used 5,849 and 5,807 tokens
and took 328 and 261 ms respectively. At USD 0.05 per million tokens the
incremental list cost was USD 0.0005828. Two latency observations are
insufficient for a provider p95. The result supports keeping rerank opt-in.
The [earlier five-candidate measurement](https://github.com/iamaman11/alegria-site/issues/242#issuecomment-7809191348)
also tested short clauses. These provider calls are separate from the
offline runner, which never sends documents outside the configured Qdrant.

### Provider and index decisions

Supplier documentation was checked on 17 December 2026. The active
profiles are Voyage 4 Large, 4 and 4 Lite for general retrieval,
Voyage Code 4 for code, Voyage Context 4 for pre-chunked contextual
documents, Voyage Multimodal 3.5 and Rerank 3/3 Lite. The application pins
model, role, dimension and f32 output. Equal dimensions alone do not
establish compatibility. Context 4 permits 32K input tokens with manual
chunking. Multimodal 3.5 uses text and visual input within its 32K context,
and the implemented collection pins 1,024 dimensions. Rerank 3 allows up to
1,000 documents under the provider limits. The application uses its tighter
typed list, explicit tariff and no silent truncation. Batch documents
availability for Context 4 and general text 4 models. It lists earlier
rerank models and does not list Rerank 3 or Multimodal 3.5. Batch ingestion
needs an independently admitted async receipt and exact corpus readback
before any cutover.
[Lifecycle](https://docs.voyageai.com/docs/choose-a-model)
[Embeddings](https://docs.voyageai.com/docs/embeddings)
[Context](https://docs.voyageai.com/docs/contextualized-chunk-embeddings)
[Multimodal](https://docs.voyageai.com/docs/multimodal-embeddings)
[Rerank](https://docs.voyageai.com/docs/reranker)
[Batch](https://docs.voyageai.com/docs/batch-inference)

Public list prices used only for planning are USD 0.12 per million text
tokens for Voyage 4 Large and Context 4, 0.05 for Rerank 3, and 0.12 per
million text tokens plus 0.60 per billion pixels for Multimodal 3.5.
For example, 300 metered Rerank 3 tokens would cost USD 0.000015 at that
rate before discounts. Local runs used zero paid calls. Installed
operator tariffs and receipts determine the actual ceilings and usage.
[Pricing](https://docs.voyageai.com/docs/pricing)

| Qdrant capability | Evidence or decision |
| --- | --- |
| Native BM25 and RRF | BM25 matched the literal baseline on this fixture. On the fixed-vector corpus hybrid matched dense recall. The explicit hybrid route remains available for samples where lexical and semantic evidence complement each other. |
| Discovery | The real adapter regression excludes both examples and changes the ordering toward the positive context. Retrieval lift on the held-out user queries remains unmeasured. |
| Search Matrix | The real adapter checked complete symmetric coverage for 19 logical items, with 171 pairs, and composed 1,128 pairs over 48 items. Pure grouping remains available when the exact vectors are supplied. |
| Named vectors | A model/version migration benefits from separately addressable physical spaces and confirmed manifests today. Defer named vectors until a dual-profile test shows smaller operational overhead with equivalent rollback and latency. |
| Multivectors | The approved multimodal profile supplies one vector per item. Defer late interaction until an approved provider profile supplies multiple token vectors and an ablation shows a recall benefit. |
| Quantization and rescoring | The corpus is too small to measure memory or throughput under realistic load. Require a scale test for index size, p95 and recall loss before changing f32 storage. |
[Hybrid queries](https://qdrant.tech/documentation/search/hybrid-queries/)
[Indexes](https://qdrant.tech/documentation/manage-data/indexing/)
