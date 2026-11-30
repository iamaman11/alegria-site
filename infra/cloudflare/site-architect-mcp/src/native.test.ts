import assert from "node:assert/strict";
import { createHash, createHmac } from "node:crypto";
import test from "node:test";
import { sealNativeCommand, invokeNativeCommand, signedNativeMessage } from "./native.ts";
import type { VerifiedSubject } from "./admission.ts";

const subject: VerifiedSubject = {
  issuer: "https://auth.example.test", resource: "https://mcp.example.test/mcp",
  subject: "32085907-1ada-4de0-89da-642cb58cbcba",
};
const key = "ab".repeat(32);
const requestId = "d54eb078-c5e9-49ba-bc6e-c3a91fa778ca";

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
  const reply = await invokeNativeCommand(service, subject, key, "execute_dag", requestId, { steps: [] });
  assert.equal(dispatches, 1);
  assert.equal(reply.status, "start_outcome_unknown");
  assert.equal(reply.request_id, requestId);
  const noKey = await invokeNativeCommand(service, subject, undefined, "execute", requestId, {});
  assert.equal(noKey.status, "unavailable");
  assert.equal(dispatches, 1);
});

test("native reply must strictly match action, request ID, status and response envelope", async () => {
  const badService = { async fetch() { return Response.json({
    schema_revision: 1, action: "get_run", request_id: requestId,
    status: "accepted", result: {}, owner_verified: true,
  }); } };
  const reply = await invokeNativeCommand(badService, subject, key, "execute", requestId, {});
  assert.equal(reply.status, "start_outcome_unknown");
  assert.equal(reply.code, "native_reply_unattested");
});
