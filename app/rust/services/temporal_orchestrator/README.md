# Native generic Temporal operation DAG orchestrator

The **default binary** registers only the generic, owner-neutral operation DAG
parents (`AlegriaOperationDagV1Workflow` and
`AlegriaOperationDagV2Workflow`). It depends on `operation_protocol` and the
official Temporal SDK, **not** `seo_application` or `temporal_gateway`.
It holds no provider credentials and registers no Activities. Each owner runs
its typed child Workflow on an independent Task Queue.

Historical PureV3, admitted-effect V4/V5 Workflows and their replay remain
available only when explicitly built with `--features legacy-workflows`.
The frozen Qdrant V1 parent is separately gated by
`--features legacy-qdrant-v1`. Those binary features preserve existing
History/Workflow Types; they do not authorize production cutover.

## Generic operation DAG

`AlegriaOperationDagV1Workflow` on `alegria-operation-dag-v1` accepts one
`OperationDagRunV6` with an immutable `ExecutionPlan`, admitted external
artifacts, versioned generic owner commands, and a pinned route snapshot.
**No** PostgreSQL/Qdrant/Neo4j DTO, SDK, queue, Workflow Type, owner-specific
switch or built-in pure-operation registry participates in this new parent.
The DAG alone defines the operations, checked inputs, Produced bindings and
execution order. V1 is intentionally serial; V2 on the distinct
`alegria-operation-dag-v2` queue performs typed owner-local validation before
starting bounded waves of independent child Workflows.
The canonical business run UUID remains `OperationDagRunV6.plan.scope.run_id`;
the actual parent Temporal Workflow ID must be
`alegria-operation-dag-v1-{business_run_uuid}`. Temporal's separately
server-issued **Run ID** is taken exclusively from the SDK context and is
attested through reciprocal parent/child Histories. It is never substituted
with a business identifier or claimed manifest value.

Every owner — including an owner of a pure transformation — registers the
**same** native Temporal child Workflow Type
`AlegriaOwnerOperationV1Workflow` with the strongly typed SDK boundary
`OwnerInvocationV1 → OwnerResultV1`, but on its **own Task Queue** with its
own credentials, typed Rust decoder, Activities and operator admission for
effects. The generic parent learns the child Task Queue only from a trusted
deployment catalog, never from a caller's manifest. Owner output artifact
port/schema/scope/provenance and checked dispatch identity are validated
before the actual Produced payload becomes input to the next node; each
downstream owner must decode its own concrete Rust input before effects.

`TEMPORAL_OPERATION_DAG_CATALOG_PATH` must name a root-owned, non-group/world
writable, symlink-free **regular file under `/etc/alegria/`**, with root-owned
non-group/world-writable ancestor directories, at most 1 MiB. An operator
installs the versioned JSON file (schema_revision 1, entries of `contract`
and `route`) at deployment time. Its routes are loaded once per process and
every Start History's `pinned_routes` must **exactly** match the registered
catalog subset. A missing, forged or changed route fails closed; no dynamic
unvalidated workflow routing is available. The catalog's asserted `build_id`
does **not** itself instruct Temporal to target a matching Worker Deployment
version; real owner Worker Versioning/routing evidence remains a separate
production requirement.

The provider-free `trusted_owner_catalog` loader is now shared by the Temporal
orchestrator and siteArchitect MCP/CLI. Catalog `schema_revision: 2` requires an
additional `parameter_schema` JSON object for each entry, exposed for typed
ChatGPT authoring but **never** treated as runtime admission. Historical v1
catalogs remain valid for pinned Temporal routes without authoring parameters.
The trust path and root-ownership checks are identical; operator-installed
catalog changes require process restart, not a rebuild of the DAG parent.

In a disposable GitHub Actions E2E runner, install the *actual* trusted file
with root privileges and exercise the production trust path. There is no
environment-variable bypass:

```sh
sudo install -d -o root -g root -m 0755 /etc/alegria
sudo install -o root -g root -m 0644 validated-owner-catalog.json \
  /etc/alegria/owner-routes-v1.json
export TEMPORAL_OPERATION_DAG_CATALOG_PATH=/etc/alegria/owner-routes-v1.json
```

