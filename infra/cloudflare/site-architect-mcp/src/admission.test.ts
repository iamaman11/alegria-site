import assert from "node:assert/strict";
import test from "node:test";
import {
  admitOneStep,
  canonicalInlineInputJson,
  executeInlinePureStep,
  parseAdmissionReply,
  readOneStepStatus,
  readInstalledPureCatalog,
  previewInlinePureStep,
  sealInlinePurePreview,
  signedInlinePurePreviewMessage,
  sealInlinePureApproval,
  signedInlinePureApprovalMessage,
  sealInlinePureExecution,
  signedInlinePureExecutionMessage,
  sealPureCatalog,
  sealOneStepAdmission,
  sealOneStepStatus,
  signedAdmissionMessage,
  validRequestId,
  validVerifiedSubject,
  type AdmissionService,
  type SignedOneStepAdmissionV1,
  type VerifiedSubject,
} from "./admission.ts";

const requestId = "d54eb078-c5e9-49ba-bc6e-c3a91fa778ca";
const signingKeyHex = "ab".repeat(32);
const subject: VerifiedSubject = {
  issuer: "https://auth.example.org",
  subject: "verified-human-123",
  resource: "https://mcp.example.org/mcp",
};

const safeNativeStatus = {
  schema_revision: 1,
  operation: "site_architect_read_granted_single_v1",
  status: "grant_reserved_outcome_unverified",
  request_id: requestId,
  canonical_run_id: "d1d8d3cf-1473-42be-9c8d-d065425e97b3",
  parent_workflow_id: "alegria-operation-dag-v2-d1d8d3cf-1473-42be-9c8d-d065425e97b3",
  grant_state: "reserved",
  authorization_currently_active: false,
  temporal_start_history_attestation: "unavailable_or_unverified",
  execution: "not_confirmed",
  owner_admission: "not_issued_by_status",
  next_action: "Check native Temporal history independently before relying on an execution result.",
} as const;

test("reject malformed, nil or caller-shaped request IDs", () => {
  assert.equal(validRequestId(requestId), true);
  for (const input of ["", "00000000-0000-0000-0000-000000000000", "foo", "/etc/passwd", requestId.toUpperCase(), 22, null]) {
    assert.equal(validRequestId(input), false);
  }
});

test("verified subject must come from configured HTTPS resource, never an injected URL", () => {
  assert.equal(validVerifiedSubject(subject), true);
  for (const bad of [
    { ...subject, issuer: "http://auth.example.org" },
    { ...subject, subject: "tenant\nowner" },
    { ...subject, resource: "https://mcp.example.org/other" },
    { ...subject, resource: "https://mcp.example.org/mcp?admin=1" },
    { ...subject, resource: "https://admin:secret@mcp.example.org/mcp" },
  ]) assert.equal(validVerifiedSubject(bad), false);
  assert.equal(validVerifiedSubject({ ...subject, subject: 42 } as unknown as VerifiedSubject), false);
});

test("no private admission binding never attempts a Start", async () => {
  assert.deepEqual(await admitOneStep(undefined, subject, requestId, signingKeyHex), {
    status: "launch_blocked", code: "private_admission_not_configured", request_id: requestId,
  });
});

test("unverified identity and invalid IDs cannot reach a configured service", async () => {
  let calls = 0;
  const service: AdmissionService = { fetch: async () => { calls++; throw Error("must not be called"); } };
  assert.equal((await admitOneStep(service, undefined, requestId, signingKeyHex)).code, "verified_identity_unavailable");
  assert.equal((await admitOneStep(service, subject, "../../secrets", signingKeyHex)).code, "invalid_request_id");
  assert.equal((await admitOneStep(service, subject, requestId, undefined)).code, "private_admission_signing_key_not_configured");
  assert.equal(calls, 0);
});

test("one-step attestation is scoped, 30-second HMAC-bound and cannot be modified", async () => {
  const signed = await sealOneStepAdmission(subject, requestId, signingKeyHex, 1_900_000_000);
  const bytes = Uint8Array.from(signingKeyHex.match(/../g)!, (pair) => Number.parseInt(pair, 16));
  const key = await crypto.subtle.importKey("raw", bytes, { name: "HMAC", hash: "SHA-256" }, false, ["verify"]);
  const decode = (hex: string) => Uint8Array.from(hex.match(/../g)!, (pair) => Number.parseInt(pair, 16));
  const unsigned = (({ signature_hex: _discard, ...fields }) => fields)(signed);
  assert.equal(signed.scope, "site_architect.run_one");
  assert.equal(signed.expires_at_unix_seconds - signed.issued_at_unix_seconds, 30);
  assert.equal(await crypto.subtle.verify("HMAC", key, decode(signed.signature_hex), new TextEncoder().encode(signedAdmissionMessage(unsigned))), true);
  assert.equal(await crypto.subtle.verify("HMAC", key, decode(signed.signature_hex), new TextEncoder().encode(signedAdmissionMessage({ ...unsigned, subject: "forged" }))), false);
  const fixed = { ...unsigned, nonce: "c62d0fe6-49a4-4b15-9ced-1dc3e0c6300d" };
  const staticMessage = signedAdmissionMessage({ ...fixed, issued_at_unix_seconds: 1_900_000_000, expires_at_unix_seconds: 1_900_000_030 });
  const staticMac = new Uint8Array(await crypto.subtle.sign("HMAC", await crypto.subtle.importKey("raw", bytes, { name: "HMAC", hash: "SHA-256" }, false, ["sign"]), new TextEncoder().encode(staticMessage)));
  assert.equal(Array.from(staticMac, (value) => value.toString(16).padStart(2, "0")).join(""), "c02cd955c775580df128b99f73873c1443b19575b8f4e552f5b53e4d1d70eaea");
  await assert.rejects(sealOneStepAdmission(subject, requestId, "bad-secret", 1_900_000_000));
});

