# Alegria Automation

Этот каталог — верхнеуровневый контур экспертной верификации системы.
Он является source-of-truth для регламентов и проверок качества
и собирает единый отчёт консистентности.

Канонический вход:

- `automation/00_ENTRYPOINT.md`

Единая карта automation-контуров:

- `automation/PROJECT_NAVIGATION_MAP.md`
- `automation/LAYER_MAP.md`
- `automation/FSM_TYPED_PHASE_IMPERATIVE_PLAN.md`

## Что проверяется

- Плоская документация в `docs/` (без `docs/knowledge`, все active-docs в корне)
- Границы Python/Rust (runtime Python в `app/` отсутствует)
- Послойность Rust adapter-layer (`infrastructure/adapters/*` как единая точка внешних SDK)
- Purity `primitives = pure`
- Purity `services/temporal` (без raw DB logic и ad hoc JSON boundary)
- Layer dependency matrix (`contracts -> primitives/policies/seo_steps/infrastructure` запрещено и т.д.)
- Явные семейства runtime-типов `domain / storage / wire`
- JSON boundary policy (deny-by-default: JSON только на boundary/dynamic слоях)
- DomainError / retry taxonomy для Temporal runtime
- Execution ledger для идемпотентности каждого шага
- Metrics/SLO contract и fail-safe reconcile/DLQ
- Инварианты ingest и идемпотентность
- Контрактный контур proto (`contract_generate` / `contract_verify`)
- Базовая покрытость runtime-зависимостей в `requirements.txt` (Rust-first)
- Базовая готовность артефактов данных к ingest
- Прогресс миграции deterministic-слоя (HTML sections, facts extraction, quality gates) в Rust

## Быстрый запуск

```bash
bash automation/ci_verify.sh
```

Отчёт сохраняется в:

- `automation/reports/consistency_report.json`

Регламент и критерии GO/NO-GO:

- `automation/INTEGRITY_RUNBOOK.md`

## Точечный запуск

```bash
python3 automation/check_expert_consistency.py --report-json automation/reports/consistency_report.json
```

С запуском встроенных check'ов:

```bash
python3 automation/check_expert_consistency.py \
  --run-boundary \
  --run-rust-adapters \
  --run-invariants \
  --report-json automation/reports/consistency_report.json
```

## Операционный режим

Быстрый аудит (локально, без тяжёлых прогонов):

```bash
bash automation/audit.sh fast
```

Полный аудит (все проверки + rust check):

```bash
bash automation/audit.sh full
```

## Контроль миграции Python -> Rust

Проверка строгой послойности adapter-layer:

```bash
python3 automation/check_rust_adapter_boundaries.py
python3 automation/check_rust_layer_isolation.py
python3 automation/check_primitives_purity.py
python3 automation/check_temporal_runtime_purity.py
python3 automation/check_layer_dependency_matrix.py
python3 automation/check_runtime_type_families.py
```

Проверка структуры документации:

```bash
python3 automation/check_docs_layout.py
```

Проверка JSON boundary policy:

```bash
python3 automation/check_json_boundary_policy.py
python3 automation/check_seo_steps_external_sdk_ban.py
python3 automation/check_services_temporal_boundary.py
```

Проверка error/runtime discipline:

```bash
python3 automation/check_domain_error_usage.py
python3 automation/check_step_execution_contract.py
python3 automation/check_step_contract_completeness.py
python3 automation/check_metrics_contract.py
python3 automation/check_reconcile_failsafe.py
python3 automation/smoke_broken_schema_to_dlq.py
python3 automation/smoke_exhausted_retry_to_dlq.py
python3 automation/smoke_stale_outbox_reclaim.py
python3 automation/smoke_pending_hitl_not_failure.py

Поведенческий fail-safe gate:

```bash
bash automation/fail_safe_behavioral_gate.sh
```
```

Проверка proto-контрактов:

```bash
bash automation/contract_generate.sh
bash automation/contract_verify.sh
```

Проверка контракта миграции (progress mode, Rust CLI):

```bash
cargo run -q --manifest-path app/rust/services/cli_tools/Cargo.toml -- \
  check-rust-migration-contract \
  --root . \
  --report-json automation/reports/rust_migration_contract.rust.json
```

