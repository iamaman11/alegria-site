// Exactly one authenticated Cloudflare MCP transport to the independently
// installed native siteArchitect command boundary. This does not select a
// Docker command, Task Queue, owner, SQL grant or user-controlled endpoint.
import { z } from "zod";
import { canonicalBoundedJson, hmacHex, validVerifiedSubject, type AdmissionService, type VerifiedSubject } from "./admission.ts";

// Rust accepts canonical, lowercase version-4 IDs only. The broader generic
// UUID shape would pass MCP validation and then fail native attestation.
export const nativeRequestIdSchema = z.string().regex(/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);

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
    after: z.array(z.string().regex(/^[A-Za-z0-9_-]{1,64}$/)).max(64).optional(),
  })).min(1).max(64),
});
export const nativeActionSchema = z.enum([
  "list_operations", "get_operation", "validate", "execute", "execute_dag",
  "get_run", "cancel_run", "diagnostics", "compare_runs",
]);
export type NativeAction = z.infer<typeof nativeActionSchema>;

const emptyPayload = z.strictObject({});
const typedInput = z.record(z.string().regex(/^[a-z][a-z0-9_-]{0,63}$/), z.json());

/** Exactly one runtime DTO per fixed MCP command. Dynamic owner data lives
 * only inside typed operation ports, never in transport/control fields. */
export const nativePayloadSchemas = {
  list_operations: emptyPayload,
  get_operation: z.strictObject({ operation: operationRefSchema }),
  validate: pureRecipeSchema,
  execute: z.strictObject({ operation: operationRefSchema, input: typedInput }),
  execute_dag: pureRecipeSchema,
  get_run: emptyPayload,
  cancel_run: emptyPayload,
  diagnostics: emptyPayload,
  compare_runs: z.strictObject({ first_request_id: nativeRequestIdSchema, second_request_id: nativeRequestIdSchema })
    .refine((value) => value.first_request_id !== value.second_request_id, "run identities must differ"),
} as const satisfies Record<NativeAction, z.ZodType>;
export type NativePayload<A extends NativeAction> = z.infer<(typeof nativePayloadSchemas)[A]>;

const resultStatus = z.enum(["available", "valid", "accepted", "running", "completed_history_observed_owner_unverified", "failed", "cancel_requested"]);
const errorStatus = z.enum(["invalid", "not_ready", "start_outcome_unknown", "unavailable"]);
type NativeErrorStatus = z.infer<typeof errorStatus>;
// The native owner is authoritative for its closed error vocabulary. The
// remaining codes are local Worker transport failures; neither side may
// introduce a new error without updating the checked cross-language contract.
const nativeErrorCodeSchema = z.enum([
  "invalid_payload", "unexpected_payload", "catalog_unavailable",
  "invalid_operation_reference", "operation_not_installed", "invalid_recipe",
  "recipe_or_installation_invalid", "invalid_execution_input",
  "operation_or_recipe_not_runnable", "temporal_start_unconfirmed",
  "temporal_history_not_observed", "temporal_history_state_unknown",
  "cancel_outcome_not_confirmed", "invalid_run_comparison",
  "first_history_not_observed", "second_history_not_observed",
  "runs_not_both_completed",
  "invalid_identity_or_request", "private_native_route_not_configured",
  "native_signing_key_not_configured", "invalid_or_oversized_native_command",
  "native_command_refused", "native_reply_too_large", "native_reply_unattested",
  "native_command_outcome_unconfirmed",
]);
type NativeErrorCode = z.infer<typeof nativeErrorCodeSchema>;
const nativeReplyIdentity = {
  schema_revision: z.literal(1), action: nativeActionSchema, request_id: nativeRequestIdSchema,
};

