import assert from "node:assert/strict";
import { createHash, createHmac } from "node:crypto";
import test from "node:test";
import { sealNativeCommand, invokeNativeCommand, signedNativeMessage, nativeResponseSchema } from "./native.ts";
import type { VerifiedSubject } from "./admission.ts";

const subject: VerifiedSubject = {
  issuer: "https://auth.example.test", resource: "https://mcp.example.test/mcp",
  subject: "32085907-1ada-4de0-89da-642cb58cbcba",
};
const key = "ab".repeat(32);
const requestId = "d54eb078-c5e9-49ba-bc6e-c3a91fa778ca";
const operation = { id: "semantic.entity_spans", revision: 1 };
const executePayload = { operation, input: { raw_text: "synthetic text" } };
const dagPayload = { steps: [{ id: "extract", operation, inputs: { input: { kind: "literal", value: { raw_text: "synthetic text" } } } }] };

test("native MCP command is bound to fixed issuer, subject, action, stable payload and 30-second validity", async () => {
  const command = await sealNativeCommand(subject, requestId, "execute", {
    operation: { id: "semantic.entity_spans", revision: 1 }, input: { b: 2, a: 1 },
  }, key, 1000, "4f4ceef7-f1af-447c-b64b-aa233033cd36");
  assert.equal(command.expires_at_unix_seconds, 1030);
  assert.equal(command.payload_json, '{"input":{"a":1,"b":2},"operation":{"id":"semantic.entity_spans","revision":1}}');
  assert.equal(command.payload_sha256_hex, createHash("sha256").update(command.payload_json).digest("hex"));
  assert.equal(command.signature_hex, createHmac("sha256", Buffer.from(key, "hex"))
    .update(signedNativeMessage(command)).digest("hex"));
  const tampered = { ...command, action: "cancel_run" as const };
  assert.notEqual(tampered.signature_hex, createHmac("sha256", Buffer.from(key, "hex"))
    .update(signedNativeMessage(tampered)).digest("hex"));
  await assert.rejects(() => sealNativeCommand(subject, "invalid", "execute", {}, key));
});

test("an uncertain native execution is never automatically retried or upgraded to accepted", async () => {
  let dispatches = 0;
  const service = { async fetch() { dispatches++; throw new Error("connection dropped after Temporal Start"); } };
  const reply = await invokeNativeCommand(service, subject, key, "execute_dag", requestId, dagPayload);
  assert.equal(dispatches, 1);
  assert.equal(reply.status, "start_outcome_unknown");
  assert.equal(reply.request_id, requestId);
  const noKey = await invokeNativeCommand(service, subject, undefined, "execute", requestId, executePayload);
  assert.equal(noKey.status, "unavailable");
  assert.equal(dispatches, 1);
});

test("native reply must strictly match action, request ID, status and response envelope", async () => {
  const badService = { async fetch() { return Response.json({
    schema_revision: 1, action: "get_run", request_id: requestId,
    status: "accepted", result: {}, owner_verified: true,
  }); } };
  const reply = await invokeNativeCommand(badService, subject, key, "execute", requestId, executePayload);
  assert.equal(reply.status, "start_outcome_unknown");
  assert.equal(reply.code, "native_reply_unattested");
});

test("each signed native command has one closed payload DTO; invalid input never dispatches", async () => {
  let dispatches = 0;
  const service = { async fetch() { dispatches++; return Response.json({}); } };
  const cases: Array<["execute" | "execute_dag" | "get_run" | "compare_runs", Record<string, unknown>]> = [
    ["execute", { ...executePayload, principal: "attacker" }],
    ["execute", { operation, input: { "unsafe.port": "x" } }],
    ["execute_dag", { steps: [], tenant: "attacker" }],
    ["get_run", { arbitrary_owner: "attacker" }],
    ["compare_runs", { first_request_id: requestId, second_request_id: requestId }],
  ];
  for (const [action, payload] of cases) {
    const reply = await invokeNativeCommand(service, subject, key, action, requestId, payload);
    assert.equal(reply.status, "invalid", action);
    assert.equal(reply.code, "invalid_or_oversized_native_command", action);
  }
  assert.equal(dispatches, 0);
  await assert.rejects(() => sealNativeCommand(subject, requestId, "get_run", { secret: true }, key));
  await assert.rejects(() => sealNativeCommand(subject, "d54eb078-c5e9-19ba-bc6e-c3a91fa778ca", "get_run", {}, key));
});

test("native recipes use their own 64KiB bound without expanding legacy 8KiB admission", async () => {
  const command = await sealNativeCommand(subject, requestId, "execute", {
    operation, input: { raw_text: "x".repeat(9_000) },
  }, key);
  assert.ok(command.payload_json.length > 8_192);
  await assert.rejects(() => sealNativeCommand(subject, requestId, "execute", {
    operation, input: { raw_text: "x".repeat(66_000) },
  }, key));
});

test("a private response cannot claim a successful action with an error or incompatible state", async () => {
  const service = { async fetch() { return Response.json({
    schema_revision: 1, action: "execute", request_id: requestId,
    status: "accepted", code: "success_without_start_proof",
  }); } };
  const forged = await invokeNativeCommand(service, subject, key, "execute", requestId, executePayload);
  assert.equal(forged.status, "start_outcome_unknown");
  assert.equal(forged.code, "native_reply_unattested");
  const impossible = await invokeNativeCommand({ async fetch() { return Response.json({
    schema_revision: 1, action: "get_run", request_id: requestId,
    status: "accepted", result: {},
  }); } }, subject, key, "get_run", requestId, {});
  assert.equal(impossible.status, "unavailable");
  assert.equal(impossible.code, "native_reply_unattested");
});

test("native error codes are a closed Rust/Worker vocabulary, not arbitrary strings", async () => {
  const identity = { schema_revision: 1, action: "get_run", request_id: requestId, status: "unavailable" };
  assert.equal(nativeResponseSchema.safeParse({ ...identity, code: "temporal_history_not_observed" }).success, true);
  assert.equal(nativeResponseSchema.safeParse({ ...identity, code: "native_reply_unattested" }).success, true);
  assert.equal(nativeResponseSchema.safeParse({ ...identity, code: "owner_verified" }).success, false);
  const forged = await invokeNativeCommand({ async fetch() { return Response.json({ ...identity, code: "unknown_native_code" }); } },
    subject, key, "get_run", requestId, {});
  assert.equal(forged.code, "native_reply_unattested");
});

test("an oversized streamed native reply cannot exhaust the Worker or downgrade Start uncertainty", async () => {
  const service = { async fetch() { return new Response(new ReadableStream({
    start(controller) { controller.enqueue(new Uint8Array(300_000)); controller.close(); },
  }), { status: 200 }); } };
  const started = await invokeNativeCommand(service, subject, key, "execute", requestId, executePayload);
  assert.equal(started.status, "start_outcome_unknown");
  assert.equal(started.code, "native_reply_too_large");
  const read = await invokeNativeCommand(service, subject, key, "get_run", requestId, {});
  assert.equal(read.status, "unavailable");
  assert.equal(read.code, "native_reply_too_large");
});
