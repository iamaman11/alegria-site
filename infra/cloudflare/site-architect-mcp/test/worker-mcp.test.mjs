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

// Only this outer test module supplies the simulated Access context.
// The imported Worker is the exact bundle produced by the dry run.
const fixture = `
import worker from "./pilot.mjs";
export default {
  fetch(request, env, ctx) {
    const aud = request.headers.get("X-Fixture-Audience");
    if (!aud) return worker.fetch(request, env, ctx);
    const admissionMode = request.headers.get("X-Fixture-Admission");
    const fixtureEnv = ["reserved", "execute", "status", "catalog", "preview"].includes(admissionMode) ? {
      ...env,
      ADMISSION_SIGNING_KEY_HEX: "ab".repeat(32),
      ONE_STEP_ADMISSION: {
        async fetch(admission) {
          const proof = await admission.json();
          const { request_id } = proof;
          const path = new URL(admission.url).pathname;
          if (admissionMode === "catalog") {
            if (path !== "/v1/one-step/catalog" || proof.scope !== "site_architect.catalog") {
              return Response.json({ code: "wrong_scope_or_route" }, { status: 403 });
            }
            return Response.json({
              schema_revision: 1, status: "available", operations: [{
                operation: { id: "semantic.entity_spans", revision: 1 },
                input_schema: { id: "semantic.entity_span_input", revision: 1 },
                output_schema: { id: "semantic.entity_span_output", revision: 1 },
                owner: "semantic_extraction", effect_policy: "zero_effect",
              }],
            });
          }
          if (admissionMode === "preview") {
            if (path !== "/v1/one-step/preview" || proof.scope !== "site_architect.preview_pure") {
              return Response.json({ code: "wrong_scope_or_route" }, { status: 403 });
            }
            if (proof.operation.id !== "semantic.entity_spans" || proof.operation.revision !== 1
              || JSON.parse(proof.input_json).section_id !== "s1") {
              return Response.json({ code: "invalid_preview_input" }, { status: 403 });
            }
            return Response.json({
              schema_revision: 1, status: "candidate_only", request_id,
              operation: proof.operation,
              input_schema: { id: "semantic.entity_span_input", revision: 1 },
              input_sha256_hex: proof.input_sha256_hex,
              plan_hash: "f".repeat(64), owner_validation: "not_performed",
              sql_grant: "not_issued", execution: "not_started",
            });
          }
          if (admissionMode === "execute") {
            if (path !== "/v1/one-step/execute" || proof.scope !== "site_architect.execute_pure") {
              return Response.json({ code: "wrong_scope_or_route" }, { status: 403 });
            }
            if (proof.operation.id !== "semantic.entity_spans" || proof.operation.revision !== 1
              || JSON.parse(proof.input_json).section_id !== "s1") {
              return Response.json({ code: "invalid_execution_input" }, { status: 403 });
            }
            return Response.json({
              schema_revision: 1, request_id, status: "request_reserved",
              code: "one_use_reserved_execution_unverified",
            });
          }
          if (admissionMode === "status") {
            if (path !== "/v1/one-step/status" || proof.scope !== "site_architect.status_one") {
              return Response.json({ code: "wrong_scope_or_route" }, { status: 403 });
            }
            return Response.json({
              schema_revision: 1,
              operation: "site_architect_read_granted_single_v1",
              status: "grant_reserved_outcome_unverified",
              request_id,
              canonical_run_id: "d1d8d3cf-1473-42be-9c8d-d065425e97b3",
              parent_workflow_id: "alegria-operation-dag-v2-d1d8d3cf-1473-42be-9c8d-d065425e97b3",
              grant_state: "reserved",
              authorization_currently_active: false,
              temporal_start_history_attestation: "unavailable_or_unverified",
              execution: "not_confirmed",
              owner_admission: "not_issued_by_status",
              next_action: "Inspect native Temporal history independently",
            });
          }
          if (path !== "/v1/one-step" || proof.scope !== "site_architect.run_one") {
            return Response.json({ code: "wrong_scope_or_route" }, { status: 403 });
          }
          return Response.json({
            schema_revision: 1, request_id, status: "request_reserved",
            code: "one_use_reserved_execution_unverified",
          });
        },
      },
    } : env;
    return worker.fetch(request, fixtureEnv, {
      waitUntil: ctx.waitUntil.bind(ctx),
      passThroughOnException: ctx.passThroughOnException.bind(ctx),
      access: {
        aud,
        async getIdentity() {
          return { email: env.ACCESS_ALLOWED_EMAIL, user_uuid: "32085907-1ada-4de0-89da-642cb58cbcba" };
        },
      },
    });
  },
};
`;