test("status and Start proofs are cryptographically separated; neither scope can be relabeled", async () => {
  const start = await sealOneStepAdmission(subject, requestId, signingKeyHex, 1_900_000_000);
  const status = await sealOneStepStatus(subject, requestId, signingKeyHex, 1_900_000_000);
  const bytes = Uint8Array.from(signingKeyHex.match(/../g)!, (pair) => Number.parseInt(pair, 16));
  const key = await crypto.subtle.importKey("raw", bytes, { name: "HMAC", hash: "SHA-256" }, false, ["verify"]);
  const decode = (hex: string) => Uint8Array.from(hex.match(/../g)!, (pair) => Number.parseInt(pair, 16));
  const unsigned = ({ signature_hex: _discard, ...fields }: typeof start | typeof status) => fields;
  assert.equal(start.scope, "site_architect.run_one");
  assert.equal(status.scope, "site_architect.status_one");
  assert.equal(status.expires_at_unix_seconds - status.issued_at_unix_seconds, 30);
  assert.equal(await crypto.subtle.verify("HMAC", key, decode(status.signature_hex), new TextEncoder().encode(signedAdmissionMessage(unsigned(status)))), true);
  assert.equal(await crypto.subtle.verify("HMAC", key, decode(status.signature_hex), new TextEncoder().encode(signedAdmissionMessage({ ...unsigned(status), scope: "site_architect.run_one" }))), false);
  assert.equal(await crypto.subtle.verify("HMAC", key, decode(start.signature_hex), new TextEncoder().encode(signedAdmissionMessage({ ...unsigned(start), scope: "site_architect.status_one" }))), false);
  await assert.rejects(sealOneStepStatus(subject, requestId, "bad-secret", 1_900_000_000));
});