The JSON has `schema_revision: 1` and an `entries` array of objects with
`contract` and `route` fields. Generate each contract from its owner-declared
`OperationContract` and derive `route.contract_hash` from `fingerprint()`.
Routes pin the operation, owner, shared Workflow Type, owner-specific Task
Queue and asserted owner build ID. The run's `pinned_routes` must exactly
equal the trusted catalog's sorted snapshot for its operations.

## Direct native pure operations and typed recipes, without per-step grants

The generic Temporal orchestrator also has a **local-only**, opt-in command
`--run-pure-one`. It accepts a bounded JSON object on stdin, selects the exact
installed zero-effect operation and starts the existing V2 parent plus native
owner ValidateOnly/Child Workflows. Concrete owner DTO decoding stays with the
owner. There is no SQL connection, Cloudflare Access authentication, approval,
one-use grant, business-root issuer, policy selection or per-input Rust build.
The caller cannot provide a tenant, route, command, provider, budget or effect.

With a trusted catalog already installed and the pure orchestrator and chosen
owner workers already running, a local operator can issue different inputs to
the **same compiled binary**:

```sh
export ALEGRIA_ENABLE_SITE_ARCHITECT_DIRECT_PURE=true
export SITE_ARCHITECT_DIRECT_PURE_TENANT_ID=sitearch-pilot
export TEMPORAL_OPERATION_DAG_CATALOG_PATH=/etc/alegria/owner-routes-v1.json
export TEMPORAL_URL=http://temporal:7233
export TEMPORAL_NAMESPACE=default
printf '%s\n' '{"operation":{"id":"semantic.entity_spans","revision":1},"input":{"section_id":"s1","raw_text":"one EUR"}}' \
  | temporal_orchestrator --run-pure-one
```

A closed native transport may set the optional
`SITE_ARCHITECT_DIRECT_PURE_REQUEST_ID=<canonical UUIDv4>` before launch.
This changes **only** the stable Temporal correlation/lookup ID, never the
tenant, authorization, route or resource budget. It lets an external process
print the ID before Docker exec, which otherwise loses stderr on timeout.
The command still rejects duplicate Workflow IDs and never retries a Start.

The command returns a canonical request UUID, actual Temporal parent Workflow
and server Run IDs, and a typed `OperationDagReceiptV1` once the Workflow
completes. This is a Temporal result, not an independently attested History or
an automatically trusted external source. A connection error or lost Start
acknowledgement never causes an automatic retry.

The `pure_application` module owns typed pure commands, checked preparation,
native Temporal connection configuration, execution and read-only History
observation. `direct_pure` is the stdin/stdout adapter: it reads trusted
environment configuration, decodes bounded JSON (rejecting duplicate keys),
and serializes the existing reply shape. Only a private-field
`PreparedPureRun` can enter the application executor; the Workflow ID
comes from its checked plan scope. Transport adapters do not choose a route
or directly Start Temporal. The application preserves owner-unverified
status; this refactor does not claim independent owner receipt attestation.

Worker-only configuration, exclusive mode selection, frozen historical queues,
and Workflow registration are isolated in `src/worker_config.rs`. Its
existing regression tests move with the implementation; live mode flags,
queue names, worker versioning and replay compatibility are unchanged.
`main.rs` is the process entrypoint and command dispatch.

The native application validates its installed tenant into `TenantId`
before compiling or reading History. Read, compare and cancellation share
one installed runtime context (tenant and Temporal endpoint), independent
of the catalog file. All stdin commands share one bounded reader; the
existing single/recipe-specific JSON limits and schemas remain unchanged.

The installed `PureApplication` holds a single immutable trusted owner
catalog snapshot and validated tenant. The same snapshot provides
discovery and compiles execution plans; it never creates routes from
schema-only declarations. `RequestId` validates canonical UUIDv4 once.
Native discovery and structural validation need no Temporal connection:

- `--list-pure-operations`: typed contract and readiness declarations;
  pinned schemas/routes never imply that the owner is running or verified.
- `--get-pure-operation`: read one operation revision using a bounded JSON
  OperationRef on stdin (for example `{"id":"semantic.entity_spans","revision":1}`).
- `--validate-pure-one` / `--validate-pure-recipe`: same bounded stdin and
  compiler as the corresponding execution commands. Returns plan hash,
  step count, `owner_dto_validated: false`, `execution_started: false`.

