import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { convertV4MiniflareOptions, Miniflare } from "miniflare";

const audience = "stage-25-acceptance";
const email = "editor@stage-25.example.test";
const protocol = "2025-06-18";

// The only simulated boundary is the login to an isolated Access application.
// The exact Worker bundle signs each actual request sent to the Rust ingress.
const accessFixture = `
import worker from "./pilot.mjs";
export default {
  fetch(request, env, ctx) {
    return worker.fetch(request, env, {
      ...ctx,
      waitUntil: ctx.waitUntil.bind(ctx),
      passThroughOnException: ctx.passThroughOnException.bind(ctx),
      access: {
        aud: env.ACCESS_AUD,
        getIdentity: async () => ({ email: env.ACCESS_ALLOWED_EMAIL, user_uuid: env.FIXTURE_SUBJECT }),
      },
    });
  },
};
`;

export async function connect({ address, keyFile, issuer, resource, subject }) {
  const native = new URL(address);
  assert.equal(native.protocol, "http:");
  assert.equal(native.hostname, "127.0.0.1", "use an isolated loopback native listener");
  assert.equal(native.pathname, "/v1/site-architect/command");
  assert.equal(native.username + native.password + native.search + native.hash, "");
  const signingKey = (await readFile(keyFile, "utf8")).trim();
  assert.match(signingKey, /^[0-9a-f]{64}$/);
  const worker = await readFile(
    new URL("../../.cloudflare/output/v1/workers/default/bundle/index.js", import.meta.url), "utf8",
  );
  const calls = [];
  let fault;
  const runtime = new Miniflare(convertV4MiniflareOptions({
    handleStructuredLogs: (log) => console.error(JSON.stringify(log)),
    workers: [{
    name: "stage-25-acceptance",
    modules: [
      { type: "ESModule", path: resolve("access-fixture.mjs"), contents: accessFixture },
      { type: "ESModule", path: resolve("pilot.mjs"), contents: worker },
    ],
    compatibilityDate: "2026-11-27",
    compatibilityFlags: ["nodejs_compat"],
    bindings: {
      ACCESS_AUD: audience,
      ACCESS_ALLOWED_EMAIL: email,
      ACCESS_ISSUER_URL: issuer,
      MCP_SERVER_URL: resource,
      FIXTURE_SUBJECT: subject,
      NATIVE_MCP_SIGNING_KEY_HEX: signingKey,
    },
    serviceBindings: {
      NATIVE_COMMAND: async (request) => {
        assert.equal(new URL(request.url).pathname, native.pathname);
        const body = await request.text();
        const { action, request_id } = JSON.parse(body);
        const drop = action === "execute" ? fault : undefined;
        if (drop) fault = undefined;
        calls.push({ action, forwarded: drop?.point !== "before" });
        if (drop?.point === "before") throw new Error("test transport disconnected before forwarding");
        const response = await fetch(native, {
          method: "POST",
          headers: { "content-type": "application/json" },
          body,
          redirect: "error",
          signal: AbortSignal.timeout(45_000),
        });
        if (drop?.point === "after") {
          await response.arrayBuffer();
          assert.equal(response.status, 200);
          await drop.committed?.(request_id);
          throw new Error("test transport disconnected after native reply");
        }
        return response;
      },
    },
  }] }));

  const measurements = [];
  function session() {
    let id = 0;
    async function rpc(method, params, type) {
      const requestId = ++id;
      const start = performance.now();
      const from = calls.length;
      const response = await runtime.dispatchFetch(resource, {
        method: "POST",
        headers: {
          "content-type": "application/json",
          "accept": "application/json, text/event-stream",
          "mcp-protocol-version": protocol,
          "mcp-method": method,
        },
        body: JSON.stringify({ jsonrpc: "2.0", id: requestId, method, params }),
      });
      assert.equal(response.status, 200);
      const body = await response.text();
      const data = response.headers.get("content-type")?.includes("text/event-stream")
        ? body.split("\n").find((line) => line.startsWith("data: "))?.slice(6)
        : body;
      const result = JSON.parse(data);
      assert.equal(result.id, requestId);
      assert.equal(result.error, undefined);
      const observed = calls.slice(from);
      measurements.push({
        type,
        tool: params.name,
        bytes: Buffer.byteLength(body),
        elapsed_ms: performance.now() - start,
        native_reads: observed.filter(({action, forwarded}) =>
          forwarded && ["get_run", "list_operations", "get_operation", "diagnostics"].includes(action),
        ).length,
        native_starts: observed.filter(({action, forwarded}) => forwarded && action === "execute").length,
      });
      return result.result;
    }
    return {
      async open() {
        const result = await rpc("initialize", {
          protocolVersion: protocol,
          capabilities: {},
          clientInfo: { name: "stage-25-acceptance", version: "1" },
        }, "session");
        assert.equal(result.protocolVersion, protocol);
        assert.equal(result.serverInfo.name, "siteArchitect");
      },
      async call(action, args, type = "operation") {
        const reply = await rpc("tools/call", {
          name: "site_architect_" + action,
          arguments: args,
        }, type);
        const body = reply.structuredContent;
        assert.equal(body?.schema_revision, 1, reply.content?.[0]?.text);
        return body.result;
      },
    };
  }
  return {
    session,
    measurements,
    dropNextExecution(point, committed) {
      assert.equal(fault, undefined);
      assert.ok(point === "before" || point === "after");
      fault = { point, committed };
    },
    close: () => runtime.dispose(),
  };
}
