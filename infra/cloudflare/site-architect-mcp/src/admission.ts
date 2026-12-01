import {
  admissionReplyV1Schema, nativeRequestStatusV1Schema, startReplyV1Schema, statusReplyV1Schema,
  installedPureCatalogV1Schema, pureCatalogReplyV1Schema,
  inlinePurePreviewReplyV1Schema, nativeInlinePurePreviewV1Schema,
  type SignedOneStepAdmissionV1, type SignedOneStepStatusV1, type SignedPureCatalogV1,
  type SignedInlinePurePreviewV1, type SignedInlinePureApprovalV1,
  type SignedInlinePureExecutionV1,
} from "./wire.ts";
import type { z } from "zod";
export type { SignedOneStepAdmissionV1 } from "./wire.ts";

// Pure admission transport boundary. Only an authenticated resource handler
// may call this, with identity taken from verified OAuth props, never JSON.

// Native Rust verifies canonical lowercase UUID bytes before consuming a
// single-use SQL grant. Reject alternative spellings at the public edge too.
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
const SAFE_ID = /^[\w.:-]{1,256}$/;
const SIGNING_KEY_HEX = /^[0-9a-f]{64}$/;
const EXACT_SCOPE = "site_architect.run_one";
const STATUS_SCOPE = "site_architect.status_one";
const CATALOG_SCOPE = "site_architect.catalog";
const PRIVATE_ADMISSION_URL = "http://admission.internal/v1/one-step";
const PRIVATE_STATUS_URL = "http://admission.internal/v1/one-step/status";
const PRIVATE_CATALOG_URL = "http://admission.internal/v1/one-step/catalog";
const PRIVATE_PREVIEW_URL = "http://admission.internal/v1/one-step/preview";
const PRIVATE_EXECUTE_URL = "http://admission.internal/v1/one-step/execute";
const ATTESTATION_TTL_SECONDS = 30;
const MAX_ADMISSION_REPLY_BYTES = 2048;
const MAX_STATUS_REPLY_BYTES = 4096;
const MAX_CATALOG_REPLY_BYTES = 16_384;
const MAX_INLINE_PREVIEW_BYTES = 16_384;
const MAX_INLINE_INPUT_JSON_BYTES = 8_192;
const MAX_PREVIEW_REPLY_BYTES = 2_048;
// Native status may take 15s to establish the SQL pool, 15s for the scoped
// snapshot and 30s to independently attest exact Temporal server History.
// An authorized read must not be truncated by the 10s *Start* transport limit.
const STATUS_READ_TIMEOUT_MS = 75_000;
export type StartReply = z.infer<typeof startReplyV1Schema>;
export type StatusReply = z.infer<typeof statusReplyV1Schema>;
export type CatalogReply = z.infer<typeof pureCatalogReplyV1Schema>;
export type PreviewReply = z.infer<typeof inlinePurePreviewReplyV1Schema>;

export interface AdmissionService {
  fetch(request: Request): Promise<Response>;
}

export interface VerifiedSubject {
  issuer: string;
  subject: string;
  resource: string;
}

type PureOperationRef = { id: string; revision: number };

export function signedInlinePurePreviewMessage(
  proof: Omit<SignedInlinePurePreviewV1, "signature_hex">,
): string {
  return signedInlinePureMessage(proof, "site-architect-inline-preview-v1");
}

export function signedInlinePureApprovalMessage(
  proof: Omit<SignedInlinePureApprovalV1, "signature_hex">,
): string {
  return signedInlinePureMessage(proof, "site-architect-inline-approval-v1");
}

export function signedInlinePureExecutionMessage(
  proof: Omit<SignedInlinePureExecutionV1, "signature_hex">,
): string {
  return signedInlinePureMessage(proof, "site-architect-inline-execution-v1");
}

function signedInlinePureMessage(
  proof: Omit<SignedInlinePurePreviewV1 | SignedInlinePureApprovalV1 | SignedInlinePureExecutionV1, "signature_hex">,
  domain: string,
): string {
  return [
    domain, proof.request_id, proof.issuer,
    proof.audience, proof.subject, proof.scope, proof.issued_at_unix_seconds,
    proof.expires_at_unix_seconds, proof.nonce, proof.operation.id,
    proof.operation.revision, proof.input_sha256_hex, "",
  ].join("\n");
}

