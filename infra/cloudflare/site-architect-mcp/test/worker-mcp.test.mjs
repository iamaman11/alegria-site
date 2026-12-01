import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import test from "node:test";
import { convertV4MiniflareOptions, Miniflare } from "miniflare";
import packageInfo from "../package.json" with { type: "json" };

const origin = "https://mcp.example.test";
const allowedAudience = "fixture-app";
const allowedEmail = "fixture@example.test";
const older = "2025-06-18";
const modern = "2026-07-28";
const requestId = "d54eb078-c5e9-49ba-bc6e-c3a91fa778ca";
const operation = { id: "semantic.entity_spans", revision: 1 };
const recipe = { steps: [{ id: "extract", operation, inputs: { input: { kind: "literal", value: { raw_text: "текст без поставщика" } } } }] };
const toolNames = [
  "site_architect_list_operations", "site_architect_get_operation", "site_architect_validate",
  "site_architect_execute", "site_architect_execute_dag", "site_architect_get_run",
  "site_architect_cancel_run", "site_architect_diagnostics", "site_architect_compare_runs",
].sort();

// Test-only Access fixture. The imported production Worker is the exact
// Cloudflare dry-run bundle; private reply checks cannot be bypassed by data.
const fixture = `
import worker from "./pilot.mjs";
export default {
  fetch(request, env, ctx) {
    const aud = request.headers.get("X-Fixture-Audience");
    if (!aud) return worker.fetch(request, env, ctx);
    const nativeMode = request.headers.get("X-Fixture-Native");
    const fixtureEnv = nativeMode ? {
      ...env,
      NATIVE_MCP_SIGNING_KEY_HEX: "ab".repeat(32),
      NATIVE_COMMAND: {
        async fetch(nativeRequest) {
          const proof = await nativeRequest.json();
          const action = proof.action;
          if (new URL(nativeRequest.url).pathname !== "/v1/site-architect/command") {
            return Response.json({ code: "legacy_ingress_forbidden" }, { status: 403 });
          }
          if (proof.schema_revision !== 1 || proof.issuer !== "https://auth.example.test"
            || proof.resource !== "https://mcp.example.test/mcp" || proof.subject !== "32085907-1ada-4de0-89da-642cb58cbcba"
            || !proof.payload_sha256_hex || !proof.signature_hex || !proof.nonce) {
            return Response.json({ code: "untrusted_native_proof" }, { status: 403 });
          }
          const payload = JSON.parse(proof.payload_json);
          if (nativeMode === "bad-reply") return Response.json({ ...proof, status: "accepted" });
          const allowed = ["list_operations", "get_operation", "validate", "execute", "execute_dag", "get_run", "cancel_run", "diagnostics", "compare_runs"];
          if (!allowed.includes(action)) return Response.json({ code: "wrong_action" }, { status: 403 });
          if (action === "execute" && payload.operation.id !== "semantic.entity_spans") return Response.json({ code: "invalid_operation" }, { status: 403 });
          if (action === "execute_dag" && payload.steps.length !== 1) return Response.json({ code: "invalid_dag" }, { status: 403 });
          const status = action === "execute" || action === "execute_dag" ? "accepted"
            : action === "validate" ? "valid"
            : action === "cancel_run" ? "cancel_requested"
            : action === "get_run" ? "running" : "available";
          const handle = {
            request_id: proof.request_id,
            parent_workflow_id: "alegria-operation-dag-v2-" + proof.request_id,
          };
          const evidence = action === "list_operations" ? { operations: [] }
            : action === "get_operation" ? { operation: { contract: { reference: payload.operation } } }
            : action === "validate" ? {
              validation_level: "installed_pure_contract_and_dag_structure_only",
              step_count: payload.steps.length, plan_hash: "synthetic-plan-hash",
              owner_dto_validated: false, execution_started: false,
            }
            : action === "execute" || action === "execute_dag" ? {
              ...handle, status: "accepted", step_count: action === "execute" ? 1 : payload.steps.length,
              parent_workflow_run_id: "synthetic-server-run-id",
            }
            : action === "get_run" ? { ...handle, status: "temporal_running", history_event_count: 1 }
            : action === "cancel_run" ? { ...handle, status: "cancel_requested", cancellation_observed: false }
            : action === "diagnostics" ? {
              private_ingress: true, transport_signature_verified: true,
              installed_catalog_readable: true, temporal_configured: true,
            }
            : action === "compare_runs" ? {
              first_request_id: payload.first_request_id, second_request_id: payload.second_request_id,
              same_plan: false, same_observed_owner_results: false,
              comparison_level: "temporal_history_and_unverified_owner_receipts",
            } : {};
          return Response.json({ schema_revision: 1, action, request_id: proof.request_id, status,
            result: { ...evidence, proof_action: action, payload } });
        },
      },
    } : env;
    return worker.fetch(request, fixtureEnv, {
      waitUntil: ctx.waitUntil.bind(ctx), passThroughOnException: ctx.passThroughOnException.bind(ctx),
      access: { aud, async getIdentity() {
        return { email: env.ACCESS_ALLOWED_EMAIL, user_uuid: "32085907-1ada-4de0-89da-642cb58cbcba" };
      } },
    });
  },
};
`;

