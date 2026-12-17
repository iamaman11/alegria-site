# Experimental admitted Qdrant keyword projection V1 — NO-GO

This is a **second real provider-mutation pilot with a new V7 native Temporal
child route**, not an accepted generalized business-operation executor and
**not a production cutover**. Legacy V3/V4/V5 Workflow Histories and the
canonical Outbox dispatcher remain unchanged.

## Precisely what is implemented

- `20261125_0010_qdrant_projection_operator_ledger.sql` plus forward-only
  `20261125_0012_qdrant_projection_immutable_receipts_and_revocation.sql`
  and the matching fresh-install `schema.sql` define three PostgreSQL
  relations: immutable operator command authority, durable RPC-attempt
  uncertainty barriers, and append-only receipts.
- Each admission binds exact serialized command bytes (SHA-256), a real run,
  immutable tenant/context ownership, keyword and parent/child Temporal
  identities. The opt-in V7 operator now independently retrieves **both exact
  server Histories** and proves the reciprocal parent initiation/start pair,
  child server-origin parent identity, task queues and typed commands before
  inserting this immutable row. The PostgreSQL LOGIN must be provisioned for
  that tenant; no untrusted tenant GUC is accepted.
- The typed Rust boundary admits only a single operation:
  `seo_keyword_clusters_4`/`keyword_cluster` with a 1024-dimensional finite,
  nonzero cosine vector and fixed tenant provenance fields. Neither endpoint,
  arbitrary collection, SQL statement nor Workflow Type is caller-supplied.
- Before the first HTTP/gRPC Qdrant write, PostgreSQL durably inserts an
  `uncertain` attempt. The Qdrant point UUID equals the immutable admission
  UUID. The `(tenant, context, keyword)` key admits **one** immutable effect,
  preventing later revisions from silently overwriting earlier effects.
- An attempt remains permanently `uncertain`: SQL no longer mutates its state
  to `confirmed`. Confirmation is **derived from an independently persisted,
  append-only receipt**. This applies to newly written attempts without
  rewriting or discarding historical V6 `confirmed` rows. Even an
  accidentally overgranted worker cannot `UPDATE` or `DELETE` attempts or
  receipts to reopen a provider RPC or hide its previous outcome.
- Before the first attempt, the *same authenticated, tenant-bound issuer LOGIN*
  may revoke an admission exactly once. The database enforces a monotonic
  NULL-to-server-timestamp `revoked_at` transition and rejects all other
  authority-field changes, wrong issuer, and repeated revocations. An
  operator must receive specifically audited `SELECT` and `UPDATE` rights
  to revoke; the migration grants neither production role automatically.
  Admission-row locking serializes revocation against `begin`: a revocation
  that wins prevents the RPC, but **revocation after `begin` cannot cancel an
  already-started provider effect**. Such an effect must still be reconciled
  with an immutable receipt after exact provider readback.
- After the real provider upsert, a separate Qdrant REST retrieval compares
  **all 1024 cosine-normalized float coordinates** within documented Qdrant
  f32 arithmetic tolerance (absolute `1e-5`) and the **exact provider
  payload**, including the approved original-command SHA-256. Qdrant's Cosine
  distance normalizes the stored vector; raw input float equality would
  produce false mismatches. Only then does
  the dedicated PostgreSQL function insert a durable receipt. A successful
  write followed by a failed receipt stays uncertain; a later call may
  **read back and reconcile**, but cannot automatically issue another write.
- A container-backed PG + Qdrant E2E exercises SQL receipt failure *after*
  real Qdrant success, independently checks the Qdrant REST point and gRPC
  vector search, repairs the SQL receipt without replay, rejects cross-tenant
  access, rejects direct wrong-tenant/same-issuer SECURITY DEFINER calls,
  tests revoke-before-begin, and checks an intentionally overgranted worker
  cannot erase or rewrite the receipt/attempt ledger. An `uncertain` write
  with a missing remote point is never retried automatically.
- V7 adds `AlegriaQdrantProjectionDagV1Workflow` on the provider-free parent
  queue `alegria-qdrant-dag-v1`, and a separate
  `temporal_qdrant_effects` executable registering
  `QdrantKeywordProjectionV1Workflow` on `alegria-qdrant-command-v1`
  plus the actual Qdrant Activity on `alegria-qdrant-effects-v1`. A dedicated
  operator CLI performs the two-History proof and signals the child only
  after committing admission. A new isolated four-container E2E covers
  Temporal + PostgreSQL + Qdrant source, provider readback, status-race
  denial and an independently authenticated operator. The E2E is **authored
  but must pass authoritative Rust CI** before this route counts as proven.
- The native Qdrant process now links the narrow `qdrant_effects_core` crate,
  not graph/Voyage-linked legacy `projection_delivery`. The latter reexports
  the old public path for compatibility.

## Explicit production blockers

1. **Native V7 Temporal code is not yet independently accepted.** The new
   parent/child server-History operator, replay routes and full-stack E2E
   require clean locked Cargo builds, genuine live integration and offline
   History replay. The V7 typed parent sequences **Qdrant commands only**;
   it does not yet compose arbitrary PG V5 and Qdrant owners in the same DAG.
   The earlier V6 direct-SQL pilot remains test-only and makes no independent
   claim of Temporal provenance.
2. **Trust boundary of `confirm_qdrant_projection_v1`:** PostgreSQL cannot
   independently query Qdrant. A trusted dedicated worker must perform exact
   provider readback and only then invoke `confirm`. The `TRUE` SQL value is
   **not** independent provider attestation. A compromised role able to call
   `confirm` could lie. This migration deliberately grants **no** `EXECUTE`
   privilege to any application role.
