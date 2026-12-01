# siteArchitect — Cloudflare MCP ↔ native Temporal operator

One Cloudflare MCP Worker, one private native command transport and one Temporal
DAG runner. The canonical source is `iamaman11/alegria-site` and the main
architecture plan is issue [#150](https://github.com/iamaman11/alegria-site/issues/150).
The Worker is **not** an arbitrary shell, SSH, PowerShell, Docker, SQL or
Cloudflare administration proxy. It exposes the complete **installed
siteArchitect application-command surface** with typed inputs, stable run IDs
and honest readiness states. New step types come from the trusted owner catalog
and installed native runners, not a new MCP tool or Worker rebuild per step.

## MCP tools

| Tool | Purpose | Effect |
| --- | --- | --- |
| `site_architect_list_operations` | Installed and unavailable operation contracts | read |
| `site_architect_get_operation` | Exact owner, schemas, effects and readiness | read |
| `site_architect_validate` | Pure typed DAG and installed-contract structural check | read |
| `site_architect_execute` | One installed pure step; async Temporal Start | write |
| `site_architect_execute_dag` | Installed pure DAG; async Temporal Start | write |
| `site_architect_get_run` | Exact Temporal History/owner receipt observation | read |
| `site_architect_cancel_run` | Cooperative Temporal cancellation | write |
| `site_architect_diagnostics` | Bounded readiness status | read |
| `site_architect_compare_runs` | Compare independently observed receipts | read |

All input JSON is bounded and strictly typed. `execute` and `execute_dag`
require a caller-generated canonical UUIDv4 `request_id`; the native operator
uses it as an immutable Temporal parent Workflow ID and rejects duplicate
Starts. `accepted` means Temporal Start returned a server Run ID, **not** that
the task completed. `start_outcome_unknown` means use `get_run` with the same
UUID before any retry. The native `get_run` reads server History. Its completed
status explicitly retains `owner_unverified`; a typed owner receipt in History
is not independent owner attestation.

This slice intentionally runs only installed **zero-effect pure** operations.
Effectful operations can be discovered but require their independently
installed and proven effect policy/owner before becoming runnable. Structural
validation is not an owner-local DTO `ValidateOnly` verdict; its response says
so explicitly. Catalog-only registration never claims a live owner. The
interface is extensible, but there is no promise that all 52 matrix rows are
physically installed today.

## Authentication and isolation

- Access Managed OAuth protects **the MCP transport**: the existing Access
  application authenticates the configured person once. MCP tools never ask
  for per-step Cloudflare Access, application `approval` or SQL `grant`.
- The Worker independently checks the Access-provided application AUD, email
  and opaque `user_uuid`, never client headers or MCP arguments.
- `NATIVE_COMMAND` is a Cloudflare VPC Service binding to the separately
  installed **private** native listener, not a public URL parameter. Every
  command is HMAC-SHA256 signed over the fixed HTTPS issuer, exact `/mcp`
  resource, pinned subject, action, request UUID, payload digest, nonce and
  30-second validity; Rust verifies the same domain and identity.
- `NATIVE_MCP_SIGNING_KEY_HEX` is a Worker secret. The native operator receives
  the independently provisioned same 32-byte value as
  `SITE_ARCHITECT_NATIVE_MCP_SIGNING_KEY_HEX` through its private secret source.
  Never put it in Git, an MCP result or a model tool argument.
- The native server is disabled by default, listens on loopback by default,
  and has no arbitrary command execution routes. The optional private
  container bind requires another explicit gate. Only the exact endpoint
  `POST /v1/site-architect/command` is enabled.
- No HTTP client may set tenant, Task Queue, worker image, host filesystem,
  network destination, owner identity, effect policy or budget. Native runtime
  policy and the separately installed trusted catalog own those choices.

## Local checks (no release)

```sh
cd infra/cloudflare/site-architect-mcp
npm ci
npm run check
npm test
npm run build       # cf deploy --dry-run; does not release
npm run test:worker

cd ../../../app/rust
cargo test -p operation_protocol -p temporal_orchestrator --locked
```

`cloudflare.config.ts` targets only account `site-alegria`
(`78e5fcb3762c1473113d51838556da74`). Public release is disabled by
default. Set `SITE_ARCHITECT_ENABLE_PUBLIC_MCP=yes` only for an explicitly
authorized deployment; it additionally requires `SITE_ARCHITECT_ACCESS_ISSUER_URL`,
`SITE_ARCHITECT_ACCESS_AUD` and `SITE_ARCHITECT_NATIVE_VPC_SERVICE_ID`.
The default stable resource stays at
`https://alegria-site-architect-mcp.alegria-site.workers.dev/mcp`.
Set `SITE_ARCHITECT_MCP_RELEASE_CHANNEL=canary` for the isolated Worker
`alegria-site-architect-mcp-canary`, with its own Access application, AUD,
resource `https://alegria-site-architect-mcp-canary.alegria-site.workers.dev/mcp`
and matching native pinned resource. An unknown channel aborts configuration.
Never reuse the stable Access AUD for canary or replace the stable Worker
before private native Start/History acceptance. The channel selects a
*deployment target*, not a task-specific grant or user-selectable owner.

Native startup is independent of the web service:

```sh
ALEGRIA_ENABLE_SITE_ARCHITECT_DIRECT_PURE=true \
ALEGRIA_ENABLE_SITE_ARCHITECT_NATIVE_MCP=true \
SITE_ARCHITECT_NATIVE_MCP_BIND=127.0.0.1:8788 \
temporal_orchestrator --serve-native-mcp
```

It also requires installed `TEMPORAL_URL`, `TEMPORAL_NAMESPACE`,
`TEMPORAL_OPERATION_DAG_CATALOG_PATH`, `SITE_ARCHITECT_DIRECT_PURE_TENANT_ID`,
`SITE_ARCHITECT_NATIVE_MCP_SIGNING_KEY_HEX`, `SITE_ARCHITECT_NATIVE_MCP_ISSUER`,
`SITE_ARCHITECT_NATIVE_MCP_RESOURCE`, and `SITE_ARCHITECT_NATIVE_MCP_SUBJECT`.
The private Tunnel/VPC Service must be separately routed to this process.
Merely deploying Worker code with the old one-step VPC Service **does not**
enable this new route. Do not deploy the Worker until the native endpoint,
container network, signed request/response and owner/Temporal History have
passed a physical integration test; otherwise the live old pilot would be
replaced with nine unavailable tool handlers.

Isolated canary sequence, exact environmental blockers and non-promotable
acceptance evidence: [native pilot runbook](../../../docs/SITE_ARCHITECT_NATIVE_PILOT_RUNBOOK.md).