// A reply cannot simultaneously claim a result and an error, nor claim
// success without an actual typed payload. A failed Temporal History result
// remains an observed result, not a transport failure.
export const nativeResponseSchema = z.discriminatedUnion("status", [
  z.strictObject({ ...nativeReplyIdentity, status: resultStatus, result: z.record(z.string(), z.json()), code: z.never().optional() }),
  z.strictObject({ ...nativeReplyIdentity, status: errorStatus, code: nativeErrorCodeSchema, result: z.never().optional() }),
]);
export type NativeResponse = z.infer<typeof nativeResponseSchema>;

const allowedReplyStatuses: Record<NativeAction, ReadonlySet<NativeResponse["status"]>> = {
  list_operations: new Set(["available", "invalid", "not_ready", "unavailable"]),
  get_operation: new Set(["available", "invalid", "not_ready", "unavailable"]),
  validate: new Set(["valid", "invalid", "not_ready", "unavailable"]),
  execute: new Set(["accepted", "invalid", "not_ready", "start_outcome_unknown", "unavailable"]),
  execute_dag: new Set(["accepted", "invalid", "not_ready", "start_outcome_unknown", "unavailable"]),
  get_run: new Set(["running", "completed_history_observed_owner_unverified", "failed", "invalid", "not_ready", "unavailable"]),
  cancel_run: new Set(["cancel_requested", "invalid", "not_ready", "unavailable"]),
  diagnostics: new Set(["available", "invalid", "not_ready", "unavailable"]),
  compare_runs: new Set(["available", "invalid", "not_ready", "unavailable"]),
};

// The outer reply union is closed, but a status alone cannot prove that the
// correct action returned its expected evidence. These small projections
// validate only *transport facts*; owner-specific DTO validation stays with
// the installed Rust owner and is never invented in the Worker.
const acceptedResultSchema = z.object({
  status: z.literal("accepted"), request_id: nativeRequestIdSchema,
  step_count: z.number().int().min(1).max(64),
  parent_workflow_id: z.string().min(1), parent_workflow_run_id: z.string().min(1),
});
const observedRunResultSchema = z.object({
  request_id: nativeRequestIdSchema, parent_workflow_id: z.string().min(1),
  history_event_count: z.number().int().nonnegative(),
  status: z.enum([
    "temporal_running", "temporal_failed", "temporal_canceled",
    "temporal_terminated", "temporal_timed_out",
    "completed_history_observed_owner_unverified",
  ]),
});

function nativeResultMatchesAction(
  action: NativeAction, response: NativeResponse, requestId: string, payload: Record<string, unknown>,
): boolean {
  if (response.result === undefined) return true;
  const result = response.result;
  switch (action) {
    case "list_operations":
      return Array.isArray(result.operations);
    case "get_operation": {
      const observed = operationRefSchema.safeParse(
        z.object({ contract: z.object({ reference: operationRefSchema }) })
          .safeParse(result.operation).data?.contract.reference,
      );
      const requested = operationRefSchema.safeParse(payload.operation);
      return observed.success && requested.success
        && observed.data.id === requested.data.id && observed.data.revision === requested.data.revision;
    }
    case "validate": {
      const parsed = z.object({
        validation_level: z.literal("installed_pure_contract_and_dag_structure_only"),
        step_count: z.number().int().min(1).max(64),
        plan_hash: z.string().min(1), owner_dto_validated: z.literal(false),
        execution_started: z.literal(false),
      }).safeParse(result);
      return parsed.success && Array.isArray(payload.steps) && parsed.data.step_count === payload.steps.length;
    }
    case "execute":
    case "execute_dag": {
      const parsed = acceptedResultSchema.safeParse(result);
      return parsed.success && parsed.data.request_id === requestId
        && parsed.data.step_count === (action === "execute" ? 1
          : Array.isArray(payload.steps) ? payload.steps.length : -1);
    }
    case "get_run": {
      const parsed = observedRunResultSchema.safeParse(result);
      if (!parsed.success || parsed.data.request_id !== requestId) return false;
      const expectedStatus = parsed.data.status === "temporal_running" ? "running"
        : parsed.data.status === "completed_history_observed_owner_unverified"
          ? "completed_history_observed_owner_unverified" : "failed";
      return response.status === expectedStatus;
    }
    case "cancel_run": {
      const parsed = z.object({ request_id: nativeRequestIdSchema,
        status: z.literal("cancel_requested"), cancellation_observed: z.literal(false),
      }).safeParse(result);
      return parsed.success && parsed.data.request_id === requestId;
    }
    case "diagnostics":
      return z.object({ private_ingress: z.literal(true), transport_signature_verified: z.literal(true),
        installed_catalog_readable: z.boolean(), temporal_configured: z.boolean(),
      }).safeParse(result).success;
    case "compare_runs": {
      const parsed = z.object({ first_request_id: nativeRequestIdSchema, second_request_id: nativeRequestIdSchema,
        same_plan: z.boolean(), same_observed_owner_results: z.boolean(),
        comparison_level: z.literal("temporal_history_and_unverified_owner_receipts"),
      }).safeParse(result);
      return parsed.success && parsed.data.first_request_id === payload.first_request_id
        && parsed.data.second_request_id === payload.second_request_id;
    }
  }
}