3. A possible late Qdrant write after a timeout makes a missing readback
   ambiguous. The attempt must remain `uncertain` and requires manual
   resolution; there is intentionally no automatic resend or silent expiry.
   The one-shot business key cannot be reused while this ambiguity remains.
4. The vector is operator-supplied and not yet bound to an independently
   attested embedding/Truth revision. No durable source snapshot or
   compensating delete for provider corruption has been proven.
5. PostgreSQL superusers and table owners can bypass tenant RLS, as with the
   existing V5 rollout. Dedicated least-privilege LOGINs, operational audit,
   historical migration and physical service isolation are not complete.

## Opt-in / fail-closed controls

- The executor refuses operation unless
  `ALEGRIA_EXPERIMENTAL_QDRANT_PROJECTION_V1=1`.
- The native Worker additionally requires
  `ALEGRIA_ENABLE_QDRANT_EFFECT_V1=true`, a dedicated tenant-bound PostgreSQL
  secret, and two distinct pinned Temporal Task Queues. Independent operator
  issuance additionally requires `ALEGRIA_ENABLE_QDRANT_EFFECT_OPERATOR_V1=true`
  and a **separate** tenant-bound operator PostgreSQL secret.
- Newly created admission tables and both SQL functions revoke PUBLIC access.
  There is **no** production worker grant, production cutover or ingress route.
  The new Workflow registrations exist only on explicitly opt-in separate
  queues. A DBA can provision **separate** tenant-bound operator and executor
  LOGINs in a disposable environment for the pilot.
- Never infer that a `confirmed` SQL row alone proves live Qdrant state. The
  Rust executor rechecks the provider's exact current bytes on every return,
  including repeated completed calls.

## Next required P0 step

Pass the new real Temporal + PostgreSQL + Qdrant E2E and SDK History replay in
CI, independently verify the operator's History proof, then introduce a
new versioned **mixed PG/Qdrant operation DAG** with proven ordered and
concurrent branches, Truth revision fencing, and tenant-denied cases. Until
those checks pass #94 remains **NO-GO** and PR #95 remains **Draft**.

## Stage 3 scoped reads for #242

Install `20261217_0014_stage3_retrieval.sql` before updating the catalog
and owners. Grant `EXECUTE` on
`pipeline.review_source_search_v2(uuid,text,bytea,bytea,text)` to the
tenant-bound knowledge reader. Grant `EXECUTE` on
`pipeline.authorize_scoped_entity_vectors_v2(uuid,text,bytea,bytea,text)`
and `pipeline.authorize_scoped_multimodal_search_v2(uuid,text,bytea,bytea,text)`
to the tenant-bound vector owner. The installed topic policy must explicitly
allow `qdrant.knowledge.vector_candidates.search` for the dictionary read.
Multimodal and source-matrix V2 use the existing topic policy effects.
Use confirmed manifests, the exact typed catalog and the normal Temporal
owner. The migration keeps PostgreSQL analysis readback on the existing
immutable full report, so both versions remain readable.

Build any replacement dictionary collection alongside its previous
profile. The V2 name is
`knowledge_entity_dictionary_v2_<voyage-model>_<dimension>` with one unnamed
float32 cosine vector. Use exact keyword indexes for `tenant_id`,
`site_key`, `topic_key`, `dictionary_revision`, `model`, `dimension`,
`mode`, `status` and `canonical_key`. Project only assets from the
authorized dictionary revision and use repeatable point IDs. The owner
requires the dictionary revision and confirmed compatible query reference.
Legacy `kb_canonical_4` points lack the V2 scope and revision contract.
Rebuild V2 points from the versioned dictionary before offering this
operation to editors.

Compare expected and physical counts in each partition, repeat the same
projection to verify stable identities, and read the cross-site, old
revision and withdrawn negatives before enabling the V2 catalog. With both
revisions available, verify the newer revision before switching the
revision selected by the application. Roll back by selecting the verified
prior revision and its compatible query profile. The branch does not ship a
dictionary rebuild or an alias-switching operator. Apply this runbook to a
disposable corpus first. Keep text/BM25 available while a new profile is
loading, and require a separate authorized provider budget to produce new
embeddings. See the [benchmark and acceptance limits](V6_Voyage_Retrieval_Policy.md#stage-3-retrieval-evidence-for-242).

### Stage 3 — допуск редакций до ранжирования

Перед обновлением knowledge_vector применить миграцию
`20261217_0015_stage3_search_scope.sql` и выдать только роли владельца
EXECUTE на `pipeline.source_text_scope_v1(uuid,text,bytea,bytea,text)` и
`pipeline.source_vector_scope_v1(uuid,text,bytea,text,text,bytea,boolean)`.
Внутренняя `pipeline.search_revisions_v1` остаётся закрытой.
Авторизация проверяется внутри обеих точек входа. Для текущей выдачи
нужны действующая политика, TTL и единственная последняя редакция.
Предел составляет 1024 записи каталога до фильтрации. Превышение вызывает
отказ без частичной выдачи. Пустой допуск исключает все точки.
Для каждой пары source_key и snapshot_ref PostgreSQL возвращает section_ids.
У авторских материалов номера начинаются с нуля и ограничены section_count.
У загруженных страниц разрешены только разделы из квитанции регистрации.
Один фильтр ограничивает Dense, BM25 и обе ветви RRF. При обновлении
раннего стенда этой ветки с двухколоночным результатом пересоздайте
изолированный стенд из baseline. Старый результат несовместим с новым
владельцем. Не применяйте повторно миграцию к существующей базе.
Инспекция продолжает считать физические точки. Повторная проверка в PG
обязательна для точного текста и изменений между чтением и выдачей.
Это не фильтр товарного кода, языка или семейства документов.