Use the existing enable, tenant and installed catalog environment variables.
History readback needs the validated Temporal endpoint, installed tenant and
request ID, but not the catalog file, so a missing catalog cannot prevent
reconciliation of a previous Start. Every observed Start must match the
request and tenant, native pure parent type/queue, canonical plan hash and
zero-effect scope. `--cancel-pure-run` uses that same observation, then
requests cancellation of the exact server Run ID only when it was observed
running. The response is `cancel_requested`, not terminal proof; observe
the original run again to verify its final status. Never retry an uncertain
cancel automatically. Application errors expose a safe stage/code/next_action
diagnostic on stderr; ambiguous Start requires original History, not retry.
These diagnostics do not include provider input or credentials.

- `--compare-pure-runs` reads a bounded JSON object on stdin with
  `first_request_id` and `second_request_id` (distinct canonical UUIDv4).
  Both completed runs must pass tenant-bound History and plan/receipt
  consistency checks. Exact plan hashes are reported separately because the
  hash includes run scope; output equality compares step/port/schema and
  payload hashes, not dispatch keys, provenance or receipt bytes. It is not
  semantic equivalence or independent owner attestation.
- `--diagnose-pure-runtime` independently checks the installed catalog and
  Temporal configuration, then performs a read-only namespace visibility
  probe bounded to three seconds. A successful read does not prove a running
  owner, verified owner History, or user acceptance. Missing evidence stays
  `not_assessed`. No operation is started or canceled by diagnostics.

Both authoring entry points use the same provider-free recipe compiler and
native plan/route/payload preflight. The single-step API is a one-node recipe
adapter. Its historical `one_step`, `source` and `result` identities and
64 KiB protocol-level input ceiling are preserved; the direct CLI still
enforces its 8 KiB DTO limit. New recipes retain their per-port artifact
identities and existing limits. No Workflow Type, stored History, owner
dispatch or grant protocol is changed by this refactor.

For a typed chain, use the same installed binary with `--run-pure-recipe`.
Every step references an installed operation; each input port binds to either
one inline JSON-object DTO or an exact upstream step/output port. The compiler
pins contracts and routes, checks the types of producer links and DAG order,
and rejects cycles, unknown operations, effects and caller-supplied policies.
There is no code generation or owner rebuild per recipe:

```sh
printf '%s\n' '{"steps":[
  {"id":"extract","operation":{"id":"semantic.entity_spans","revision":1},
   "inputs":{"input":{"kind":"literal","value":{"section_id":"s1","raw_text":"one EUR"}}}},
  {"id":"canonical","operation":{"id":"semantic.canonicalize_mentions","revision":1},
   "inputs":{"input":{"kind":"produced","step":"extract","port":"output"}}}
]}' | temporal_orchestrator --run-pure-recipe
```

The recipe has 1–64 nodes, a 64 KiB overall command cap and an 8 KiB canonical
JSON cap for each inline input. Only installed zero-effect `pure` contracts
qualify. Owner ValidateOnly checks the concrete DTO before running any child.
For an unknown Start or a still-running recipe, set the exact request UUID in
`SITE_ARCHITECT_DIRECT_PURE_REQUEST_ID` and run
`temporal_orchestrator --read-pure-run` to observe the parent Temporal History.
Use `--start-pure-one` or `--start-pure-recipe` with the same JSON input
to return an accepted handle without waiting for completion. These flags and
the blocking commands share the exact same SDK Start and sealed plan. A
failed or ambiguous Start returns a typed error; never retry automatically.

The readback binds the exact server Run ID, streams at most 10,000 events
and 16 MiB within 15 seconds, and checks completed receipt plan identity
against the canonical server Start and exact step set. Parent Start input
is bounded to 1 MiB and the completed History event receipt to 192 KiB
before decoding. Readback uses that event directly, with no second result RPC.
The initiated and actually started validation/execution children are reported
separately; starts require matching server initiation and execution identity.
These are parent History observations, not independent child proof.
The readback does **not** retry Start and deliberately labels the returned
owner receipt **unverified**, pending independent child History/owner proof.
Only the dedicated `pure_application/history.rs` adapter decodes bounded
native server History JSON; the application and other domain code do not.