async function rpcResult(response) {
  const body = await response.text();
  assert.equal(response.status, 200, body);
  const data = response.headers.get("content-type")?.includes("text/event-stream")
    ? body.split("\n").find((line) => line.startsWith("data: "))?.slice(6) : body;
  const message = JSON.parse(data);
  assert.equal(message.error, undefined, data);
  return message.result;
}

test("one Access-authenticated stateless MCP exposes nine signed native commands on both protocols", async () => {
  const bundle = await readFile(new URL("../.cloudflare/output/v1/workers/default/bundle/index.js", import.meta.url), "utf8");
  const runtime = new Miniflare(convertV4MiniflareOptions({ workers: [{
    name: "fixture",
    modules: [{ type: "ESModule", path: resolve("fixture.mjs"), contents: fixture },
      { type: "ESModule", path: resolve("pilot.mjs"), contents: bundle }],
    compatibilityDate: "2026-11-27", compatibilityFlags: ["nodejs_compat"],
    bindings: { MCP_SERVER_URL: origin + "/mcp", ACCESS_AUD: allowedAudience,
      ACCESS_ISSUER_URL: "https://auth.example.test", ACCESS_ALLOWED_EMAIL: allowedEmail },
  }] }));
  try {
    function send(path, audience, protocol, method, params = {}, nativeMode) {
      const headers = { "content-type": "application/json", accept: "application/json, text/event-stream",
        "mcp-protocol-version": protocol, "mcp-method": method,
        "cf-access-authenticated-user-email": allowedEmail };
      if (audience) headers["x-fixture-audience"] = audience;
      if (nativeMode) headers["x-fixture-native"] = nativeMode;
      if (protocol === modern) {
        if (method === "tools/call") headers["mcp-name"] = params.name;
        params = { ...params, _meta: {
          "io.modelcontextprotocol/protocolVersion": modern,
          "io.modelcontextprotocol/clientCapabilities": {},
        } };
      }
      return runtime.dispatchFetch(origin + path, { method: "POST", headers,
        body: JSON.stringify({ jsonrpc: "2.0", id: 1, method, params }) });
    }
    assert.equal((await send("/other", allowedAudience, older, "tools/list")).status, 404);
    const initialized = await rpcResult(await send("/mcp", allowedAudience, older, "initialize", {
      protocolVersion: older, capabilities: {}, clientInfo: { name: "fixture", version: "1.0.0" },
    }));
    assert.equal(initialized.protocolVersion, older);
    assert.equal(initialized.serverInfo.name, "siteArchitect");
    assert.equal(initialized.serverInfo.version, packageInfo.version);
    for (const protocol of [older, modern]) {
      assert.equal((await send("/mcp", undefined, protocol, "tools/list")).status, 403);
      assert.equal((await send("/mcp", "other-app", protocol, "tools/list")).status, 403);
      const listed = await rpcResult(await send("/mcp", allowedAudience, protocol, "tools/list"));
      assert.deepEqual(listed.tools.map(tool => tool.name).sort(), toolNames);
      for (const tool of listed.tools) {
        assert.equal(tool.outputSchema.type, "object");
        assert.deepEqual(tool.outputSchema.required, ["schema_revision", "result"]);
      }
      const cases = [
        ["list_operations", {}], ["get_operation", { operation }], ["validate", recipe],
        ["execute", { request_id: requestId, operation, input: { raw_text: "example" } }],
        ["execute_dag", { request_id: requestId, ...recipe }],
        ["get_run", { request_id: requestId }], ["cancel_run", { request_id: requestId }],
        ["diagnostics", {}], ["compare_runs", { first_request_id: requestId, second_request_id: "f290fbc7-5f27-4b54-a41e-10c378a50460" }],
      ];
      for (const [action, args] of cases) {
        const name = "site_architect_" + action;
        const missing = await rpcResult(await send("/mcp", allowedAudience, protocol, "tools/call", { name, arguments: args }));
        assert.equal(missing.isError, true);
        assert.equal(missing.structuredContent.result.code, "private_native_route_not_configured");
        const received = await rpcResult(await send("/mcp", allowedAudience, protocol, "tools/call", { name, arguments: args }, "ok"));
        assert.notEqual(received.isError, true, JSON.stringify(received));
        assert.equal(received.structuredContent.result.action, action);
        assert.equal(received.structuredContent.result.result.proof_action, action);
        assert.deepEqual(received.structuredContent.result.result.payload, action === "execute" ? { operation, input: args.input }
          : action === "execute_dag" || action === "validate" ? recipe
            : action === "get_operation" ? { operation }
              : action === "compare_runs" ? args : {});
      }
      const bad = await rpcResult(await send("/mcp", allowedAudience, protocol, "tools/call", {
        name: "site_architect_execute", arguments: { request_id: requestId, operation, input: {} },
      }, "bad-reply"));
      assert.equal(bad.isError, true);
      assert.equal(bad.structuredContent.result.status, "start_outcome_unknown");
      const malformed = await rpcResult(await send("/mcp", allowedAudience, protocol, "tools/call", {
        name: "site_architect_execute_dag", arguments: { request_id: requestId, steps: [], tenant: "attacker" },
      }, "ok"));
      assert.equal(malformed.isError, true);
    }
  } finally { await runtime.dispose(); }
});