Жёсткий gate перед удалением Python реализации (strict mode, Rust CLI):

```bash
cargo run -q --manifest-path app/rust/services/cli_tools/Cargo.toml -- \
  check-rust-migration-contract \
  --root . \
  --strict \
  --report-json automation/reports/rust_migration_contract.strict.rust.json
```

Проверка parity для `kb/fact_verifier.py` (R4 gate, Rust CLI):

```bash
cargo run -q --manifest-path app/rust/services/cli_tools/Cargo.toml -- \
  check-fact-verifier-parity \
  --root . \
  --report-json automation/reports/fact_verifier_parity.rust.json
```

### Explicit public Web acceptance (Gate A)

In the existing **ci** workflow, choose `public-web-acceptance` and the
branch to test, and set `expected_source_sha` to that branch's exact 40-character
commit SHA. Alternatively add the `public-web-acceptance` label to a PR from
this repository targeting `main` before its next push. The same optional job
runs against the exact PR merge checkout and records both the PR head and
tested source tree. No label event or separate workflow is needed. A manual
dispatch rejects a moved source before compiling. Both modes use disposable
PostgreSQL and Temporal and the existing native Web and raw registration owners;
only bounded public HTTPS to example.org is authorized. It does not use a paid
provider, credentials, an endpoint substitution, or a production database.

The exact ignored test must complete with one test passed and must produce the
three canonical operation IDs' positive Child/SQL/Replay observations. The
`public-web-acceptance-<sha>` artifact contains bounded per-operation evidence.
This is real public-network CI evidence, not deployed-user acceptance. External
egress failures are visible failures; do not retry an uncertain effect inside the
owner or mark it accepted. The explicit mode is outside mandatory PR CI.

### Explicit paid DataForSEO / SERP acceptance (Gate A)

The existing DataForSEO native E2E retains its unpaid fixture and budget-denial
cases. The separate ignored test
`tests::live_paid_dataforseo_and_independent_serp_persist` reuses that same
native setup and adds a single real standard query, followed by an independent
PostgreSQL SERP Start. The paid test is never selected by ordinary CI.

Run only after the account owner authorizes the one paid query and verifies the
standard page tariff. Provide the exact-source Temporal, PG and DataForSEO
binaries using the existing integration environment; mount a private regular
`login:password` file (0400/0600), set
`CI_DATAFORSEO_PAID_CREDENTIALS_FILE` to its absolute path,
`CI_DATAFORSEO_STANDARD_PAGE_CEILING_USD_MICROS` to the verified ceiling
(1–100000 USD micros), and explicitly set `CI_DATAFORSEO_PAID_AUTHORIZED=true`.
The fixed fixture grants one provider request with a 100000 USD-micros (USD 0.10)
budget. Do not retry an uncertain paid task by starting the test again.

From app/rust, with the existing isolated root-catalog prerequisites:

```sh
cargo test --locked -p integration_qdrant_temporal_e2e --features e2e --lib \
  tests::live_paid_dataforseo_and_independent_serp_persist -- --ignored --exact --nocapture
```

A positive result requires actual provider cost and immutable task/receipt,
independent Child result, actual History Replay, and a distinct SERP snapshot
Start that verifies the source against SQL and Temporal. This is native
integration evidence, not acceptance of an installed user environment.

### Explicit paid Knowledge Vector acceptance (Gate A)

The existing unadmitted native test remains in mandatory CI. The ignored
`tests::live_paid_knowledge_vector_independent_search` shares its exact owner,
catalog, query and Temporal setup. Only after explicit authorization, it
provisions isolated SQL roles and an existing one-use grant, binds the actual
server Start and requests one text ("passport") with at most one embedding
and one rerank. The tariff maximum is at most 100000 USD micros ($0.10).