This CLI is a local native capability, not a registered ChatGPT MCP `execute`
tool. Publishing a closed, authenticated ChatGPT transport and proving Windows B
acceptance are separate integrations; this path does not widen public access.

**Transport boundary:** only an already-authorized local process can invoke
this CLI. No HTTP listener or public MCP tool is enabled by it. The existing
Cloudflare Access-protected pilot Worker remains unchanged until there is an
equivalently closed, scoped private transport and physical Windows acceptance.
External-effect owners continue their own admission rules; direct pure Start
rejects those contracts instead of silently turning off their protections.

This is a nonproduction pilot. Even a valid DAG has **no** independent
permission to execute external effects: each owner operator must attest
the actual parent/child Temporal Histories, dispatch, scopes and durable
receipt before enabling Activity execution. Owners lacking that new generic
bridge/operator proof must remain **unregistered**, not fall back to older
provider-specific Workflows. V4/V5/Qdrant V1 Histories are frozen.

Both generic modes are disabled by default. Set exactly one of
`ALLOW_OPERATION_DAG_V1=true` (serial) or
`ALLOW_OPERATION_DAG_V2_WITH_OWNER_VALIDATION=true` (validated fanout), an exact
source `WORKER_BUILD_ID` and the corresponding queue. Offline replay uses
`--replay-operation-dag-v1-history` or
`--replay-operation-dag-v2-history` with the same trusted catalog path.
Neither mode authorizes cutover.

## Safety and routing

- Exactly one start gate must be true:
  `ALLOW_OPERATION_DAG_V1=true` or
  `ALLOW_OPERATION_DAG_V2_WITH_OWNER_VALIDATION=true` in the default binary;
  additional historical opt-ins are accepted only with the relevant binary
  feature (`ALLOW_PURE_DAG_ORCHESTRATOR`,
  `ALLOW_EFFECT_DAG_ORCHESTRATOR_V4`,
  `ALLOW_EFFECT_DAG_ORCHESTRATOR_V5`, `ALLOW_QDRANT_DAG_ORCHESTRATOR_V1`).
  Multiple enabled or none enabled fails before a connection is made.
- `WORKER_BUILD_ID` is mandatory and must be exactly a nonzero 40-hex source
  commit SHA, including in the unversioned local E2E mode.
- To use native Temporal Worker Deployments, set
  `TEMPORAL_WORKER_VERSIONING=true`; this registers `VersioningBehavior::Pinned`
  with deployment name equal to the selected queue and the exact source build ID.
  With versioning false/absent, no server-side pinning occurs: this is only
  suitable for a controlled, nonproduction proof and is **not** evidence of
  compatible history evolution.
- `TEMPORAL_ORCHESTRATOR_TASK_QUEUE`, if provided, must equal the selected queue.
  `TEMPORAL_URL` defaults to `http://localhost:7233`; namespace defaults to
  `default` unless `TEMPORAL_NAMESPACE` is set.
- Historical site inputs carry immutable plan hash, versioned contracts and admitted
  artifact envelopes. These declarations are **not authenticated producer
  provenance** or operator consent. The original pure Workflow still rejects
  all effects. The checked-effect Workflow validates the entire heterogeneous
  graph, canonical Truth reconciliation contract, typed owner command,
  declared input bytes, scope and checked dispatch identity **before**
  non-retryably failing every effectful request. It never schedules an
  Activity or child Workflow and cannot return a counterfeit PG receipt.

### Frozen site-specific history compatibility

With `legacy-workflows`, Pure V3 runs pure operations without external writes;
the original checked-effect V1 Workflow preflights then rejects every effect.
V4 starts individually admitted PostgreSQL reconciliation children. V5 runs
those independently attested children in dependency order; it rejects
conflicting canonical Truth contexts, reused admissions and unordered effects
in the same Truth scope. Their queues remain
`alegria-pure-dag-v3`, `alegria-effect-dag-v4`, `alegria-effect-dag-v5`;
PG children use `alegria-pg-command-v3`. They must never be polled by generic
workers or silently upgraded to generic Workflow Types.

