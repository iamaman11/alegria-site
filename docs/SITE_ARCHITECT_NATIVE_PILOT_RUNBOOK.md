# siteArchitect native MCP: isolated physical pilot

Status: **preflight / not accepted**, 2026-12-01. Owner plan: [#150](https://github.com/iamaman11/alegria-site/issues/150). Implementation under review: [draft PR #152](https://github.com/iamaman11/alegria-site/pull/152). Canonical code is remote `main`; this document does not authorize a release or assert live E2E proof.

## Architecture boundary

`ChatGPT MCP client → Cloudflare Access (one login) → canary Cloudflare Worker → NATIVE_COMMAND VPC Service → private Rust HTTP ingress → Temporal parent Workflow → installed pure owner → server History → get_run`.

The fixed nine tools accept typed operation inputs, not Docker commands, executable code, arbitrary destinations, SQL approvals or one-use grants. A catalog operation may change its input DTO without rebuilding the Worker. Only an **installed, trusted, zero-effect** pure operation can Start in this phase. `accepted` is a server Start acknowledgment; `completed_history_observed_owner_unverified` is a History observation, **not** independent owner attestation.

## Read-only environment snapshot, 2026-12-01 UTC

| Component | Observed state | Acceptance meaning |
| --- | --- | --- |
| `main` and PR #152 | `main` `f252a25`; PR draft/unmerged at `63288a6` before this test cut | Native code not on `main` |
| Cloudflare account | `site-alegria`, `78e5fcb3762c1473113d51838556da74` | Exact project account identified |
| Stable Worker | `alegria-site-architect-mcp`, deployment `5f2315d9-aaa0-4d7c-9ed9-5cd19ecdd814` (2026-11-28) | Legacy `ONE_STEP_ADMISSION`; **no** `NATIVE_COMMAND`/native signing secret |
| Access | Existing application `siteArchitect pilot MCP`, app ID `a907bd92-f920-4d01-9f96-5bfe97966553` | Protects **stable** hostname only; does not prove a canary Access app |
| Private tunnel | `site-architect-private`, ID `b38cc3c2-0658-443f-ba7c-7f14694dbafe`, **DOWN** | No private reachable native ingress attested |
| Windows B | `DESKTOP-0E1F6UQ`: `com.docker.service` running, but Docker Linux Engine pipe missing; no `cloudflared` process; ports 7233/8788/5432/6333 not listening | Do **not** assert active Temporal, installed owner or History |

The snapshot is diagnostic only; re-read actual state before any write. Do not copy secret values into the issue, terminal logs, config files or MCP results.

## Release isolation (no stable overwrite)

The Cloudflare project now has a fail-closed deployment channel selector:

- Default `SITE_ARCHITECT_MCP_RELEASE_CHANNEL=stable` uses `alegria-site-architect-mcp`; **do not deploy it during pilot**.
- Explicit `SITE_ARCHITECT_MCP_RELEASE_CHANNEL=canary` uses a different Worker, `alegria-site-architect-mcp-canary`, resource `https://alegria-site-architect-mcp-canary.alegria-site.workers.dev/mcp`.
- No release unless `SITE_ARCHITECT_ENABLE_PUBLIC_MCP=yes` plus Access issuer, **canary-specific AUD**, and the exact native VPC Service ID are configured. `NATIVE_MCP_SIGNING_KEY_HEX` is a secret, never a build argument/committed value.
- Canary requires its **own** Access application protecting the exact canary hostname. Its issuer/resource/subject must match the pinned values on the **private** Rust server. Do not copy a stable Access AUD to canary.
- Keep stable deployment/version and its independent rollback available until both canary acceptance and an explicit cutover decision.

## Physical gates (owner-operated after enabling isolated infrastructure)

1. **Private runtime first.** Recheck Docker context and engine, exact installed Temporal namespace, owner image digest, immutable trusted catalog fingerprint and mounted secret source on Windows B. Starting Docker Desktop can resume other containers; inspect impact before startup. Do not change global services merely to get a green screenshot.
2. **Native listener.** Install a process using the draft build with `--serve-native-mcp` and `ALEGRIA_ENABLE_SITE_ARCHITECT_DIRECT_PURE=true`, `ALEGRIA_ENABLE_SITE_ARCHITECT_NATIVE_MCP=true`. Pin `TEMPORAL_URL`, `TEMPORAL_NAMESPACE`, `TEMPORAL_OPERATION_DAG_CATALOG_PATH`, `SITE_ARCHITECT_DIRECT_PURE_TENANT_ID`, and private issuer/resource/subject and signing key. Use loopback `127.0.0.1:8788` unless an expressly restricted container network requires `SITE_ARCHITECT_NATIVE_MCP_ALLOW_PRIVATE_CONTAINER_BIND=true`. The only exposed endpoint must be `POST /v1/site-architect/command`.
3. **Private routing.** Repair the exact tunnel/connector and provision the native VPC Service to the listener. Before public canary release, exercise a **real** signed diagnostics HTTP request from the intended private route and verify bad signature, changed subject/resource, stale timestamp and excessive body are rejected. `curl localhost` alone is **not** VPC proof; a fake Miniflare binding is **not** Rust proof.
4. **Canary Access and Worker.** Create the separate Access-protected canary resource with the intended pilot user. Verify unauthenticated/other-user denies; install the canary-specific secret and VPC binding; deploy **only** the canary. Check all nine tools appear on the authenticated endpoint and no legacy approval/grant is surfaced.
5. **Two EX-02 Starts on one image.** Submit two distinct textual DTOs for the same installed `semantic.entity_spans@1` from ChatGPT, with two canonical UUIDv4 request IDs; use `execute` then `get_run` with each exact ID. Record image digest once and both independent server-issued Run IDs and Temporal History chains. Do not rebuild/deploy between inputs. Retain owner DTOs/receipts. If Start reply is ambiguous, **read History using the same request ID**, never automatic retry.
6. **Cross-owner DAG.** Run installed two- and three-node recipes with typed `Produced` ports. Capture rejection of invalid ports/revision/fingerprint/cycle/effect/unknown op **before** Start. If second/third owner is not independently installed, record this gate as blocked, not passed by structural `validate`.
7. **Adversarial readback and authority.** Prove cancellation via `get_run`, transport timeout ambiguity, unknown/other-user History denial, receipt plan hash and full owner-result consistency. If the single-subject pilot cannot enforce another-user History isolation, keep broader enrollment closed pending a user-scoped run registry. Compare results only after both Histories are observed; a comparison cannot create owner attestation.

## Evidence and decision

For each gate attach: UTC timestamp, canary Worker version/deployment ID, private native image digest, trusted catalog fingerprint, pinned identity (nonsecret identifiers only), request ID, parent Workflow ID and server Run ID, History event type/count, typed output, negative-test status, and operator who independently read it. Mark separately **configuration**, **HTTP signature**, **Temporal Start**, **History**, and **owner attestation**. Never collapse them into one `success`.

**Stop/rollback:** If the canary has no native route, signer/issuer mismatch or cannot show server History, disable canary public reachability and retain the old stable Worker untouched. Do not merge PR #152 or cut over the stable hostname until #150's relevant G1–G6 gate evidence and CI are reviewed. A local/unit/CI green is not physical acceptance.

## Offline CI before any pilot

```sh
python3 automation/check_typed_architecture_contract.py
python3 -m unittest discover -s automation/tests -p test_typed_architecture_contract.py
cd infra/cloudflare/site-architect-mcp
npm ci && npm run check && npm test && npm run build && npm run test:worker
cd ../../../app/rust
cargo test -p operation_protocol -p temporal_orchestrator --locked
```

The Rust `native_mcp` test covers actual Axum `POST` extraction, signed diagnostics success, HMAC/identity/expiry rejection and body limits **in CI**, without a live Temporal instance. The Worker test uses a stub private service; these are complementary static/integration layers and neither proves the physical VPC/Temporal path.