Provide the existing exact-source generic parent and vector worker binaries and
root-catalog prerequisites, an independently prepared disposable Qdrant
collection on loopback with compatible vectors and an expected canonical key,
and an operator-mounted private Voyage API key file. Set
`CI_KNOWLEDGE_VECTOR_PAID_AUTHORIZED=true`,
`CI_KNOWLEDGE_VECTOR_VOYAGE_KEY_FILE`,
`CI_KNOWLEDGE_VECTOR_QDRANT_URL`,
`CI_KNOWLEDGE_VECTOR_COLLECTION`,
`CI_KNOWLEDGE_VECTOR_EXPECTED_CANONICAL_KEY`,
`CI_KNOWLEDGE_VECTOR_EMBEDDING_MODEL`,
`CI_KNOWLEDGE_VECTOR_RERANK_MODEL`,
`CI_KNOWLEDGE_VECTOR_EMBEDDING_TOKEN_LIMIT`,
`CI_KNOWLEDGE_VECTOR_RERANK_TOKEN_LIMIT`,
`CI_KNOWLEDGE_VECTOR_EMBEDDING_RATE` and
`CI_KNOWLEDGE_VECTOR_RERANK_RATE` (rates in USD micros per million tokens).
The test does not write to Qdrant or create its vectors. The collection must
already contain compatible test vectors and canonical payloads; do not point
at a production collection.

```sh
cargo test --locked -p integration_pg_v3_e2e --features e2e --lib \
  tests::live_paid_knowledge_vector_independent_search -- --ignored --exact --nocapture
```

Success requires a genuine reranked expected candidate, exact SQL result
bytes and usage, independent Child readback, both native History Replays.
Do not start a second paid test after an uncertain result.

### Publishing external-effect refusal (Gate A)

The existing native CMS/Publishing PG V3 test exercises an authentic
release admission and grant with the unconfigured production Cloudflare
adapter, before changing the approved CMS revision. The independent delivery
Start must produce `delivery_unavailable`, no delivery reservation, no public
pointer or additional release files and no success receipt. Both actual native
Children replay; refusal cases also replay their validation Child. This is
negative integration evidence only, not a successful deployment or a claim of
live Publishing acceptance. The production delivery binding is unchanged.

### Native Publishing positive transaction core (Gate A)

The mandatory `publishing_a17_` suite retains the legacy delivery fault
regression and runs an independent native-core case: two CMS-approved
revisions, actual canonical PG receipts and immutable releases, the existing
isolated loopback HTTP delivery port, verification denial and successful
readback, and explicit restoration of the verified predecessor. The new
case exercises production transaction functions, not the Temporal Activity
or a Cloudflare upload; its evidence marker deliberately says `no_temporal`.
No alternate runtime provider binding is installed. A live provider and
independent native Temporal success remain separate acceptance prerequisites.

### Editorial ED-02 independent evidence and replay (Gate A)

The mandatory PG V3 editorial shard checks the actual restricted evidence
reader against an existing independently committed Truth fixture, source
policy revocation and foreign/privileged reader denial, exact request and
integer budget preparation, and a deterministic strict response envelope.
This is not a real provider response, paid grant or successful Temporal Start.
The existing native unadmitted ED-02 test also reads the separate ValidateOnly
Child and replays both native Histories with no credentials. No provider
endpoint override, paid POST or new production route is introduced.

The ED-02 PG fixture also seals a one-node plan, creates the exact bounded
business/approval/grant records through separate restricted LOGINs, rejects
reservation before admission, verifies independent issuance readback,
rejects changed evidence/hash/cost and conflicting roles, persists the exact
admission and reserves once. Source revocation invalidates the SQL evidence
predicate used at first send. No Start is requested and attempts/receipts
remain empty. This is admission-only evidence, not live provider acceptance.

The subsequent ED-02 native Start fixture extends the exact SQL admission
with the real build-pinned editorial owner, actual Temporal Start bytes and
independent governance/Start confirmation. An explicitly empty bearer must
fail at transport preparation after History and admission checks and before
send preclaim. Both native Child Histories are read and replayed; attempts
and receipts remain empty. No provider request, endpoint override, or
positive live effect is claimed. Historical admission-only evidence remains
separately identified.

### Explicit live Editorial ED-02 acceptance