type NativeDiagnosticStage = "identity" | "configuration" | "preflight" | "dispatch"
  | "private_http" | "private_transport" | "reply_size" | "reply_decode"
  | "reply_contract" | "native_reply";

/** Redacted, bounded, request-correlated logs. Never include a subject,
 * email, signature, input DTO, provider response, raw exception or URL. */
function logNativeCommand(
  action: NativeAction, requestId: string, stage: NativeDiagnosticStage, outcome: string,
  startedAt: number, code?: NativeErrorCode, httpStatus?: number,
): void {
  const event = {
    event: "site_architect.native_command", stage, action,
    request_id: nativeRequestIdSchema.safeParse(requestId).success ? requestId : null,
    outcome, ...(code ? { code } : {}),
    ...(httpStatus !== undefined ? { private_http_status: httpStatus } : {}),
    elapsed_ms: Math.max(0, Date.now() - startedAt),
  };
  const line = JSON.stringify(event);
  if (["start_outcome_unknown", "unavailable", "not_ready", "failed"].includes(outcome)) {
    console.warn(line);
  } else {
    console.log(line);
  }
}

export const signedNativeCommandSchema = z.strictObject({
  schema_revision: z.literal(1), request_id: nativeRequestIdSchema,
  issuer: z.string(), resource: z.string(), subject: z.string(),
  action: nativeActionSchema,
  issued_at_unix_seconds: z.number().int().safe(),
  expires_at_unix_seconds: z.number().int().safe(),
  nonce: nativeRequestIdSchema, payload_json: z.string().min(2).max(65_536),
  payload_sha256_hex: z.string().regex(/^[0-9a-f]{64}$/),
  signature_hex: z.string().regex(/^[0-9a-f]{64}$/),
});
export type SignedNativeCommand = z.infer<typeof signedNativeCommandSchema>;

const NATIVE_COMMAND_URL = "http://admission.internal/v1/site-architect/command";
const NATIVE_REPLY_MAX_BYTES = 262_144;
const NATIVE_COMMAND_TIMEOUT_MS = 60_000;
const KEY = /^[0-9a-f]{64}$/;

/** Enforce the reply cap while streaming, rather than allocating an unbounded
 * ArrayBuffer before testing its length. Large native diagnostics are not an
 * excuse to exceed the Worker resource budget. */