export async function hmacHex(keyHex: string, message: string): Promise<string> {
  if (!SIGNING_KEY_HEX.test(keyHex)) throw new Error("invalid installed HMAC key");
  const bytes = new Uint8Array(32);
  for (let i = 0; i < bytes.length; i++) {
    bytes[i] = Number.parseInt(keyHex.slice(i * 2, i * 2 + 2), 16);
  }
  const key = await crypto.subtle.importKey("raw", bytes, { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
  const digest = new Uint8Array(await crypto.subtle.sign("HMAC", key, new TextEncoder().encode(message)));
  return Array.from(digest, (byte) => byte.toString(16).padStart(2, "0")).join("");
}

export async function sealInlinePurePreview(
  subject: VerifiedSubject, requestId: string, operation: PureOperationRef,
  inputJson: string, signingKeyHex: string, issuedAtUnixSeconds: number,
  nonce = crypto.randomUUID(),
): Promise<SignedInlinePurePreviewV1> {
  return sealInlinePureProof(subject, requestId, operation, inputJson,
    signingKeyHex, issuedAtUnixSeconds, nonce,
    "site_architect.preview_pure", "site-architect-inline-preview-v1") as Promise<SignedInlinePurePreviewV1>;
}

/** Approval proof alone does not issue a grant or authorize Temporal Start. */
export async function sealInlinePureApproval(
  subject: VerifiedSubject, requestId: string, operation: PureOperationRef,
  inputJson: string, signingKeyHex: string, issuedAtUnixSeconds: number,
  nonce = crypto.randomUUID(),
): Promise<SignedInlinePureApprovalV1> {
  return sealInlinePureProof(subject, requestId, operation, inputJson,
    signingKeyHex, issuedAtUnixSeconds, nonce,
    "site_architect.approve_pure", "site-architect-inline-approval-v1") as Promise<SignedInlinePureApprovalV1>;
}

/** Execute requires an existing SQL grant and is never an approval proof. */
export async function sealInlinePureExecution(
  subject: VerifiedSubject, requestId: string, operation: PureOperationRef,
  inputJson: string, signingKeyHex: string, issuedAtUnixSeconds: number,
  nonce = crypto.randomUUID(),
): Promise<SignedInlinePureExecutionV1> {
  return sealInlinePureProof(subject, requestId, operation, inputJson,
    signingKeyHex, issuedAtUnixSeconds, nonce,
    "site_architect.execute_pure", "site-architect-inline-execution-v1") as Promise<SignedInlinePureExecutionV1>;
}

async function sealInlinePureProof(
  subject: VerifiedSubject, requestId: string, operation: PureOperationRef,
  inputJson: string, signingKeyHex: string, issuedAtUnixSeconds: number,
  nonce: string, scope: "site_architect.preview_pure" | "site_architect.approve_pure" | "site_architect.execute_pure",
  domain: string,
): Promise<SignedInlinePurePreviewV1 | SignedInlinePureApprovalV1 | SignedInlinePureExecutionV1> {
  if (!validRequestId(requestId) || !validVerifiedSubject(subject)
    || !UUID.test(nonce) || nonce === "00000000-0000-0000-0000-000000000000"
    || !Number.isSafeInteger(issuedAtUnixSeconds) || issuedAtUnixSeconds <= 0
    || !/^[A-Za-z0-9._-]{1,128}$/.test(operation.id)
    || !Number.isSafeInteger(operation.revision) || operation.revision < 1
    || operation.revision > 4_294_967_295) {
    throw new Error("untrusted pure operation preview identity");
  }
  const inputBytes = new TextEncoder().encode(inputJson);
  if (inputBytes.length === 0 || inputBytes.length > MAX_INLINE_INPUT_JSON_BYTES
    || !inputJson.startsWith("{") || !inputJson.endsWith("}")) {
    throw new Error("untrusted pure operation preview input");
  }
  const hash = new Uint8Array(await crypto.subtle.digest("SHA-256", inputBytes));
  const input_sha256_hex = Array.from(hash, (byte) => byte.toString(16).padStart(2, "0")).join("");
  const unsigned = {
    schema_revision: 1 as const, request_id: requestId,
    issuer: subject.issuer, audience: subject.resource, subject: subject.subject,
    scope,
    issued_at_unix_seconds: issuedAtUnixSeconds,
    expires_at_unix_seconds: issuedAtUnixSeconds + ATTESTATION_TTL_SECONDS,
    nonce, operation, input_json: inputJson, input_sha256_hex,
  };
  const signature_hex = await hmacHex(signingKeyHex, signedInlinePureMessage(unsigned, domain));
  return { ...unsigned, signature_hex };
}

export function signedAdmissionMessage(
  input: Omit<SignedOneStepAdmissionV1 | SignedOneStepStatusV1 | SignedPureCatalogV1, "signature_hex">,
): string {
  return [
    "site-architect-admission-v1", input.request_id, input.issuer,
    input.audience, input.subject, input.scope,
    input.issued_at_unix_seconds, input.expires_at_unix_seconds, input.nonce, "",
  ].join("\n");
}

export async function sealOneStepAdmission(
  subject: VerifiedSubject,
  requestId: string,
  signingKeyHex: string,
  issuedAtUnixSeconds: number,
): Promise<SignedOneStepAdmissionV1> {
  return sealSignedProof(subject, requestId, signingKeyHex, issuedAtUnixSeconds, EXACT_SCOPE) as Promise<SignedOneStepAdmissionV1>;
}

export async function sealOneStepStatus(
  subject: VerifiedSubject,
  requestId: string,
  signingKeyHex: string,
  issuedAtUnixSeconds: number,
): Promise<SignedOneStepStatusV1> {
  return sealSignedProof(subject, requestId, signingKeyHex, issuedAtUnixSeconds, STATUS_SCOPE) as Promise<SignedOneStepStatusV1>;
}

export async function sealPureCatalog(
  subject: VerifiedSubject, requestId: string,
  signingKeyHex: string, issuedAtUnixSeconds: number,
): Promise<SignedPureCatalogV1> {
  return sealSignedProof(subject, requestId, signingKeyHex, issuedAtUnixSeconds, CATALOG_SCOPE) as Promise<SignedPureCatalogV1>;
}

async function sealSignedProof(
  subject: VerifiedSubject,
  requestId: string,
  signingKeyHex: string,
  issuedAtUnixSeconds: number,
  scope: typeof EXACT_SCOPE | typeof STATUS_SCOPE | typeof CATALOG_SCOPE,
): Promise<SignedOneStepAdmissionV1 | SignedOneStepStatusV1 | SignedPureCatalogV1> {
  if (!validRequestId(requestId) || !validVerifiedSubject(subject)
    || !SIGNING_KEY_HEX.test(signingKeyHex)
    || !Number.isSafeInteger(issuedAtUnixSeconds) || issuedAtUnixSeconds <= 0) {
    throw new Error("untrusted admission signing inputs");
  }
  const unsigned = {
    schema_revision: 1 as const,
    request_id: requestId,
    issuer: subject.issuer,
    audience: subject.resource,
    subject: subject.subject,
    scope,
    issued_at_unix_seconds: issuedAtUnixSeconds,
    expires_at_unix_seconds: issuedAtUnixSeconds + ATTESTATION_TTL_SECONDS,
    nonce: crypto.randomUUID(),
  };
  const signature_hex = await hmacHex(signingKeyHex, signedAdmissionMessage(unsigned));
  return { ...unsigned, signature_hex } as SignedOneStepAdmissionV1 | SignedOneStepStatusV1 | SignedPureCatalogV1;
}

function reply(requestId: string, status: StartReply["status"], code: StartReply["code"]): StartReply {
  return startReplyV1Schema.parse({ status, code, request_id: requestId });
}

export function validRequestId(value: unknown): value is string {
  return typeof value === "string" && UUID.test(value) && value !== "00000000-0000-0000-0000-000000000000";
}

export function validVerifiedSubject(subject: VerifiedSubject): boolean {
  if (typeof subject.subject !== "string" || !SAFE_ID.test(subject.subject)
    || typeof subject.issuer !== "string" || typeof subject.resource !== "string") return false;
  if ([subject.issuer, subject.resource].some((value) => value.length > 512
    || !/^[\x21-\x7e]+$/.test(value) || /[@?#]/.test(value))) return false;
  try {
    const issuer = new URL(subject.issuer);
    const resource = new URL(subject.resource);
    return issuer.protocol === "https:" && resource.protocol === "https:"
      && !issuer.username && !issuer.password && !resource.username && !resource.password
      && resource.pathname === "/mcp" && !resource.search && !resource.hash
      && !issuer.search && !issuer.hash;
  } catch {
    return false;
  }
}

/** Stable bytes for preview → independently granted Start. Reordered JSON
 * object keys must never change the SQL-pinned source payload digest. */
export function canonicalInlineInputJson(input: Record<string, unknown>): string {
  return canonicalBoundedJson(input, MAX_INLINE_INPUT_JSON_BYTES);
}

/** Shared canonical JSON rules for both historical bounded admission and the
 * new native command protocol. The bound is chosen by each wire protocol; a
 * larger native recipe must not silently enlarge legacy grant payloads. */
export function canonicalBoundedJson(input: Record<string, unknown>, maxBytes: number): string {
  if (!Number.isSafeInteger(maxBytes) || maxBytes < 2 || maxBytes > 65_536) {
    throw new Error("unsupported canonical JSON budget");
  }
  let nodes = 0;
  const normalize = (value: unknown, depth: number): unknown => {
    if (++nodes > 4096 || depth > 32) throw new Error("unbounded inline JSON");
    if (value === null || typeof value === "string" || typeof value === "boolean") return value;
    if (typeof value === "number" && Number.isFinite(value)) return value;
    if (Array.isArray(value)) return value.map((part) => normalize(part, depth + 1));
    if (typeof value === "object" && value) {
      const prototype = Object.getPrototypeOf(value);
      if (prototype !== Object.prototype && prototype !== null) throw new Error("untrusted inline JSON object");
      return Object.fromEntries(Object.keys(value).sort().map((key) =>
        [key, normalize((value as Record<string, unknown>)[key], depth + 1)]));
    }
    throw new Error("invalid inline JSON value");
  };
  const canonical = JSON.stringify(normalize(input, 0));
  if (!canonical.startsWith("{") || !canonical.endsWith("}")
    || new TextEncoder().encode(canonical).byteLength > maxBytes) {
    throw new Error("inline JSON envelope exceeds fixed budget");
  }
  return canonical;
}

// An admission response must be a small, sealed DTO. Unknown/error responses
// are always ambiguous once a request was sent: never automatically replay.
export function parseAdmissionReply(raw: unknown, requestId: string): StartReply {
  const parsed = admissionReplyV1Schema.safeParse(raw);
  if (!parsed.success || parsed.data.request_id !== requestId) {
    return reply(requestId, "start_outcome_unknown", "unattested_admission_reply");
  }
  return reply(requestId, parsed.data.status, parsed.data.code);
}

// A private service can fail or be misconfigured. Never buffer an unbounded
// response in a public-facing Worker, even when Content-Length is missing.
async function readBoundedAdmissionReply(
  response: Response, maxBytes = MAX_ADMISSION_REPLY_BYTES,
): Promise<string | undefined> {
  const reader = response.body?.getReader();
  if (!reader) return undefined;
  const decoder = new TextDecoder("utf-8", { fatal: true });
  let total = 0;
  let body = "";
  while (true) {
    const { done, value } = await reader.read();
    if (done) return body + decoder.decode();
    total += value.byteLength;
    if (total > maxBytes) {
      await reader.cancel();
      return undefined;
    }
    body += decoder.decode(value, { stream: true });
  }
}

/** No temporal client, grant issuance, SQL connection or direct network URL. */
export async function admitOneStep(
  service: AdmissionService | undefined,
  subject: VerifiedSubject | undefined,
  requestId: string,
  signingKeyHex: string | undefined,
): Promise<StartReply> {
  if (!validRequestId(requestId)) {
    return reply(requestId, "launch_blocked", "invalid_request_id");
  }
  if (!subject || !validVerifiedSubject(subject)) {
    return reply(requestId, "launch_blocked", "verified_identity_unavailable");
  }
  if (!service) {
    return reply(requestId, "launch_blocked", "private_admission_not_configured");
  }
  if (!signingKeyHex || !SIGNING_KEY_HEX.test(signingKeyHex)) {
    return reply(requestId, "launch_blocked", "private_admission_signing_key_not_configured");
  }
  // The installed VPC Service binding pins the private host and port. Its
  // fixed request URL is only an internal Host header, never a global fetch
  // destination or a public proxy. The tunnel encrypts the remote leg; a
  // local cloudflared must share loopback with the native HTTP ingress.
  // The native ingress must independently bind issuer+subject to SQL policy and consume
  // an existing one-use grant before the existing native Temporal operator.
  let body: string;
  try {
    body = JSON.stringify(await sealOneStepAdmission(
      subject, requestId, signingKeyHex, Math.floor(Date.now() / 1000),
    ));
  } catch {
    return reply(requestId, "launch_blocked", "admission_signature_unavailable");
  }
  try {
    const response = await service.fetch(new Request(PRIVATE_ADMISSION_URL, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body,
      // Workers only supports follow/manual. The response gate below rejects
      // every redirect without sending the signed body to another destination.
      redirect: "manual",
      signal: AbortSignal.timeout(10_000),
    }));
    if (!response.ok || response.redirected
      || Number(response.headers.get("content-length") ?? "0") > MAX_ADMISSION_REPLY_BYTES) {
      return reply(requestId, "start_outcome_unknown", "admission_outcome_unconfirmed");
    }
    const text = await readBoundedAdmissionReply(response);
    if (text === undefined) return reply(requestId, "start_outcome_unknown", "unattested_admission_reply");
    return parseAdmissionReply(JSON.parse(text) as unknown, requestId);
  } catch {
    return reply(requestId, "start_outcome_unknown", "admission_outcome_unconfirmed");
  }
}

/** Execute one exact pure input. The private operator must find an already
 * approved, independently issued one-use SQL grant plus business root for
 * this request ID and compiled plan; neither is minted by this transport. */
export async function executeInlinePureStep(
  service: AdmissionService | undefined,
  subject: VerifiedSubject | undefined,
  requestId: string,
  operation: PureOperationRef,
  input: Record<string, unknown>,
  signingKeyHex: string | undefined,
): Promise<StartReply> {
  if (!validRequestId(requestId)) return reply(requestId, "launch_blocked", "invalid_request_id");
  if (!subject || !validVerifiedSubject(subject)) {
    return reply(requestId, "launch_blocked", "verified_identity_unavailable");
  }
  if (!service) return reply(requestId, "launch_blocked", "private_admission_not_configured");
  if (!signingKeyHex || !SIGNING_KEY_HEX.test(signingKeyHex)) {
    return reply(requestId, "launch_blocked", "private_admission_signing_key_not_configured");
  }
  let body: string;
  try {
    const inputJson = canonicalInlineInputJson(input);
    body = JSON.stringify(await sealInlinePureExecution(
      subject, requestId, operation, inputJson, signingKeyHex, Math.floor(Date.now() / 1000),
    ));
    if (new TextEncoder().encode(body).byteLength > MAX_INLINE_PREVIEW_BYTES) {
      return reply(requestId, "launch_blocked", "invalid_operation_input");
    }
  } catch {
    return reply(requestId, "launch_blocked", "invalid_operation_input");
  }
  // Once dispatch begins, an error is ambiguous; no replay or fallback to
  // the file-backed run_one. Exact status is read through the separate scope.
  try {
    const response = await service.fetch(new Request(PRIVATE_EXECUTE_URL, {
      method: "POST", headers: { "content-type": "application/json" },
      body, redirect: "manual", signal: AbortSignal.timeout(10_000),
    }));
    if (!response.ok || response.redirected
      || Number(response.headers.get("content-length") ?? "0") > MAX_ADMISSION_REPLY_BYTES) {
      return reply(requestId, "start_outcome_unknown", "admission_outcome_unconfirmed");
    }
    const text = await readBoundedAdmissionReply(response);
    if (text === undefined) return reply(requestId, "start_outcome_unknown", "unattested_admission_reply");
    return parseAdmissionReply(JSON.parse(text) as unknown, requestId);
  } catch {
    return reply(requestId, "start_outcome_unknown", "admission_outcome_unconfirmed");
  }
}

function statusUnavailable(
  requestId: string, code: Extract<StatusReply, { status: "status_unavailable" }>["code"],
): StatusReply {
  return statusReplyV1Schema.parse({ request_id: requestId, status: "status_unavailable", code });
}

/** Strictly read-only. A status proof has a distinct HMAC scope and never
 * invokes the one-use Start, grant issuer or operator reconciliation. */
export async function readOneStepStatus(
  service: AdmissionService | undefined,
  subject: VerifiedSubject | undefined,
  requestId: string,
  signingKeyHex: string | undefined,
): Promise<StatusReply> {
  if (!validRequestId(requestId)) return statusUnavailable(requestId, "invalid_request_id");
  if (!subject || !validVerifiedSubject(subject)) {
    return statusUnavailable(requestId, "verified_identity_unavailable");
  }
  if (!service) return statusUnavailable(requestId, "private_admission_not_configured");
  if (!signingKeyHex || !SIGNING_KEY_HEX.test(signingKeyHex)) {
    return statusUnavailable(requestId, "private_admission_signing_key_not_configured");
  }
  let body: string;
  try {
    body = JSON.stringify(await sealOneStepStatus(
      subject, requestId, signingKeyHex, Math.floor(Date.now() / 1000),
    ));
  } catch {
    return statusUnavailable(requestId, "status_signature_unavailable");
  }
  try {
    const response = await service.fetch(new Request(PRIVATE_STATUS_URL, {
      method: "POST", headers: { "content-type": "application/json" }, body,
      redirect: "manual", signal: AbortSignal.timeout(STATUS_READ_TIMEOUT_MS),
    }));
    if (!response.ok || response.redirected
      || Number(response.headers.get("content-length") ?? "0") > MAX_STATUS_REPLY_BYTES) {
      return statusUnavailable(requestId, "status_outcome_unconfirmed");
    }
    const wire = await readBoundedAdmissionReply(response, MAX_STATUS_REPLY_BYTES);
    if (wire === undefined) return statusUnavailable(requestId, "unattested_status_reply");
    const decoded = nativeRequestStatusV1Schema.safeParse(JSON.parse(wire) as unknown);
    if (!decoded.success || decoded.data.request_id !== requestId) {
      return statusUnavailable(requestId, "unattested_status_reply");
    }
    return statusReplyV1Schema.parse({
      request_id: requestId, status: "observed", observation: decoded.data,
    });
  } catch {
    return statusUnavailable(requestId, "status_outcome_unconfirmed");
  }
}

/** Side-effect-free installed pure owner discovery. Invalid, oversized and
 * unverifiable responses are unavailable; a caller never selects routes. */
export async function readInstalledPureCatalog(
  service: AdmissionService | undefined,
  subject: VerifiedSubject | undefined,
  signingKeyHex: string | undefined,
): Promise<CatalogReply> {
  const unavailable = (code: Extract<CatalogReply, {status: "catalog_unavailable"}>["code"]): CatalogReply =>
    ({ schema_revision: 1, status: "catalog_unavailable", code });
  if (!subject || !validVerifiedSubject(subject)) return unavailable("verified_identity_unavailable");
  if (!service) return unavailable("private_admission_not_configured");
  if (!signingKeyHex || !SIGNING_KEY_HEX.test(signingKeyHex)) {
    return unavailable("private_admission_signing_key_not_configured");
  }
  let signed: string;
  try {
    signed = JSON.stringify(await sealPureCatalog(
      subject, crypto.randomUUID(), signingKeyHex, Math.floor(Date.now() / 1000),
    ));
  } catch {
    return unavailable("catalog_signature_unavailable");
  }
  try {
    const response = await service.fetch(new Request(PRIVATE_CATALOG_URL, {
      method: "POST", headers: { "content-type": "application/json" },
      body: signed, redirect: "manual", signal: AbortSignal.timeout(10_000),
    }));
    if (!response.ok || response.redirected
      || Number(response.headers.get("content-length") ?? "0") > MAX_CATALOG_REPLY_BYTES) {
      return unavailable("catalog_outcome_unconfirmed");
    }
    const body = await readBoundedAdmissionReply(response, MAX_CATALOG_REPLY_BYTES);
    if (body === undefined) return unavailable("unattested_catalog_reply");
    const parsed = installedPureCatalogV1Schema.safeParse(JSON.parse(body) as unknown);
    return parsed.success ? parsed.data : unavailable("unattested_catalog_reply");
  } catch {
    return unavailable("catalog_outcome_unconfirmed");
  }
}

/** Prepare a single pure candidate from a selected installed native contract.
 * This only verifies a signed request and produces a pinned plan: it neither
 * calls owner ValidateOnly nor issues SQL approval/grant or starts Temporal. */
export async function previewInlinePureStep(
  service: AdmissionService | undefined,
  subject: VerifiedSubject | undefined,
  operation: PureOperationRef,
  input: Record<string, unknown>,
  signingKeyHex: string | undefined,
): Promise<PreviewReply> {
  const unavailable = (code: Extract<PreviewReply, { status: "preview_unavailable" }>["code"]): PreviewReply =>
    ({ schema_revision: 1, status: "preview_unavailable", code });
  if (!subject || !validVerifiedSubject(subject)) return unavailable("verified_identity_unavailable");
  if (!service) return unavailable("private_admission_not_configured");
  if (!signingKeyHex || !SIGNING_KEY_HEX.test(signingKeyHex)) {
    return unavailable("private_admission_signing_key_not_configured");
  }
  if (typeof input !== "object" || !input || Array.isArray(input)) {
    return unavailable("invalid_operation_or_input");
  }
  let proof: SignedInlinePurePreviewV1;
  try {
    const inputJson = canonicalInlineInputJson(input);
    proof = await sealInlinePurePreview(
      subject, crypto.randomUUID(), operation, inputJson,
      signingKeyHex, Math.floor(Date.now() / 1000),
    );
  } catch {
    return unavailable("invalid_operation_or_input");
  }
  const body = JSON.stringify(proof);
  if (new TextEncoder().encode(body).byteLength > MAX_INLINE_PREVIEW_BYTES) {
    return unavailable("invalid_operation_or_input");
  }
  try {
    const response = await service.fetch(new Request(PRIVATE_PREVIEW_URL, {
      method: "POST", headers: { "content-type": "application/json" },
      body, redirect: "manual", signal: AbortSignal.timeout(10_000),
    }));
    if (!response.ok || response.redirected
      || Number(response.headers.get("content-length") ?? "0") > MAX_PREVIEW_REPLY_BYTES) {
      return unavailable("preview_outcome_unconfirmed");
    }
    const raw = await readBoundedAdmissionReply(response, MAX_PREVIEW_REPLY_BYTES);
    if (raw === undefined) return unavailable("unattested_preview_reply");
    const decoded = nativeInlinePurePreviewV1Schema.safeParse(JSON.parse(raw) as unknown);
    if (!decoded.success || decoded.data.request_id !== proof.request_id
      || decoded.data.operation.id !== operation.id
      || decoded.data.operation.revision !== operation.revision
      || decoded.data.input_sha256_hex !== proof.input_sha256_hex) {
      return unavailable("unattested_preview_reply");
    }
    return decoded.data;
  } catch {
    return unavailable("preview_outcome_unconfirmed");
  }
}
