# siteArchitect native MCP: isolated physical pilot

Status: **isolated infrastructure prepared / native E2E not accepted**, 2026-12-01. Owner plan: [#150](https://github.com/iamaman11/alegria-site/issues/150). Implementation under review: [draft PR #152](https://github.com/iamaman11/alegria-site/pull/152). Canonical code is remote `main`; this document does not authorize a release or assert live E2E proof.

## Architecture boundary

`ChatGPT MCP client → Cloudflare Access (one login) → canary Cloudflare Worker → NATIVE_COMMAND VPC Service → private Rust HTTP ingress → Temporal parent Workflow → installed pure owner → server History → get_run`.

The fixed nine tools accept typed operation inputs, not Docker commands, executable code, arbitrary destinations, SQL approvals or one-use grants. A catalog operation may change its input DTO without rebuilding the Worker. Only an **installed, trusted, zero-effect** pure operation can Start in this phase. `accepted` is a server Start acknowledgment; `completed_history_observed_owner_unverified` is a History observation, **not** independent owner attestation.

## Physical infrastructure readback, 2026-12-01 UTC

| Component | Observed state | Acceptance meaning |
| --- | --- | --- |
| `main` and PR #152 | `main` `f252a25`; draft PR head `d1b6e02` when full CI #946 passed | Native code not on `main`; verify remote heads again before release |
| Cloudflare account | `site-alegria`, `78e5fcb3762c1473113d51838556da74` | Exact project account identified |
| Stable Worker | `alegria-site-architect-mcp`, deployment `5f2315d9-aaa0-4d7c-9ed9-5cd19ecdd814` (2026-11-28) | Legacy `ONE_STEP_ADMISSION`; **no** `NATIVE_COMMAND`/native signing secret |
| Stable Access | Existing application `siteArchitect pilot MCP`, app ID `a907bd92-f920-4d01-9f96-5bfe97966553` | Protects **stable** hostname; unmodified |
| **Canary Access** | Newly created application `siteArchitect native MCP canary`, ID `d388d58c-080b-4ba5-b1d0-02c4d7903575`; unique AUD `a5c09aeb920bc001fd08be99db330da31d3f1f91f38b9ed4f894bd7c4ceaac88`; one-hour session, existing pilot-only email policy | Dedicated identity boundary installed; **does not** prove authenticated HTTP or MCP tools |
| Private tunnel | `site-architect-private`, ID `b38cc3c2-0658-443f-ba7c-7f14694dbafe`, **healthy**, four connected sessions after existing Docker startup | Transport connected; not native HTTP proof |
| **Canary VPC Service** | Newly created `site-architect-native-canary`, ID `01a23259-5f25-7f40-9603-bba338c2cb67`, hostname `site-architect-native-canary`, HTTP `8788`, same private tunnel | Narrow hostname-and-port target reserved; **no** listener installed yet |
| Legacy VPC Service | `site-architect-one-step`, ID `01a21f92-a217-78f0-a1d8-1c11f135fe35`, loopback `19543` | Preserved independently; not reused for native canary |
| Windows B | `DESKTOP-0E1F6UQ`: Docker Desktop started through pre-existing scheduled task `Alegria Docker Desktop Recovery 20261128`. Docker Desktop Linux Engine `29.9.3`; 10 containers, existing Temporal/orchestrator/semantic/transport owners healthy after restart. | Runtime is present, but image is **pre-native MCP**; no new native listener or History proof |
| Installed orchestrator provenance | Image source `79aaec65624fb5f10d00062074d6d8836473181d`; image digest `sha256:8d1b7a8ba1fdaad296fffb00169c835c0ac67f8d8eb6fa0a88426462a32dbbd3`; catalog SHA256 `aed5df0f9fdfa1cb6d7b1806035d382a847a1f3198a1ffa775faa37839d80656` | Baseline only: **not** the draft PR #152 native adapter |

The Docker startup was performed with the **existing** user-level recovery task rather than a new service, scheduled task or container lifecycle. The state above is a point-in-time readback: re-read actual state before any write. Do not copy secret values into the issue, terminal logs, config files or MCP results.

### Canary image provenance is the remaining install blocker

The existing GitHub `ci.yml` operation `site-architect-images` and Windows image importer accept **signed, merged-main SHA only**. PR #152's new `--serve-native-mcp` adapter is not part of the installed `79aaec6` image. It is unsafe to repurpose the old image, run an unreviewed host-side build, forge an accepted-main provenance receipt, or merge the PR merely to bypass this preflight gate.

**Candidate solution in the same Draft PR, not yet accepted:** the opt-in `site-architect-native-canary` workflow operation is restricted to the exact open PR #152 branch/head, the same source tree as its merge ref, and a successful full PR CI. It builds only a separately tagged native orchestrator, attests both image archive and identity manifest, and does not change stable images. The separate Windows `windows_site_architect_canary_images.ps1 -Action Plan` is read-only and reports `NEEDS_ARTIFACT` if the signed archive is not already cached; only explicit `-Action Import` may download and import it. Neither action starts a container or Workflow. **Until the exact branch CI, canary packaging and guarded image import are independently verified, this provenance gate remains blocked.**

The intended native container must use the existing private transport bridge `alegria_site_architect_private_pilot_v2` and isolated Temporal network `alegria-acq01-temporal_temporal_pure_control`, with a resolvable Docker alias `site-architect-native-canary`, an explicit private-only `:8788` bind, a read-only filesystem, dropped capabilities, and **no attachment to** `alegria_site_architect_app_pilot_db`. The current cloudflared process shares the existing ingress network namespace, so the new VPC hostname must resolve from there. Verify DNS, port reachability, signing, issuer, AUD and pinned subject independently before releasing a Worker. Neither the Access app nor VPC Service creation starts a Workflow.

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
