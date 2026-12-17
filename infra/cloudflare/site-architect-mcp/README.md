# siteArchitect Access Managed OAuth MCP Worker — code-only release gate

This isolated Cloudflare Worker has an Access-protected pilot deployment, but
**self-service user Start is not yet accepted**. The
canonical source of truth is `iamaman11/alegria-site`, with the current
single-operation acceptance plan in issue #94. A successful source build does
not authorize a deployment or establish a working user Start route.

The only target account is **`site-alegria`**
(`78e5fcb3762c1473113d51838556da74`). The MCP resource URL is fixed to
the technical hostname
`https://alegria-site-architect-mcp.alegria-site.workers.dev/mcp`.
The resource endpoint exists behind Access; the complete end-to-end user
execution path is not yet physically accepted. No DNS zone,
custom domain, `alegria.by` route or other account is part of this pilot.
The account ID and resource URL are pinned in `cloudflare.config.ts`, not
chosen by ambient CLI credentials or a release-time environment variable.

## Current Worker surface in source

Use [the operator quick start](../../../docs/OPS_SITE_ARCHITECT_OPERATOR_V1.md)
and the installed server's tools/list. Check the installed revision before relying on new views.
The source registers nine commands in [native_tools.ts](src/native_tools.ts)
against the existing signed native listener. Discovery and diagnostic projections
are read-only. Filtered catalog views reduce the MCP response to the client.
The private listener still returns its full, bounded declaration set to the Worker.

Use `site_architect_list_operations({guide: "tasks"})` to find the canonical
U01–U22 tasks, then `{guide: "U02"}` and `{guide: "S04"}` to see an action.
The guide is bundled directly from the same subject matrix used by Rust; it
is design guidance, not an installed operation list. It joins each exact
`id@revision` to the authenticated catalog returned by the listener. Missing
target revisions remain `not_in_catalog` even if an older contract is present.
Inspect a declared revision with `site_architect_get_operation` and check
`site_architect_diagnostics` before execution. Catalog presence and declared
start mode never attest live owner readiness or grant access. Guide reads use
the existing catalog request and do not start a workflow. Guide and catalog
filters are mutually exclusive.

The native binding is `NATIVE_COMMAND`, signed with
`NATIVE_MCP_SIGNING_KEY_HEX`. Access authentication remains mandatory.
Run the Worker and listener from matching sources. Older listeners can reject
the diagnostic GetRun view. Never retry a Start to diagnose such a mismatch.

## Historical pilot boundary

The following pilot description and its launch procedure document the earlier
one-step protocol. They are retained for existing installations only.
Use the current command surface above for development.


- Native `createMcpHandler` supplies the stateless `/mcp` transport.
- `site_architect_list_operations({})` is a read-only catalog, derived from
  the private native operator's installed trusted contracts and routes. It
  lists only installed pure single-input/single-output operations and their
  versioned input/output artifact types. It cannot select a queue or grant
  execution. Its own HMAC scope `site_architect.catalog` cannot be replayed
  against Start or status. The native listener additionally requires
  `ALEGRIA_ENABLE_SITE_ARCHITECT_SELF_SERVICE_V1=true` for discovery.
- `site_architect_prepare_one({operation,input})` is a separate **read-only
  candidate preview**, not an execution command. The Worker signs its pinned
  operation, exact UTF-8 input SHA-256, verified Access subject and 30-second
  nonce in a fourth HMAC domain, `site_architect.preview_pure`. Native Rust
  verifies all of them and compiles the chosen installed zero-effect contract
  to a sealed V2 plan. Its response explicitly states `candidate_only`,
  `owner_validation:not_performed`, `sql_grant:not_issued` and
  `execution:not_started`. The generic protocol never decodes an owner DTO;
  actual typed ValidateOnly and a separate one-use SQL grant remain mandatory.
  No new owner is hardcoded into the Worker and no route/tenant/budget is
  accepted from MCP parameters. The preview shares the disabled-by-default
  native self-service feature gate with catalog discovery.