The ignored `tests::live_paid_editorial_independent_generate` shares the
mandatory Truth/Editorial PostgreSQL and Temporal fixture. It executes one
independent ED-02 Start with existing restricted issuer/owner roles and a
single native provider send. The verified source and page are disposable
synthetic CI fixture data, not a production site or actual visa advice.
Mandatory CI always supplies an empty bearer even if a key file is present.
Only explicit invocation of this ignored test and the authorization flag
can select the positive path. No endpoint override, fallback or resend.

Provide the existing exact-source generic parent, PG and Editorial worker
binaries and root-catalog prerequisites, then the operator's private
absolute OpenAI key file and independently verified pinned model tariff:

- `CI_EDITORIAL_PAID_AUTHORIZED=true`
- `CI_EDITORIAL_OPENAI_KEY_FILE`
- `CI_EDITORIAL_OPENAI_MODEL` (exact response model, not an alias)
- `CI_EDITORIAL_MAX_CONTEXT_TOKENS` (verified conservative model limit)
- `CI_EDITORIAL_MAX_OUTPUT_TOKENS`
- `CI_EDITORIAL_INPUT_RATE`, `CI_EDITORIAL_OUTPUT_RATE` (USD micros per million tokens)

The computed maximum is at most 100000 USD micros ($0.10), with one send.
No test runs automatically with live credentials. After an uncertain or
failed paid call inspect its durable attempt/receipt and do not resubmit.
The positive test compares actual response, usage, canonical draft, owner
receipt and exact SQL bytes, checks one committed attempt/receipt, and
independently reads and replays both native Child Histories. The test only
passes if the real provider returns the strict supported response contract.

```sh
cargo test --locked -p integration_pg_v3_e2e --features e2e --lib \\
  tests::live_paid_editorial_independent_generate -- --ignored --exact --nocapture
```

### Publishing: canonical Cloudflare adapter preflight and real acceptance

The existing mandatory `publishing_a17_native_core_delivery_verification_and_rollback`
scenario passes each actual immutable native release (two deliveries and the
restored predecessor) to `deploy_seo_static_cloudflare.py` without `--deploy`
and without credentials. The preflight checks the exact dedicated origin,
immutable marker, manifest, complete route set and public-only asset extraction
using the existing deployment adapter. Loopback HTTP and offline preflight are
not real Cloudflare deployment or positive native Temporal Start evidence.
The staging Worker explicitly forbids publishing synthetic test fixtures.
Follow the real independent acceptance procedure in
`infra/cloudflare/seo-static/README.md` on actual expert-approved revisions.

### CI critical-path partition (full run #1311)

Full CI #1311 measured 426s wall time, with 174s independent-owner Cargo
build and 104.34s for five serial PG editorial/CMS/site-planning tests on one
runner. The same 17 mandatory PG V3 effect tests now execute once each across
six effect shards (plus the existing PG Temporal shard). PR #200 required
312s in the serial CMS and planning test step. Two independent fixtures
now run on separate runners, `pg_effect_cms_planning` for CMS and monitoring
and `pg_effect_site_plan` for Site Plan and physical Astro checks. Both
receive the planning owner, Astro and Chromium. The CDP test runs once on
the latter runner. Public browser opt-ins remain on the CMS runner.
Editorial retains Manual, Automatic and Truth review. Source suite,
exact test inventory, expected counts, artifact SHA/size checks and root-owned
catalog fencing remain unchanged. The full physical matrix still runs all 79
checks including optional Truth certification when selected.

Historical Qdrant/Temporal E2E installs only its own harness, Qdrant effect
worker and legacy parent; it no longer waits for unrelated architecture
compilation. The architecture job remains mandatory at the final gate.
The critical-path report uses those exact three predecessors. Measure the
new full CI before claiming improvement or the <=180s target.

### Trusted-main cache warming for physical E2E packages

CI #1313 (389s) proved the balanced PG shards (51.03s and 68.76s) and
reported only 105/425 Rust compiler object hits (24.71%) in the architecture
job. The prior warmer built the historical integration_harness for every
selected native suite, although the current suite registry selects physically
independent packages. The accepted-main warmer now derives the package and
feature graph from each exact selected suite command, validates the library
target using Cargo metadata and builds each distinct library separately. It
never links test or Worker executables or merges unrelated feature graphs.
Changes to the prime algorithm trigger a trusted-main warm-up themselves;
ordinary CI-only/test fixture changes still do not. This is library-object
warming, not evidence that every dev-dependency or runtime-only feature has
identical cache keys. Read-only PRs, the single trusted-main writer and full
mandatory CI gate remain unchanged. Actual subsequent PR cache hits and
wall time must be measured; the accepted-main warm-up itself may take longer.