async function rpcResult(response) {
  const body = await response.text();
  assert.equal(response.status, 200, body);
  const data = response.headers.get("content-type")?.includes("text/event-stream")
    ? body.split("\n").find((line) => line.startsWith("data: "))?.slice(6)
    : body;
  const message = JSON.parse(data);
  assert.equal(message.error, undefined);
  return message.result;
}

test("the Worker serves both stateless MCP versions behind the same Access gate", async () => {
  const bundle = await readFile(
    new URL("../.cloudflare/output/v1/workers/default/bundle/index.js", import.meta.url),
    "utf8",
  );
  const runtime = new Miniflare(convertV4MiniflareOptions({ workers: [{
    name: "fixture",
    modules: [
      { type: "ESModule", path: resolve("fixture.mjs"), contents: fixture },
      { type: "ESModule", path: resolve("pilot.mjs"), contents: bundle },
    ],
    compatibilityDate: "2026-11-27",
    compatibilityFlags: ["nodejs_compat"],
    bindings: {
      MCP_SERVER_URL: origin + "/mcp",
      ACCESS_AUD: allowedAudience,
      ACCESS_ISSUER_URL: "https://auth.example.test",
      ACCESS_ALLOWED_EMAIL: allowedEmail,
    },
  }] }));
  try {
    function send(path, audience, protocol, method, params = {}, admissionMode = undefined) {
      const headers = {
        "content-type": "application/json",
        accept: "application/json, text/event-stream",
        "mcp-protocol-version": protocol,
        "mcp-method": method,
        "cf-access-authenticated-user-email": allowedEmail,
      };
      if (audience) headers["x-fixture-audience"] = audience;
      if (admissionMode) headers["x-fixture-admission"] = admissionMode === true ? "reserved" : admissionMode;
      if (protocol === modern) {
        if (method === "tools/call") headers["mcp-name"] = params.name;
        params = {
          ...params,
          _meta: {
            "io.modelcontextprotocol/protocolVersion": modern,
            "io.modelcontextprotocol/clientCapabilities": {},
          },
        };
      }
      return runtime.dispatchFetch(origin + path, {
        method: "POST",
        headers,
        body: JSON.stringify({ jsonrpc: "2.0", id: 1, method, params }),
      });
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
      assert.deepEqual(listed.tools.map((tool) => tool.name).sort(), ["site_architect_execute_one", "site_architect_list_operations", "site_architect_prepare_one", "site_architect_request_status", "site_architect_run_one"]);
      for (const tool of listed.tools) {
        assert.equal(tool.outputSchema.type, "object");
        assert.deepEqual(tool.outputSchema.required, ["schema_revision", "result"]);
      }
      const missingCatalog = await rpcResult(await send("/mcp", allowedAudience, protocol, "tools/call", {
        name: "site_architect_list_operations", arguments: {},
      }));
      assert.equal(missingCatalog.isError, true);
      assert.equal(missingCatalog.structuredContent.result.code, "private_admission_not_configured");
      const installed = await rpcResult(await send("/mcp", allowedAudience, protocol, "tools/call", {
        name: "site_architect_list_operations", arguments: {},
      }, "catalog"));
      assert.notEqual(installed.isError, true);
      assert.equal(installed.structuredContent.result.status, "available");
      assert.equal(installed.structuredContent.result.operations[0].operation.id, "semantic.entity_spans");
      const prepareArgs = {
        operation: { id: "semantic.entity_spans", revision: 1 },
        input: { section_id: "s1", raw_text: "текст без поставщика" },
      };
      const noPreview = await rpcResult(await send("/mcp", allowedAudience, protocol, "tools/call", {
        name: "site_architect_prepare_one", arguments: prepareArgs,
      }));
      assert.equal(noPreview.isError, true);
      assert.equal(noPreview.structuredContent.result.code, "private_admission_not_configured");
      const prepared = await rpcResult(await send("/mcp", allowedAudience, protocol, "tools/call", {
        name: "site_architect_prepare_one", arguments: prepareArgs,
      }, "preview"));
      assert.notEqual(prepared.isError, true, JSON.stringify(prepared));
      assert.equal(prepared.structuredContent.result.status, "candidate_only");
      assert.deepEqual(prepared.structuredContent.result.operation, prepareArgs.operation);
      assert.equal(prepared.structuredContent.result.owner_validation, "not_performed");
      assert.equal(prepared.structuredContent.result.sql_grant, "not_issued");
      assert.equal(prepared.structuredContent.result.execution, "not_started");
      const called = await rpcResult(await send("/mcp", allowedAudience, protocol, "tools/call", {
        name: "site_architect_run_one",
        arguments: { request_id: "d54eb078-c5e9-49ba-bc6e-c3a91fa778ca" },
      }));
      assert.equal(JSON.parse(called.content[0].text).code, "private_admission_not_configured");
      assert.deepEqual(called.structuredContent, {
        schema_revision: 1,
        result: JSON.parse(called.content[0].text),
      });
      const requestId = "d54eb078-c5e9-49ba-bc6e-c3a91fa778ca";
      const executeArgs = { request_id: requestId, ...prepareArgs };
      const unconfiguredExecute = await rpcResult(await send("/mcp", allowedAudience, protocol, "tools/call", {
        name: "site_architect_execute_one", arguments: executeArgs,
      }));
      assert.equal(unconfiguredExecute.isError, true);
      assert.equal(unconfiguredExecute.structuredContent.result.code, "private_admission_not_configured");
      const executed = await rpcResult(await send("/mcp", allowedAudience, protocol, "tools/call", {
        name: "site_architect_execute_one", arguments: executeArgs,
      }, "execute"));
      assert.notEqual(executed.isError, true, JSON.stringify(executed));
      assert.deepEqual(executed.structuredContent, {
        schema_revision: 1, result: {
          request_id: requestId, status: "request_reserved", code: "one_use_reserved_execution_unverified",
        },
      });
      const crossScopeExecute = await rpcResult(await send("/mcp", allowedAudience, protocol, "tools/call", {
        name: "site_architect_execute_one", arguments: executeArgs,
      }, "reserved"));
      assert.equal(crossScopeExecute.isError, true);
      assert.equal(crossScopeExecute.structuredContent.result.status, "start_outcome_unknown");
      const reserved = await rpcResult(await send("/mcp", allowedAudience, protocol, "tools/call", {
        name: "site_architect_run_one",
        arguments: { request_id: requestId },
      }, true));
      assert.notEqual(reserved.isError, true, JSON.stringify(reserved));
      assert.deepEqual(reserved.structuredContent, {
        schema_revision: 1,
        result: {
          request_id: requestId,
          status: "request_reserved",
          code: "one_use_reserved_execution_unverified",
        },
      });
      const unavailable = await rpcResult(await send("/mcp", allowedAudience, protocol, "tools/call", {
        name: "site_architect_request_status",
        arguments: { request_id: requestId },
      }));
      assert.equal(unavailable.isError, true);
      assert.deepEqual(unavailable.structuredContent, {
        schema_revision: 1,
        result: {
          request_id: requestId,
          status: "status_unavailable",
          code: "private_admission_not_configured",
        },
      });
      const observed = await rpcResult(await send("/mcp", allowedAudience, protocol, "tools/call", {
        name: "site_architect_request_status",
        arguments: { request_id: requestId },
      }, "status"));
      assert.notEqual(observed.isError, true, JSON.stringify(observed));
      assert.equal(observed.structuredContent.schema_revision, 1);
      assert.equal(observed.structuredContent.result.status, "observed");
      assert.equal(observed.structuredContent.result.request_id, requestId);
      assert.equal(observed.structuredContent.result.observation.status, "grant_reserved_outcome_unverified");
      assert.equal(observed.structuredContent.result.observation.execution, "not_confirmed");
      assert.equal(observed.structuredContent.result.observation.owner_admission, "not_issued_by_status");
      const crossScopeRefused = await rpcResult(await send("/mcp", allowedAudience, protocol, "tools/call", {
        name: "site_architect_request_status",
        arguments: { request_id: requestId },
      }, "reserved"));
      assert.equal(crossScopeRefused.isError, true);
      assert.equal(crossScopeRefused.structuredContent.result.status, "status_unavailable");
    }
  } finally {
    await runtime.dispose();
  }
});