- `site_architect_execute_one({request_id,operation,input})` is a separate
  **mutating but non-authorizing** path. The Worker deterministically sorts
  nested JSON object keys so the exact input has stable UTF-8 bytes for the
  preapproved source payload hash; it signs the Access identity, request UUID,
  installed operation revision and input SHA-256 using the distinct
  `site_architect.execute_pure` HMAC domain. The native private
  `POST /v1/one-step/execute` independently verifies the signature, compiles
  the pure step from its installed catalog into an in-memory canonical intent
  (no per-request Rust rebuild or private intent file), then requires the
  **preexisting** independently minted matching business root, SQL approval,
  one-shot grant, principal policy and zero-effect limits before calling the
  existing Temporal Start. It is disabled without
  `ALEGRIA_ENABLE_SITE_ARCHITECT_SELF_SERVICE_V1=true`. It cannot approve or
  issue any of these SQL records. A mismatching input or request ID fails
  closed. No auto-replay follows an ambiguous Start.
- A **dedicated Cloudflare Access application with Managed OAuth** authenticates
  the MCP client using the configured human IdP and an email-specific Allow
  policy. No second OAuth Authorization Server Worker exists. The directly
  invoked Worker independently requires `ctx.access`, the exact Access
  application audience, the independently configured allowed email and the
  Access-verified opaque `user_uuid`. Headers and MCP JSON never establish
  identity. The allowed email is a provisioned Worker **secret**, not source.
- This source has two independently scoped mutating capabilities,
  `site_architect.run_one` (operator-authored file) and
  `site_architect.execute_pure` (selected input with preexisting grant),
  plus three read-only capabilities, `site_architect.status_one`,
  `site_architect.catalog` and `site_architect.preview_pure`. Their
  fixed and mutually exclusive HMAC `scope` values identify the native
  operation; they are **not OAuth access-token scopes granted per tool**.
  Access policy + the native single-subject/tenant/SQL grant must enforce it
  before any Temporal Start. Never attach further mutating tools to this
  Access app without revisiting granular authorization. A model-provided
  bearer, tenant, principal, policy, operation, source, grant, endpoint or
  budget cannot establish authority.
- The legacy mutating tool accepts an opaque `request_id` UUID. `ONE_STEP_ADMISSION`
  is an optional **Workers VPC Service binding** to a fixed, private HTTP
  ingress behind Cloudflare Tunnel; no binding means no Start.
  It receives only a 30-second HMAC-SHA256 proof over the configured Access
  issuer, resource, verified subject, exact capability, request UUID and nonce.
  The signing key is a Cloudflare **secret**, never JSON arguments, a model
  response, config text or source control. Missing key blocks the handoff.
- `site_architect_request_status` accepts only the same canonical request UUID
  and sends a separately signed `site_architect.status_one` proof through the
  **same** `ONE_STEP_ADMISSION` binding to fixed private
  `POST /v1/one-step/status`. The native reader enforces the separately enabled
  SELECT-only SQL grant-status role and the operator's independently pinned
  tenant, principal and identity. It never loads the private Start intent,
  reserves a grant, confirms an unknown Start or invokes Temporal Start.
  A Start proof cannot authorize status and a status proof cannot authorize
  Start. Missing status configuration, refusal and ambiguous transport yield
  `status_unavailable`, **not** an assumed `pending`, `started` or `finished`.
- Native `--operator-start-signed-granted-single-v1` independently checks the
  signature, expiry, one configured subject and exact private intent, then
  reuses the existing one-use SQL grant and Temporal operator. The native
  verifier uses a separate, private copy of the 32-byte key; the Access
  subject is pinned by the operator, never selected from request JSON.
