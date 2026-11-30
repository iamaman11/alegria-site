// Exactly one authenticated Cloudflare MCP transport to the independently
// installed native siteArchitect command boundary. This does not select a
// Docker command, Task Queue, owner, SQL grant or user-controlled endpoint.
import { z } from "zod";
import { canonicalInlineInputJson, hmacHex, validRequestId, validVerifiedSubject, type AdmissionService, type VerifiedSubject } from "./admission.ts";

export const operationRefSchema = z.strictObject({
  id: z.string().regex(/^[a-z][a-z0-9._-]{0,127}$/),
  revision: z.number().int().min(1).max(65_535),
});
export const recipeSourceSchema = z.discriminatedUnion("kind", [
  z.strictObject({ kind: z.literal("literal"), value: z.record(z.string(), z.json()) }),
  z.strictObject({ kind: z.literal("produced"), step: z.string().regex(/^[A-Za-z0-9_-]{1,64}$/), port: z.string().regex(/^[a-z][a-z0-9_-]{0,63}$/) }),
]);
export const pureRecipeSchema = z.strictObject({
  steps: z.array(z.strictObject({
    id: z.string().regex(/^[A-Za-z0-9_-]{1,64}$/),
    operation: operationRefSchema,
    inputs: z.record(z.string().regex(/^[a-z][a-z0-9_-]{0,63}$/), recipeSourceSchema),
    after: z.array(z.string().regex(/^[A-Za-z0-9_-]{1,64}$/)).optional(),
  })).min(1).max(64),
});
export const nativeActionSchema = z.enum([
  "list_operations", "get_operation", "validate", "execute", "execute_dag",
  "get_run", "cancel_run", "diagnostics", "compare_runs",
]);
export type NativeAction = z.infer<typeof nativeActionSchema>;
export const nativeResponseSchema = z.strictObject({
  schema_revision: z.literal(1),
  action: nativeActionSchema,
  request_id: z.uuid(),
  status: z.enum(["available", "valid", "invalid", "accepted", "running", "completed_history_observed_owner_unverified", "failed", "cancel_requested", "not_ready", "start_outcome_unknown", "unavailable"]),
  result: z.json().optional(),
  code: z.string().regex(/^[a-z0-9_]{1,96}$/).optional(),
});
export type NativeResponse = z.infer<typeof nativeResponseSchema>;

export const signedNativeCommandSchema = z.strictObject({
  schema_revision: z.literal(1), request_id: z.uuid(),
  issuer: z.string(), resource: z.string(), subject: z.string(),
  action: nativeActionSchema,
  issued_at_unix_seconds: z.number().int().safe(),
  expires_at_unix_seconds: z.number().int().safe(),
  nonce: z.uuid(), payload_json: z.string().min(2).max(65_536),
  payload_sha256_hex: z.string().regex(/^[0-9a-f]{64}$/),
  signature_hex: z.string().regex(/^[0-9a-f]{64}$/),
});
export type SignedNativeCommand = z.infer<typeof signedNativeCommandSchema>;

const NATIVE_COMMAND_URL = "http://admission.internal/v1/site-architect/command";
const NATIVE_REPLY_MAX_BYTES = 262_144;
const NATIVE_COMMAND_TIMEOUT_MS = 60_000;
const KEY = /^[0-9a-f]{64}$/;

export function signedNativeMessage(command: Omit<SignedNativeCommand, "signature_hex">): string {
  return [
    "site-architect-native-mcp-v1", command.request_id, command.issuer,
    command.resource, command.subject, command.action,
    command.issued_at_unix_seconds, command.expires_at_unix_seconds,
    command.nonce, command.payload_sha256_hex, "",
  ].join("\n");
}

export async function sealNativeCommand(
  subject: VerifiedSubject, requestId: string, action: NativeAction,
  payload: Record<string, unknown>, signingKeyHex: string,
  nowSeconds = Math.floor(Date.now() / 1000), nonce = crypto.randomUUID(),
): Promise<SignedNativeCommand> {
  if (!validRequestId(requestId) || !validVerifiedSubject(subject) || !KEY.test(signingKeyHex)) {
    throw new Error("untrusted native command signing inputs");
  }
  const payload_json = canonicalInlineInputJson(payload);
  if (new TextEncoder().encode(payload_json).length > 65_536) {
    throw new Error("native command exceeds bounded recipe size");
  }
  const hash = new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(payload_json)));
  const payload_sha256_hex = Array.from(hash, byte => byte.toString(16).padStart(2, "0")).join("");
  const unsigned = {
    schema_revision: 1 as const, request_id: requestId,
    issuer: subject.issuer, resource: subject.resource, subject: subject.subject,
    action, issued_at_unix_seconds: nowSeconds,
    expires_at_unix_seconds: nowSeconds + 30, nonce, payload_json, payload_sha256_hex,
  };
  const signature_hex = await hmacHex(signingKeyHex, signedNativeMessage(unsigned));
  return signedNativeCommandSchema.parse({ ...unsigned, signature_hex });
}

export async function invokeNativeCommand(
  service: AdmissionService | undefined, subject: VerifiedSubject,
  signingKeyHex: string | undefined, action: NativeAction,
  requestId: string, payload: Record<string, unknown>,
): Promise<NativeResponse> {
  const unavailable = (code: string, status: NativeResponse["status"] = "unavailable"): NativeResponse => ({
    schema_revision: 1, action, request_id: requestId, status, code,
  });
  if (!validRequestId(requestId) || !validVerifiedSubject(subject)) return unavailable("invalid_identity_or_request");
  if (!service) return unavailable("private_native_route_not_configured");
  if (!signingKeyHex || !KEY.test(signingKeyHex)) return unavailable("native_signing_key_not_configured");
  let command: SignedNativeCommand;
  try { command = await sealNativeCommand(subject, requestId, action, payload, signingKeyHex); }
  catch { return unavailable("invalid_or_oversized_native_command", "invalid"); }
  try {
    const response = await service.fetch(new Request(NATIVE_COMMAND_URL, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(command),
      signal: AbortSignal.timeout(NATIVE_COMMAND_TIMEOUT_MS),
    }));
    if (!response.ok || Number(response.headers.get("content-length") ?? 0) > NATIVE_REPLY_MAX_BYTES) {
      return unavailable("native_command_refused", action.startsWith("execute") ? "start_outcome_unknown" : "unavailable");
    }
    const bytes = new Uint8Array(await response.arrayBuffer());
    if (bytes.length > NATIVE_REPLY_MAX_BYTES) return unavailable("native_reply_too_large");
    const reply = nativeResponseSchema.safeParse(JSON.parse(new TextDecoder().decode(bytes)));
    if (!reply.success || reply.data.request_id !== requestId || reply.data.action !== action) {
      return unavailable("native_reply_unattested", action.startsWith("execute") ? "start_outcome_unknown" : "unavailable");
    }
    return reply.data;
  } catch {
    // The operator may have persisted Temporal Start before losing its reply.
    // Never dispatch it again; get_run must reconcile the stable request_id.
    return unavailable("native_command_outcome_unconfirmed", action.startsWith("execute") ? "start_outcome_unknown" : "unavailable");
  }
}