async function boundedNativeReplyBytes(response: Response): Promise<Uint8Array | undefined> {
  if (!response.body) return;
  const reader = response.body.getReader();
  const chunks: Uint8Array[] = [];
  let total = 0;
  try {
    for (;;) {
      const { value, done } = await reader.read();
      if (done) break;
      total += value.byteLength;
      if (total > NATIVE_REPLY_MAX_BYTES) {
        await reader.cancel().catch(() => undefined);
        return;
      }
      chunks.push(value);
    }
    const bytes = new Uint8Array(total);
    let offset = 0;
    for (const chunk of chunks) {
      bytes.set(chunk, offset);
      offset += chunk.byteLength;
    }
    return bytes;
  } finally {
    reader.releaseLock();
  }
}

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
  if (!nativeRequestIdSchema.safeParse(requestId).success || !nativeRequestIdSchema.safeParse(nonce).success
    || !validVerifiedSubject(subject) || !KEY.test(signingKeyHex)) {
    throw new Error("untrusted native command signing inputs");
  }
  const parsedPayload = nativePayloadSchemas[action].safeParse(payload);
  if (!parsedPayload.success) throw new Error("invalid native action payload");
  const payload_json = canonicalBoundedJson(parsedPayload.data as Record<string, unknown>, 65_536);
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
  const startedAt = Date.now();
  const unavailable = (
    code: NativeErrorCode, status: NativeErrorStatus = "unavailable",
    stage: NativeDiagnosticStage = "private_transport", httpStatus?: number,
  ): NativeResponse => {
    logNativeCommand(action, requestId, stage, status, startedAt, code, httpStatus);
    return { schema_revision: 1, action, request_id: requestId, status, code };
  };
  if (!nativeRequestIdSchema.safeParse(requestId).success || !validVerifiedSubject(subject)) {
    return unavailable("invalid_identity_or_request", "unavailable", "identity");
  }
  if (!service) return unavailable("private_native_route_not_configured", "unavailable", "configuration");
  if (!signingKeyHex || !KEY.test(signingKeyHex)) {
    return unavailable("native_signing_key_not_configured", "unavailable", "configuration");
  }
  let command: SignedNativeCommand;
  try { command = await sealNativeCommand(subject, requestId, action, payload, signingKeyHex); }
  catch { return unavailable("invalid_or_oversized_native_command", "invalid", "preflight"); }
  // This is an attempted dispatch, not evidence that the native server
  // received the command or that Temporal started. Keep its exact request ID.
  logNativeCommand(action, requestId, "dispatch", "attempted", startedAt);
  let response: Response;
  try {
    response = await service.fetch(new Request(NATIVE_COMMAND_URL, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(command),
      signal: AbortSignal.timeout(NATIVE_COMMAND_TIMEOUT_MS),
    }));
  } catch {
    // The operator may have persisted Temporal Start before losing its reply.
    // Never dispatch it again; get_run must reconcile the stable request_id.
    return unavailable("native_command_outcome_unconfirmed",
      action.startsWith("execute") ? "start_outcome_unknown" : "unavailable", "private_transport");
  }
  const uncertain = action.startsWith("execute") ? "start_outcome_unknown" : "unavailable";
  if (!response.ok) {
    return unavailable("native_command_refused", uncertain, "private_http", response.status);
  }
  const declaredSize = Number(response.headers.get("content-length") ?? 0);
  if (!Number.isFinite(declaredSize) || declaredSize > NATIVE_REPLY_MAX_BYTES) {
    return unavailable("native_reply_too_large", uncertain, "reply_size", response.status);
  }
  let bytes: Uint8Array | undefined;
  try { bytes = await boundedNativeReplyBytes(response); }
  catch {
    return unavailable("native_command_outcome_unconfirmed", uncertain, "private_transport", response.status);
  }
  if (!bytes) return unavailable("native_reply_too_large", uncertain, "reply_size", response.status);
  let decoded: unknown;
  try { decoded = JSON.parse(new TextDecoder().decode(bytes)); }
  catch { return unavailable("native_reply_unattested", uncertain, "reply_decode", response.status); }
  const reply = nativeResponseSchema.safeParse(decoded);
  if (!reply.success || reply.data.request_id !== requestId || reply.data.action !== action
    || !allowedReplyStatuses[action].has(reply.data.status)
    || !nativeResultMatchesAction(action, reply.data, requestId, payload)) {
    return unavailable("native_reply_unattested", uncertain, "reply_contract", response.status);
  }
  logNativeCommand(action, requestId, "native_reply", reply.data.status,
    startedAt, "code" in reply.data ? reply.data.code : undefined, response.status);
  return reply.data;
}