### Complete physical E2E critical-path measurement

The first trusted-main warm-up in CI #1316 completed eight Cargo graphs,
449/449 cache writes, zero unexpected errors, in 634 seconds. This is not a
PR speed measurement. The pre-warm CI #1315 took 382 seconds. Its late PG
Editorial and Acquisition runners show why the diagnostic must cover all
physical shards, not just selected historical paths. The critical-path
report now derives every runner/shard from the canonical partition, verifies
the actual workflow prerequisites and successful live steps, and retains
existing route labels. Skipped shards are never timing evidence. No job,
test, compiler graph, cache policy or acceptance gate is changed here. The
next full CI is the first post-warm measurement; its outcome is not assumed.

### Independent Acquisition and Grant/Composition physical runners

Post-warm CI #1317 passed in 398s (pre-warm #1315: 382s). The last
Acquisition runner took 86s, including successive native suites of 24.54s,
14.01s and 4.14s. Architecture compilation and publication took 259s.
Separate the two Acquisition tests from the grant and mixed-pure tests on
existing independent matrix runners. Both reuse the same SHA-attested
harness and runtime owners. Only the grant/composition shard needs Node and
the MCP loopback dependencies and the additional grant/pure-owner artifacts.
All original four tests and exact suite counts remain mandatory; no new
compiler or runtime service. The full timing reporter automatically follows
the canonical partition. Measure the next full run before claiming speedup.

### Independent full native owner compiler graphs

#175 accepted after full CI #1320. Full native E2E now uses two mandatory
concurrent compiler jobs rather than building ten owner/issuer packages in
architecture-and-rust. Four pure owner packages resolve Cargo features
separately from four effect owners and two SQL issuer packages. The existing
Acquisition artifact is split into distinct digest-checked owner and issuer
bundles; only Acquisition and grant/composition download the SQL issuer.
The architecture policy/scoped Cargo check remains mandatory, as do the
new exact-source producer jobs on full impact. Both producers restore the
read-only shared compiler cache, never write it. All existing E2E shards,
filters, and test counts remain unchanged. The PG application matrix waits
only for the effect producer; the modern Temporal and PG effect matrices
still wait for both producers because GitHub needs applies to a whole job,
not its matrix entries. Measure before further consumer partitioning.
No claim of a three-minute CI until the exact full run is accepted.

### Full workspace default test graph partition

Accepted #1323: 356s, architecture 31s, pure 122s, effects 175s;
Verify 311s (Cargo test compile 268s). Split default package tests into
existing crates and services directory owners. Both derive the complete
partition from locked Cargo metadata, reject unknown locations, duplicate
or omitted packages, and execute all default test target kinds for their
selected packages with no test-name or target filters. The two Cargo
resolutions intentionally no longer unify all workspace default features.
The explicit comprehensive workflow retains the original workspace-wide
feature-unified test command. Compare actual test counts and timings before
accepting the new full CI shape (#1323 Verify log: 130 libtest result rows,
1273 passed, 1 ignored, 0 filtered; verify exact named test coverage too); Cargo timing reports are retained for both
package groups. No new application packages or cache writers.

### Independent PG operator and direct Activity shards

#177 accepted after #1328 exact named test/status multiset matched #1323:
925 crate + 348 service passes, one retained ignore. Full elapsed 371s vs
356s; workspace compilation shortened but historical binary graph remained
critical. Separate existing pg_temporal and pg_effect_admission shards
from live PG matrix without adding physical test slots. Their exact-source
PG harness and v3 binary bundle are sufficient; the admission shard uses
only the native PG operator, not the historical parent or effect providers.
Scoped suite retains its full artifact requirements. Live shards retain all
previous prerequisite binaries; historical History/Publishing checks are
not rewritten. All 17 PG effect and one direct Activity tests remain gated.
Measure actual timing and coverage, no speed claim before green CI.