- The VPC binding fixes the private destination host and port. The request URL
  is a constant `http://admission.internal/v1/one-step` used only as an internal
  Host header, never for routing or public fetch. Cloudflare encrypts the
  Worker-to-Tunnel leg; the private `cloudflared` connector must share the
  same loopback network namespace as the native HTTP ingress, keeping the
  final plaintext hop on localhost. No MCP argument controls a destination.
  The private HTTP ingress is a separate native operator mode and must
  validate its trusted private caller and securely deliver the signed proof
  to the correct single-subject operator, where SQL checks the configured
  tenant/principal/ACL against the exact one-use grant, source,
  plan, operation, context and budget; atomically reserve and record the
  ambiguous-outcome state; and then hand off to the **existing native Temporal
  operator**. Binding alone is not authorization. Never expose the backend as
  a publicly callable proxy or trust unsigned identity headers.
- Native `compile_inline_pure_step_v1` builds a sealed V2 one-step plan
  from a selected installed `operation@revision` and bounded JSON input.
  This common authoring function is independent of a concrete step, and
  rejects effectful operations and caller-supplied routes. It does **not**
  issue SQL grants, authenticate an external source or execute a Workflow.
  The new exact-input execute tool has **no automatic authorization chain**;
  both Start variants require independent SQL authorization. The deployed
  public Worker must not be updated until an isolated physical acceptance of
  root → approval → grant → Start → independently checked Temporal History.
- `request_reserved` means only that a bounded request was reserved, **not**
  that Temporal Start was accepted or work completed. Any transport error or
  malformed admission reply is `start_outcome_unknown`; **never auto-retry**.
  Only independent SQL and Temporal server History inspection can reconcile.
- The existing Start tool advertises an output schema and returns
  `structuredContent` with `schema_revision: 1` and a typed `result`.
  The read-only status tool uses the same structured response convention.
  Its observation distinguishes SQL grant state from independently attested
  Temporal **Start History**, when available; it is **not** a typed owner
  result, execution-completion signal or provider receipt. Text representations
  remain available to older clients.