test("catalog has a third HMAC scope and cannot invoke Start or status", async () => {
  const catalog = await sealPureCatalog(subject, requestId, signingKeyHex, 1_900_000_000);
  const fixedCatalogMessage = signedAdmissionMessage({
    schema_revision: 1, request_id: requestId, issuer: subject.issuer,
    audience: subject.resource, subject: subject.subject, scope: "site_architect.catalog",
    issued_at_unix_seconds: 1_900_000_000,
    expires_at_unix_seconds: 1_900_000_030,
    nonce: "c62d0fe6-49a4-4b15-9ced-1dc3e0c6300d",
  });
  const staticKey = await crypto.subtle.importKey("raw", Uint8Array.from(signingKeyHex.match(/../g)!, (part) => Number.parseInt(part, 16)), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
  const signature = new Uint8Array(await crypto.subtle.sign("HMAC", staticKey, new TextEncoder().encode(fixedCatalogMessage)));
  assert.equal(Array.from(signature, (value) => value.toString(16).padStart(2, "0")).join(""), "f3a6f36be9a917f5c656df916084b69e65cac3c457448bdeede79c7375f15275");
  const start = await sealOneStepAdmission(subject, requestId, signingKeyHex, 1_900_000_000);
  assert.equal(catalog.scope, "site_architect.catalog");
  assert.notEqual(catalog.signature_hex, start.signature_hex);
  const keyBytes = Uint8Array.from(signingKeyHex.match(/../g)!, (part) => Number.parseInt(part, 16));
  const key = await crypto.subtle.importKey("raw", keyBytes, { name: "HMAC", hash: "SHA-256" }, false, ["verify"]);
  const unsigned = (({ signature_hex: _removed, ...body }) => body)(catalog);
  const bytes = Uint8Array.from(catalog.signature_hex.match(/../g)!, (part) => Number.parseInt(part, 16));
  assert.equal(await crypto.subtle.verify("HMAC", key, bytes, new TextEncoder().encode(signedAdmissionMessage(unsigned))), true);
  assert.equal(await crypto.subtle.verify("HMAC", key, bytes, new TextEncoder().encode(signedAdmissionMessage({ ...unsigned, scope: "site_architect.run_one" }))), false);
});

test("inline pure preview binds exact Access subject, operation and UTF-8 input bytes", async () => {
  const operation = { id: "semantic.entity_spans", revision: 1 };
  const inputJson = '{"section_id":"s1","raw_text":"one EUR"}';
  const proof = await sealInlinePurePreview(
    subject, requestId, operation, inputJson, signingKeyHex, 1_900_000_000,
    "c62d0fe6-49a4-4b15-9ced-1dc3e0c6300d",
  );
  assert.equal(proof.scope, "site_architect.preview_pure");
  assert.equal(proof.input_sha256_hex, "decc8916ad67b76e378340471e2a805249436aadad851c443840a62fb6aa886d");
  assert.equal(proof.signature_hex, "c88aec2203bae18c31439ef4688a4bfcacdce3c79abd0d01f39be03562dce171");
  const key = await crypto.subtle.importKey("raw", Uint8Array.from(signingKeyHex.match(/../g)!, (part) => parseInt(part, 16)), { name: "HMAC", hash: "SHA-256" }, false, ["verify"]);
  const decode = (hex: string) => Uint8Array.from(hex.match(/../g)!, (part) => parseInt(part, 16));
  const unsigned = (({ signature_hex: _removed, ...fields }) => fields)(proof);
  assert.equal(await crypto.subtle.verify("HMAC", key, decode(proof.signature_hex), new TextEncoder().encode(signedInlinePurePreviewMessage(unsigned))), true);
  assert.equal(await crypto.subtle.verify("HMAC", key, decode(proof.signature_hex), new TextEncoder().encode(signedInlinePurePreviewMessage({ ...unsigned, operation: { ...operation, revision: 2 } }))), false);
  assert.equal(await crypto.subtle.verify("HMAC", key, decode(proof.signature_hex), new TextEncoder().encode(signedInlinePurePreviewMessage({ ...unsigned, subject: "forged-user" }))), false);
  assert.notEqual(proof.signature_hex, (await sealOneStepAdmission(subject, requestId, signingKeyHex, 1_900_000_000)).signature_hex);
  await assert.rejects(sealInlinePurePreview(subject, requestId, operation, "x".repeat(8193), signingKeyHex, 1_900_000_000));
  await assert.rejects(sealInlinePurePreview(subject, requestId, { ...operation, revision: 0 }, inputJson, signingKeyHex, 1_900_000_000));
});

test("SQL-approval proof has a separate HMAC domain and cannot replay a preview", async () => {
  const operation = { id: "semantic.entity_spans", revision: 1 };
  const input = '{"section_id":"s1","raw_text":"one EUR"}';
  const nonce = "c62d0fe6-49a4-4b15-9ced-1dc3e0c6300d";
  const approval = await sealInlinePureApproval(subject, requestId, operation,
    input, signingKeyHex, 1_900_000_000, nonce);
  const preview = await sealInlinePurePreview(subject, requestId, operation,
    input, signingKeyHex, 1_900_000_000, nonce);
  assert.equal(approval.scope, "site_architect.approve_pure");
  assert.notEqual(approval.signature_hex, preview.signature_hex);
  const key = await crypto.subtle.importKey("raw", Uint8Array.from(signingKeyHex.match(/../g)!,
    (part) => parseInt(part, 16)), { name: "HMAC", hash: "SHA-256" }, false, ["verify"]);
  const decode = (hex: string) => Uint8Array.from(hex.match(/../g)!, (part) => parseInt(part, 16));
  const unsigned = (({ signature_hex: _removed, ...fields }) => fields)(approval);
  const verify = (message: string) => crypto.subtle.verify("HMAC", key,
    decode(approval.signature_hex), new TextEncoder().encode(message));
  assert.equal(await verify(signedInlinePureApprovalMessage(unsigned)), true);
  assert.equal(await verify(signedInlinePurePreviewMessage({ ...unsigned, scope: "site_architect.preview_pure" })), false);
  assert.equal(await verify(signedInlinePureApprovalMessage({ ...unsigned, subject: "forged-user" })), false);
  assert.equal(await verify(signedInlinePureApprovalMessage({ ...unsigned, input_sha256_hex: "0".repeat(64) })), false);
});

test("inline pure execution proof cannot substitute for either preview, approval or legacy Start", async () => {
  const operation = { id: "semantic.entity_spans", revision: 1 };
  const input = '{"raw_text":"one EUR","section_id":"s1"}';
  const nonce = "c62d0fe6-49a4-4b15-9ced-1dc3e0c6300d";
  const executed = await sealInlinePureExecution(subject, requestId, operation,
    input, signingKeyHex, 1_900_000_000, nonce);
  const approved = await sealInlinePureApproval(subject, requestId, operation,
    input, signingKeyHex, 1_900_000_000, nonce);
  const previewed = await sealInlinePurePreview(subject, requestId, operation,
    input, signingKeyHex, 1_900_000_000, nonce);
  assert.equal(executed.scope, "site_architect.execute_pure");
  assert.equal(executed.expires_at_unix_seconds - executed.issued_at_unix_seconds, 30);
  assert.notEqual(executed.signature_hex, approved.signature_hex);
  assert.notEqual(executed.signature_hex, previewed.signature_hex);
  const key = await crypto.subtle.importKey("raw", Uint8Array.from(signingKeyHex.match(/../g)!,
    (part) => parseInt(part, 16)), { name: "HMAC", hash: "SHA-256" }, false, ["verify"]);
  const decode = (hex: string) => Uint8Array.from(hex.match(/../g)!, (part) => parseInt(part, 16));
  const unsigned = (({ signature_hex: _removed, ...fields }) => fields)(executed);
  const verify = (message: string) => crypto.subtle.verify("HMAC", key,
    decode(executed.signature_hex), new TextEncoder().encode(message));
  assert.equal(await verify(signedInlinePureExecutionMessage(unsigned)), true);
  assert.equal(await verify(signedInlinePureExecutionMessage({ ...unsigned, subject: "forged" })), false);
  assert.equal(await verify(signedInlinePureExecutionMessage({ ...unsigned, operation: { ...operation, revision: 2 } })), false);
  assert.equal(await verify(signedInlinePureExecutionMessage({ ...unsigned, input_sha256_hex: "f".repeat(64) })), false);
  assert.equal(await verify(signedInlinePureApprovalMessage({ ...unsigned, scope: "site_architect.approve_pure" })), false);
  assert.equal(await verify(signedInlinePurePreviewMessage({ ...unsigned, scope: "site_architect.preview_pure" })), false);
  assert.notEqual(executed.signature_hex, (await sealOneStepAdmission(subject, requestId, signingKeyHex, 1_900_000_000)).signature_hex);
});

test("inline JSON is stable across key ordering and rejects oversized or non-JSON inputs", () => {
  const one = { section_id: "s1", raw_text: "текст", metadata: { z: 2, a: [true, { y: null, x: "v" }] } };
  const two = { metadata: { a: [true, { x: "v", y: null }], z: 2 }, raw_text: "текст", section_id: "s1" };
  assert.equal(canonicalInlineInputJson(one), canonicalInlineInputJson(two));
  assert.equal(canonicalInlineInputJson({ b: 2, a: 1 }), '{"a":1,"b":2}');
  for (const bad of [null, [], { text: undefined }, { text: Number.NaN }, { text: "x".repeat(9000) },
    { nested: Array.from({ length: 4097 }, () => null) }, Object.assign(Object.create({ forged: true }), { okay: true })]) {
    assert.throws(() => canonicalInlineInputJson(bad as Record<string, unknown>));
  }
});

test("Access-bound pure execute passes exact selected bytes once to the private ingress", async () => {
  const operation = { id: "semantic.entity_spans", revision: 1 };
  const input = { section_id: "s1", raw_text: "без поставщика" };
  let calls = 0;
  const service: AdmissionService = { fetch: async (request) => {
    calls++;
    assert.equal(request.url, "http://admission.internal/v1/one-step/execute");
    assert.equal(request.method, "POST");
    assert.equal(request.redirect, "manual");
    assert.equal(request.headers.get("authorization"), null);
    const body = await request.json() as Awaited<ReturnType<typeof sealInlinePureExecution>>;
    assert.equal(body.scope, "site_architect.execute_pure");
    assert.equal(body.request_id, requestId);
    assert.deepEqual(body.operation, operation);
    assert.equal(body.input_json, canonicalInlineInputJson(input));
    assert.equal(body.subject, subject.subject);
    assert.match(body.signature_hex, /^[0-9a-f]{64}$/);
    return Response.json({ schema_revision: 1, request_id: requestId,
      status: "request_reserved", code: "one_use_reserved_execution_unverified" });
  } };
  assert.deepEqual(await executeInlinePureStep(service, subject, requestId, operation, input, signingKeyHex), {
    request_id: requestId, status: "request_reserved", code: "one_use_reserved_execution_unverified",
  });
  assert.equal(calls, 1);
});

test("pure execution cannot dispatch without independent identity, service, signer or bounded operation", async () => {
  let calls = 0;
  const service: AdmissionService = { fetch: async () => { calls++; throw Error("must not dispatch"); } };
  const operation = { id: "semantic.entity_spans", revision: 1 };
  const input = { section_id: "s1", raw_text: "good" };
  const cases = [
    [service, subject, "../../private", operation, input, signingKeyHex, "invalid_request_id"],
    [service, undefined, requestId, operation, input, signingKeyHex, "verified_identity_unavailable"],
    [undefined, subject, requestId, operation, input, signingKeyHex, "private_admission_not_configured"],
    [service, subject, requestId, operation, input, undefined, "private_admission_signing_key_not_configured"],
    [service, subject, requestId, { id: "provider.bad", revision: 0 }, input, signingKeyHex, "invalid_operation_input"],
    [service, subject, requestId, operation, { text: "x".repeat(9000) }, signingKeyHex, "invalid_operation_input"],
  ] as const;
  for (const [binding, identity, id, operationRef, payload, signer, code] of cases) {
    assert.equal((await executeInlinePureStep(binding, identity, id, operationRef, payload, signer)).code, code);
  }
  assert.equal(calls, 0);
});

test("pure execution transport ambiguity is never a successful Start or an automatic replay", async () => {
  const operation = { id: "semantic.entity_spans", revision: 1 };
  const input = { raw_text: "one EUR", section_id: "s1" };
  const services: AdmissionService[] = [
    { fetch: async () => { throw Error("request may have consumed the one-use SQL grant"); } },
    { fetch: async () => Response.json({ error: "admission denied" }, { status: 403 }) },
    { fetch: async () => Response.redirect("https://untrusted.example.invalid/") },
    { fetch: async () => Response.json({ schema_revision: 1, request_id: "different", status: "request_reserved", code: "one_use_reserved_execution_unverified" }) },
    { fetch: async () => new Response("x".repeat(4096)) },
  ];
  for (const item of services) {
    let calls = 0;
    const guarded: AdmissionService = { fetch: async (request) => { calls++; return item.fetch(request); } };
    const result = await executeInlinePureStep(guarded, subject, requestId, operation, input, signingKeyHex);
    assert.equal(result.status, "start_outcome_unknown");
    assert.equal(calls, 1);
  }
});

test("preview transport returns a candidate only after strict identity, operation and hash matching", async () => {
  const operation = { id: "semantic.entity_spans", revision: 1 };
  const input = { section_id: "s1", raw_text: "текст без поставщика" };
  let calls = 0;
  const service: AdmissionService = { fetch: async (request) => {
    calls++;
    assert.equal(request.url, "http://admission.internal/v1/one-step/preview");
    assert.equal(request.method, "POST");
    assert.equal(request.redirect, "manual");
    const proof = await request.json() as Awaited<ReturnType<typeof sealInlinePurePreview>>;
    assert.equal(proof.scope, "site_architect.preview_pure");
    assert.equal(proof.subject, subject.subject);
    assert.deepEqual(proof.operation, operation);
    assert.deepEqual(JSON.parse(proof.input_json), input);
    return Response.json({
      schema_revision: 1, status: "candidate_only", request_id: proof.request_id,
      operation, input_schema: { id: "semantic.entity_span_input", revision: 1 },
      input_sha256_hex: proof.input_sha256_hex, plan_hash: "f".repeat(64),
      owner_validation: "not_performed", sql_grant: "not_issued", execution: "not_started",
    });
  }};
  const result = await previewInlinePureStep(service, subject, operation, input, signingKeyHex);
  assert.equal(result.status, "candidate_only");
  assert.equal(calls, 1);
  const forged: AdmissionService = { fetch: async () => Response.json({
    ...result, input_sha256_hex: "0".repeat(64),
  }) };
  assert.deepEqual(await previewInlinePureStep(forged, subject, operation, input, signingKeyHex), {
    schema_revision: 1, status: "preview_unavailable", code: "unattested_preview_reply",
  });
  assert.equal((await previewInlinePureStep(service, undefined, operation, input, signingKeyHex)).status, "preview_unavailable");
  assert.equal((await previewInlinePureStep(undefined, subject, operation, input, signingKeyHex)).status, "preview_unavailable");
  assert.equal((await previewInlinePureStep(service, subject, operation, { text: "x".repeat(9_000) }, signingKeyHex)).status, "preview_unavailable");
  assert.equal(calls, 1);
});

test("signed installed catalog is read-only, bounded and strict; failures remain unavailable", async () => {
  const installed = {
    schema_revision: 1, status: "available" as const, operations: [{
      operation: { id: "semantic.entity_spans", revision: 1 },
      input_schema: { id: "semantic.entity_span_input", revision: 1 },
      output_schema: { id: "semantic.entity_span_output", revision: 1 },
      owner: "semantic_extraction", effect_policy: "zero_effect",
    }],
  };
  const service: AdmissionService = { fetch: async (request) => {
    assert.equal(request.method, "POST");
    assert.equal(request.url, "http://admission.internal/v1/one-step/catalog");
    assert.equal(request.redirect, "manual");
    const proof = await request.json() as { scope: string; subject: string; nonce: string };
    assert.equal(proof.scope, "site_architect.catalog");
    assert.equal(proof.subject, subject.subject);
    assert.match(proof.nonce, /^[0-9a-f-]{36}$/);
    return Response.json(installed);
  }};
  assert.deepEqual(await readInstalledPureCatalog(service, subject, signingKeyHex), installed);
  assert.equal((await readInstalledPureCatalog(undefined, subject, signingKeyHex)).status, "catalog_unavailable");
  const forged: AdmissionService = { fetch: async () => Response.json({
    ...installed, operations: [{ ...installed.operations[0], effect_policy: "provider" }],
  }) };
  assert.deepEqual(await readInstalledPureCatalog(forged, subject, signingKeyHex), {
    schema_revision: 1, status: "catalog_unavailable", code: "unattested_catalog_reply",
  });
  const oversized: AdmissionService = { fetch: async () => new Response("x".repeat(16_385)) };
  assert.equal((await readInstalledPureCatalog(oversized, subject, signingKeyHex)).status, "catalog_unavailable");
});

test("status read uses its own private endpoint, exact verified identity, and returns only native observations", async () => {
  let calls = 0;
  const service: AdmissionService = { fetch: async (request) => {
    calls++;
    assert.equal(request.url, "http://admission.internal/v1/one-step/status");
    assert.equal(request.method, "POST");
    assert.equal(request.redirect, "manual");
    assert.equal(request.headers.get("authorization"), null);
    assert.equal(request.headers.get("content-type"), "application/json");
    const body = await request.json() as Awaited<ReturnType<typeof sealOneStepStatus>>;
    assert.equal(body.scope, "site_architect.status_one");
    assert.equal(body.request_id, requestId);
    assert.equal(body.issuer, subject.issuer);
    assert.equal(body.audience, subject.resource);
    assert.equal(body.subject, subject.subject);
    assert.match(body.signature_hex, /^[0-9a-f]{64}$/);
    assert.equal(body.expires_at_unix_seconds - body.issued_at_unix_seconds, 30);
    return Response.json(safeNativeStatus);
  }};
  assert.deepEqual(await readOneStepStatus(service, subject, requestId, signingKeyHex), {
    request_id: requestId, status: "observed", observation: safeNativeStatus,
  });
  assert.equal(calls, 1);
});

test("status transport recognizes six independently constrained SQL/Temporal states", async () => {
  const cases = [
    { grant_state: "unclaimed", status: "grant_unclaimed", temporal_start_history_attestation: "unavailable_or_unverified" },
    { grant_state: "reserved", status: "grant_reserved_outcome_unverified", temporal_start_history_attestation: "unavailable_or_unverified" },
    { grant_state: "start_outcome_unknown", status: "start_outcome_unknown", temporal_start_history_attestation: "unavailable_or_unverified" },
    {
      grant_state: "start_outcome_unknown", status: "temporal_start_history_verified_grant_pending_confirmation",
      temporal_start_history_attestation: "exact_server_history_matches_independent_sql_governance",
      parent_workflow_run_id: "temporal-server-run-001",
    },
    { grant_state: "start_confirmed", status: "sql_grant_confirmed_history_unverified", temporal_start_history_attestation: "unavailable_or_unverified" },
    {
      grant_state: "start_confirmed", status: "temporal_start_history_verified_grant_confirmed",
      temporal_start_history_attestation: "exact_server_history_matches_independent_sql_governance",
      parent_workflow_run_id: "temporal-server-run-002",
    },
  ];
  for (const fields of cases) {
    const nativeStatus = { ...safeNativeStatus, ...fields };
    const service: AdmissionService = { fetch: async () => Response.json(nativeStatus) };
    assert.deepEqual(await readOneStepStatus(service, subject, requestId, signingKeyHex), {
      request_id: requestId, status: "observed", observation: nativeStatus,
    });
  }
});

test("independently observed one-step History is returned without promoting provider effects", async () => {
  const step = {
    operation: { id: "semantic.entity_spans", revision: 1 },
    state: "completed_owner_unverified",
    receipt_blake3: "c".repeat(64),
    next_action: "Independently verify the owner receipt and source before using the output.",
  };
  const nativeStatus = {
    ...safeNativeStatus,
    status: "temporal_start_history_verified_grant_confirmed",
    grant_state: "start_confirmed",
    temporal_start_history_attestation: "exact_server_history_matches_independent_sql_governance",
    parent_workflow_run_id: "temporal-server-run-003",
    step_outcome: step,
  };
  let calls = 0;
  const service: AdmissionService = { fetch: async (request) => {
    calls++;
    assert.equal(request.url, "http://admission.internal/v1/one-step/status");
    assert.equal((await request.json() as { scope: string }).scope, "site_architect.status_one");
    return Response.json(nativeStatus);
  }};
  assert.deepEqual(await readOneStepStatus(service, subject, requestId, signingKeyHex), {
    request_id: requestId, status: "observed", observation: nativeStatus,
  });
  assert.equal(calls, 1);
  assert.equal(nativeStatus.execution, "not_confirmed");
  assert.equal(nativeStatus.owner_admission, "not_issued_by_status");
});

test("one-step observation rejects forged states, unverified phases and receipt claims", async () => {
  const completed = {
    operation: { id: "semantic.entity_spans", revision: 1 },
    state: "completed_owner_unverified",
    receipt_blake3: "c".repeat(64),
    next_action: "Independently verify the owner receipt and source before using the output.",
  };
  const failed = {
    operation: { id: "semantic.entity_spans", revision: 1 },
    instance: "one_step",
    state: "validation_failed",
    failure_kind: "timed_out",
    observed_event_id: 17,
    next_action: "Correct the operation input or owner configuration before a new authorized Start.",
  };
  const verified = {
    ...safeNativeStatus,
    status: "temporal_start_history_verified_grant_confirmed",
    grant_state: "start_confirmed",
    temporal_start_history_attestation: "exact_server_history_matches_independent_sql_governance",
    parent_workflow_run_id: "temporal-server-run-004",
    step_outcome: completed,
  };
  const goodFailed: AdmissionService = { fetch: async () => Response.json({ ...verified, step_outcome: failed }) };
  assert.equal((await readOneStepStatus(goodFailed, subject, requestId, signingKeyHex)).status, "observed");
  for (const failure_kind of ["validation_rejected", "invalid_result"]) {
    const service: AdmissionService = { fetch: async () => Response.json({
      ...verified, step_outcome: { ...failed, failure_kind },
    }) };
    assert.equal((await readOneStepStatus(service, subject, requestId, signingKeyHex)).status, "observed");
  }

  const bad = [
    { ...safeNativeStatus, step_outcome: completed }, // No independently attested Temporal History.
    { ...verified, step_outcome: { ...completed, state: "provider_verified" } },
    { ...verified, step_outcome: { ...completed, receipt_blake3: "not-a-digest" } },
    { ...verified, step_outcome: { ...completed, receipt_blake3: undefined } },
    { ...verified, step_outcome: { ...completed, instance: "one_step" } },
    { ...verified, step_outcome: { ...completed, observed_event_id: 33 } },
    { ...verified, step_outcome: { ...completed, failure_kind: "failed" } },
    { ...verified, step_outcome: { ...completed, next_action: "Untrusted\nnewline" } },
    { ...verified, step_outcome: { ...completed, next_action: "x".repeat(257) } },
    { ...verified, step_outcome: { ...completed, provider_token: "untrusted" } },
    { ...verified, step_outcome: { ...completed, operation: { id: "unexpected\noperation", revision: 1 } } },
    { ...verified, step_outcome: { ...failed, failure_kind: "provider_failure" } },
    { ...verified, step_outcome: { ...failed, state: "execution_failed", failure_kind: "validation_rejected" } },
    { ...verified, step_outcome: { ...failed, failure_kind: undefined } },
    { ...verified, step_outcome: { ...failed, observed_event_id: undefined } },
    { ...verified, step_outcome: { ...failed, observed_event_id: 0 } },
    { ...verified, step_outcome: { ...failed, receipt_blake3: "d".repeat(64) } },
    { ...verified, step_outcome: { ...failed, instance: undefined } },
  ];
  for (const value of bad) {
    let calls = 0;
    const service: AdmissionService = { fetch: async () => { calls++; return Response.json(value); } };
    const result = await readOneStepStatus(service, subject, requestId, signingKeyHex);
    assert.deepEqual(result, {
      request_id: requestId, status: "status_unavailable", code: "unattested_status_reply",
    }, JSON.stringify(value.step_outcome));
    assert.equal(calls, 1, "an untrusted read must not retry");
  }
});

test("status cannot dispatch without identity, canonical request ID, service or signer", async () => {
  let calls = 0;
  const service: AdmissionService = { fetch: async () => { calls++; throw Error("must not be called"); } };
  const cases = [
    ["../../private", subject, signingKeyHex, "invalid_request_id"],
    [requestId, undefined, signingKeyHex, "verified_identity_unavailable"],
    [requestId, { ...subject, subject: "forged\nidentity" }, signingKeyHex, "verified_identity_unavailable"],
    [requestId, subject, undefined, "private_admission_signing_key_not_configured"],
    [requestId, subject, "invalid", "private_admission_signing_key_not_configured"],
  ] as const;
  for (const [id, identity, signer, expected] of cases) {
    assert.deepEqual(await readOneStepStatus(service, identity, id, signer), {
      request_id: id, status: "status_unavailable", code: expected,
    });
  }
  assert.deepEqual(await readOneStepStatus(undefined, subject, requestId, signingKeyHex), {
    request_id: requestId, status: "status_unavailable", code: "private_admission_not_configured",
  });
  assert.equal(calls, 0);
});

test("untrusted status transport, shapes, identity mismatch and oversized bodies fail closed without retries", async () => {
  const badStatus = [
    { ...safeNativeStatus, request_id: "f1b7be91-9213-4a91-8a28-11c83d5a4726" },
    { ...safeNativeStatus, parent_workflow_id: "attacker-workflow" },
    { ...safeNativeStatus, status: "grant_unclaimed" },
    { ...safeNativeStatus, grant_state: "start_confirmed" },
    { ...safeNativeStatus, parent_workflow_run_id: "unverified-temporal-run" },
    { ...safeNativeStatus, temporal_start_history_attestation: "exact_server_history_matches_independent_sql_governance" },
    { ...safeNativeStatus, status: "owner_execution_confirmed" },
    { ...safeNativeStatus, execution: "complete" },
    { ...safeNativeStatus, owner_admission: "issued" },
    { ...safeNativeStatus, private_token: "secret" },
    { ...safeNativeStatus, authorization_currently_active: "true" },
    { ...safeNativeStatus, parent_workflow_run_id: null },
    { ...safeNativeStatus, next_action: "x".repeat(1025) },
  ];
  const services: AdmissionService[] = [
    { fetch: async () => { throw Error("connection reset"); } },
    { fetch: async () => Response.json({ detail: "auth refused" }, { status: 403 }) },
    { fetch: async () => Response.redirect("https://elsewhere.example.test/target") },
    { fetch: async () => new Response("{".repeat(5000), { headers: { "content-type": "application/json" } }) },
    { fetch: async () => new Response("{}", { headers: { "content-length": "5000" } }) },
    { fetch: async () => new Response("broken JSON") },
    ...badStatus.map((value) => ({ fetch: async () => Response.json(value) })),
  ];
  for (const service of services) {
    let calls = 0;
    const guarded: AdmissionService = { fetch: async (request) => { calls++; return service.fetch(request); } };
    const result = await readOneStepStatus(guarded, subject, requestId, signingKeyHex);
    assert.equal(result.status, "status_unavailable", JSON.stringify(result));
    assert.equal(calls, 1, "no automatic retry, especially after an ambiguous response");
  }
});

test("private handoff carries signed verified subject and opaque ID; never a bearer token", async () => {
  let calls = 0;
  const service: AdmissionService = { fetch: async (request) => {
    calls++;
    assert.equal(request.url, "http://admission.internal/v1/one-step");
    assert.equal(request.method, "POST");
    assert.equal(request.redirect, "manual");
    assert.equal(request.headers.has("authorization"), false);
    const body = await request.json() as SignedOneStepAdmissionV1;
    assert.equal(body.schema_revision, 1);
    assert.equal(body.request_id, requestId);
    assert.equal(body.issuer, subject.issuer);
    assert.equal(body.audience, subject.resource);
    assert.equal(body.subject, subject.subject);
    assert.match(body.signature_hex, /^[0-9a-f]{64}$/);
    assert.match(body.nonce, /^[0-9a-f-]{36}$/);
    assert.equal(body.expires_at_unix_seconds - body.issued_at_unix_seconds, 30);
    assert.deepEqual(Object.keys(body), ["schema_revision", "request_id", "issuer", "audience", "subject", "scope", "issued_at_unix_seconds", "expires_at_unix_seconds", "nonce", "signature_hex"]);
    return Response.json({ schema_revision: 1, request_id: requestId, status: "request_reserved", code: "one_use_reserved_execution_unverified" });
  } };
  assert.deepEqual(await admitOneStep(service, subject, requestId, signingKeyHex), {
    status: "request_reserved", code: "one_use_reserved_execution_unverified", request_id: requestId,
  });
  assert.equal(calls, 1);
});

test("transport failures, non-2xx and malformed replies never become success or retries", async () => {
  const cases: AdmissionService[] = [
    { fetch: async () => { throw Error("connection reset after grant reservation"); } },
    { fetch: async () => Response.json({ code: "forbidden" }, { status: 403 }) },
    { fetch: async () => Response.redirect("https://other.example.org/v1/one-step") },
    { fetch: async () => Response.json({ schema_revision: 1, request_id: requestId, status: "started", code: "done" }) },
    { fetch: async () => Response.json({ schema_revision: 1, request_id: "different", status: "request_reserved", code: "wrong" }) },
    { fetch: async () => Response.json({ schema_revision: 1, request_id: requestId, status: "request_reserved", code: "ok", provider_token: "secret" }) },
    { fetch: async () => Response.json({ schema_revision: 1, request_id: requestId, status: ["request_reserved"], code: "ok" }) },
    { fetch: async () => new Response("x".repeat(4096), { headers: { "content-type": "application/json" } }) },
  ];
  for (const service of cases) {
    assert.equal((await admitOneStep(service, subject, requestId, signingKeyHex)).status, "start_outcome_unknown");
  }
});

test("sealed reply never confuses an accepted reservation with Temporal History", () => {
  assert.equal(parseAdmissionReply({schema_revision:1,request_id:requestId,status:"request_reserved",code:"one_use_reserved_execution_unverified"},requestId).status,"request_reserved");
  assert.equal(parseAdmissionReply({schema_revision:1,request_id:requestId,status:"complete",code:"success"},requestId).status,"start_outcome_unknown");
});

test("only recognized admission statuses and matching codes reach the MCP client", () => {
  const wire = { schema_revision: 1, request_id: requestId };
  assert.equal(
    parseAdmissionReply({ ...wire, status: "launch_blocked", code: "signed_remote_admission_not_verified" }, requestId).status,
    "launch_blocked",
  );
  for (const code of ["signed_remote_admission_not_verified", signingKeyHex]) {
    assert.deepEqual(
      parseAdmissionReply({ ...wire, status: "request_reserved", code }, requestId),
      { status: "start_outcome_unknown", code: "unattested_admission_reply", request_id: requestId },
    );
  }
});
