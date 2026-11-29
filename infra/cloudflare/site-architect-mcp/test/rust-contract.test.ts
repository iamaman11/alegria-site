import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import test from "node:test";
import { admissionReplyV1Schema, signedOneStepAdmissionV1Schema } from "../src/wire.ts";
import { parseAdmissionReply, signedAdmissionMessage } from "../src/admission.ts";
import { createHmac } from "node:crypto";

test("native ingress DTOs conform to Worker schemas and signature bytes", () => {
  const json = execFileSync("cargo", ["run", "--quiet", "--locked", "--manifest-path", "../../../app/rust/Cargo.toml", "-p", "operation_protocol", "--example", "mcp_wire_fixture"], { encoding: "utf8" });
  const fixture: unknown = JSON.parse(json);
  assert.ok(fixture && typeof fixture === "object" && "admission" in fixture && "replies" in fixture);
  const admission = signedOneStepAdmissionV1Schema.parse(fixture.admission);
  assert.equal(createHmac("sha256", Buffer.alloc(32, 0xab)).update(signedAdmissionMessage(admission)).digest("hex"), admission.signature_hex);
  assert.ok(Array.isArray(fixture.replies));
  assert.equal(fixture.replies.length, 3);
  for (const raw of fixture.replies) {
    const result = admissionReplyV1Schema.parse(raw);
    assert.equal(parseAdmissionReply(raw, admission.request_id).code, result.code);
    assert.equal(admissionReplyV1Schema.safeParse({ ...result, extra: true }).success, false);
  }
});