Docker startup diagnostics for the Windows host are available through the
same repository's local Rust stdio MCP. The Worker uses its private binding
for the authorized one-step Temporal operation. See
[local Docker diagnostics](../../../docs/OPS_SITE_ARCHITECT_OPERATOR_V1.md#диагностика-запуска-docker-на-windows).

## Build / tests (no Cloudflare release)

```sh
npm ci
npm run check
npm test
npm run test:rust-contract
npm run build
npm run test:worker
```

`npm run build` calls native `cf deploy --dry-run` and must not deploy. The
Worker uses `cloudflare.config.ts` (no parallel Wrangler config).
`test:worker` loads the bundled Worker in Workerd with a fixture Access
context and checks tool discovery and calls over both stateless MCP wire
formats. [Cloudflare Agents handler documentation](https://developers.cloudflare.com/agents/model-context-protocol/apis/handler-api/)

The `temporal_acquisition` CI shard exercises the actual TypeScript signer
and reply decoder over loopback HTTP against
`temporal_pg_effects --operator-serve-signed-granted-single-v1`, backed by
disposable PostgreSQL and Temporal. It uses a fixture subject and key and
independently inspects the SQL grant and Temporal History.

The default config has `workersDev: false`, no routes, no Access application
variables and no admission binding. Deploying that default **does not expose
a public MCP endpoint**. To prepare a separate authorized deployment the
operator must explicitly set:

| Environment configuration | Trust requirement |
| --- | --- |
| `SITE_ARCHITECT_ENABLE_PUBLIC_MCP=yes` | Explicit public release switch, not a grant to Start |
| `SITE_ARCHITECT_ACCESS_ISSUER_URL` | Operator-pinned HTTPS Cloudflare Access issuer; signed into the native proof as a fixed identity namespace |
| `SITE_ARCHITECT_ACCESS_AUD` | Exact audience of the dedicated Managed OAuth Access application; checked against verified `ctx.access.aud` |
| `SITE_ARCHITECT_PRIVATE_ADMISSION_VPC_SERVICE_ID` | Existing private VPC Service ID configured for the native ingress via Cloudflare Tunnel; required for public release |

The Worker requires **two secrets**: `ACCESS_ALLOWED_EMAIL` (the exact
verified pilot email address, never committed) and `ADMISSION_SIGNING_KEY_HEX`
(exactly 64 lowercase hex digits, 32 cryptographically random bytes). Provision
both through Cloudflare secret management, never as public config variables.
The operator must receive a separate private copy of the **signing key** in a
permission-restricted file via
`SITE_ARCHITECT_SIGNED_ADMISSION_V1_KEY_FILE`, plus operator-owned
`SITE_ARCHITECT_SIGNED_ADMISSION_V1_ISSUER`,
`SITE_ARCHITECT_SIGNED_ADMISSION_V1_RESOURCE`, and
`SITE_ARCHITECT_SIGNED_ADMISSION_V1_SUBJECT`. These settings bind **one**
authenticated user to one independently credentialed SQL Start principal;
general multi-user ACL selection is not implemented and remains a gate.

These are not interchangeable with a SQL connection string, raw token or
public HTTP URL. The native operator checks protected-file access using
Unix `openat`/no-follow/private-mode rules, or on native Windows using
handle-scoped NTFS owner/DACL and reparse-point checks. The Windows path
requires independent Windows compilation, ACL negative tests and a real
private-ingress smoke test before it can be accepted; no VM or WSL2 is
required by the intended design. The technical hostname has an existing
Access application with Managed OAuth enabled. The pilot Worker deployment,
private Tunnel/VPC binding to the native ingress and live connection still
need release verification. Workers VPC is currently in beta.
[Cloudflare VPC Service documentation](https://developers.cloudflare.com/workers-vpc/configuration/vpc-services/)

## Historical pilot acceptance before user launch

1. Provision a separate Access app with Managed OAuth, exactly one approved
   email and operator-pinned AUD, verify real sign-in, revocation, expiry,
   resource and denied-user behavior. Confirm the app exposes exactly one MCP
   mutating Start tool and one read-only request-status tool, and never
   interpret either fixed HMAC scope as a token grant.
2. Verify the implemented private-only native HTTP ingress and independently test a stolen,
   forged, cross-tenant, revoked, repeated and expired subject/grant.
   The CI fixture signer for the private native operator is *not* a real
   Access login or a production identity-provider acceptance test.
3. Physical isolated PG18 + Temporal 1.32 trial: source + owner ValidateOnly,
   real one-use grant, no duplicate Start, exact History, budget/receipts.
4. Verify Chrome/ChatGPT remote MCP user connection, including a negative
   access test; promote **individual** operations only with canonical CI
   evidence. Arbitrary groups have an additional dependency/partial-failure
   acceptance and are **not** enabled by this MCP Worker.

The Rust stdio MCP catalog and 5 installed contract owners
remain the only authoring/source-of-truth implementations. This Worker does
not fork that catalog, create another scheduler, or claim 52 operations ready.

### Reproduce the stage 2.5 catalog measurements

Use the trusted native catalog built at the inspected commit. Save the raw
`--list-pure-operations` result to `list.json`. Select the exact references in
stage 2 of the current action matrix. For each, save one unmodified
`--get-pure-operation` result per line in `details.jsonl`. From this directory run

```sh
node --experimental-strip-types test/stage-two-catalog.mjs list.json details.jsonl "$(git rev-parse HEAD)"
```

The report covers the 22 task views, the 23 stage-two actions, the 20 changes
from #237 and the other 16 exact versions. It checks pins, schema fingerprints,
an invalid port, repeatable output descriptions, structural edges and response
sizes. Projection time excludes transport. The test starts no workflows.
Worker transport tests use a controlled native reply. The PostgreSQL site-plan
integration suite separately checks signed HTTP, policy admission, Temporal
History, duplicate delivery, scoped reservations and exact owner bytes.
See the [operator guide](../../../docs/OPS_SITE_ARCHITECT_OPERATOR_V1.md)
for named requests, explicit continuations and the limits of each observation.