The V4 effect owner API (also used separately by each V5 child) binds the actual Temporal parent Run ID
(`pipeline.execution_runs.workflow_run_id`) and child Run ID to one
`(run_id,plan_hash,operation_instance)`, immutable canonical bytes and
`CheckedDispatch.execution_key`. The privileged operator must independently
confirm reciprocal parent/child Temporal Histories and the current Truth
source before committing admission; a parent-supplied identifier is not
authority. The PostgreSQL effect and its exact V4 receipt are atomic, while
legacy V3 receipt keys remain unchanged. The V4 parent validates the typed
child result before allowing the next graph step.

**Production acceptance remains NO-GO** even though live V4 Temporal
parent/child, operator admission, PostgreSQL effect, durable receipt and
negative race tests pass. Trusted production starter, authoritative tenant/RLS
migration, historical drain/replay/rollback, TLS/mTLS and multiple real owner
effect contracts remain outstanding. Never overwrite an existing legacy run's
`workflow_run_id`.
Effects accept externally bound canonical Truth review scopes only; a claimed
produced artifact from an untrusted pure operation does not grant PG authority.
The V4 adapter is intentionally not an unrestricted effectful business RPC.
V5 still supports only the same PostgreSQL Truth owner. Since one canonical
`pipeline.execution_runs` row has exactly one `context_key`, two Truth effects
in the same DAG must be ordered. V5 **does not** claim actual parallel fanout
until other trusted owners with distinct scopes are physically proven.

Build and run the **default generic worker** from `app/rust` (after installing
the trusted catalog described above):

```sh
cargo build --locked -p temporal_orchestrator --bin temporal_orchestrator
ALLOW_OPERATION_DAG_V2_WITH_OWNER_VALIDATION=true \
  TEMPORAL_ORCHESTRATOR_TASK_QUEUE=alegria-operation-dag-v2 \
  WORKER_BUILD_ID="$(git rev-parse HEAD)" \
  TEMPORAL_OPERATION_DAG_CATALOG_PATH=/etc/alegria/owner-routes-v1.json \
  target/debug/temporal_orchestrator
```

For historical V3/V4/V5 evaluations, build to a *separate target directory*
so the generic executable is not overwritten:

```sh
cargo build --locked --target-dir target/legacy-workflows \
  -p temporal_orchestrator --bin temporal_orchestrator \
  --features legacy-workflows
ALLOW_PURE_DAG_ORCHESTRATOR=false \
  ALLOW_EFFECT_DAG_ORCHESTRATOR_V4=true \
  TEMPORAL_ORCHESTRATOR_TASK_QUEUE=alegria-effect-dag-v4 \
  WORKER_BUILD_ID="$(git rev-parse HEAD)" \
  TEMPORAL_URL=http://localhost:7233 \
  target/legacy-workflows/debug/temporal_orchestrator
```

To evaluate the independently gated **V5 ordered multi-child** parent:

```sh
ALLOW_PURE_DAG_ORCHESTRATOR=false \
  ALLOW_EFFECT_DAG_ORCHESTRATOR_V4=false \
  ALLOW_EFFECT_DAG_ORCHESTRATOR_V5=true \
  TEMPORAL_ORCHESTRATOR_TASK_QUEUE=alegria-effect-dag-v5 \
  WORKER_BUILD_ID="$(git rev-parse HEAD)" \
  TEMPORAL_URL=http://localhost:7233 \
  target/legacy-workflows/debug/temporal_orchestrator
```

Offline native History replay (use the binary matching the History queue):

```sh
target/legacy-workflows/debug/temporal_orchestrator --replay-history /path/to/actual-temporal-history.json
target/legacy-workflows/debug/temporal_orchestrator --replay-effect-history /path/to/v4-parent-history.json
target/legacy-workflows/debug/temporal_orchestrator --replay-v5-effect-history /path/to/v5-parent-history.json
target/debug/temporal_orchestrator --replay-operation-dag-v1-history /path/to/generic-parent-history.json
target/debug/temporal_orchestrator --replay-operation-dag-v2-history /path/to/generic-v2-parent-history.json
```

Successful replay emits `CI_TEMPORAL_ORCHESTRATOR_REPLAY=PASS`. Malformed,
missing or nondeterministic history fails nonzero. Legacy `alegria-pipeline`
V1/V2 history must continue to be replayed by `temporal_worker`.

The V4 evaluation profile is opt-in only; there is no production cutover.
