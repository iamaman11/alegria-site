// Exactly one authenticated Cloudflare MCP transport to the independently
// installed native siteArchitect command boundary. This does not select a
// Docker command, Task Queue, owner, SQL grant or user-controlled endpoint.
import { z } from "zod";
import { canonicalBoundedJson, hmacHex, validVerifiedSubject, type AdmissionService, type VerifiedSubject } from "./admission.ts";

// Rust accepts canonical lowercase RFC UUIDv4 and UUIDv7 run correlations.
// The server-assigned UUID is preserved; transport nonces remain random v4.
// Same UTF-8 command and native reply envelope budgets as Rust's
// signed_native_mcp_v1. Worker tests exercise both sides of the boundary.
export const NATIVE_COMMAND_MAX_PAYLOAD_BYTES = 384 * 1024;
// A 1,000-page plan with menus already has ~19,000 JSON values. Bound
// traversal separately from UTF-8 bytes and keep the smaller preview limit.
const NATIVE_COMMAND_MAX_NODES = 65_536;
const NATIVE_REPLY_MAX_BYTES = 2 * 1024 * 1024;

export const nativeRequestIdSchema = z.string().regex(/^[0-9a-f]{8}-[0-9a-f]{4}-[47][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
const nativeNonceSchema = z.string().regex(/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);

export const operationRefSchema = z.strictObject({
  id: z.string().regex(/^[a-z][a-z0-9._-]{0,127}$/),
  revision: z.number().int().min(1).max(4_294_967_295),
});
export type OperationRef = z.infer<typeof operationRefSchema>;
export const operationKey = ({id, revision}: OperationRef) => `${id}@${revision}`;
export const stepName = z.string().regex(/^[A-Za-z0-9_-]{1,64}$/);
export const portName = z.string().regex(/^[a-z][a-z0-9_-]{0,63}$/);
const stepPort = {
  step: stepName,
  port: portName,
};
const savedSource = z.strictObject({ kind: z.literal("saved"), request_id: nativeRequestIdSchema, ...stepPort });
const selectedOutput = z.strictObject(stepPort);
export const recipeSourceSchema = z.discriminatedUnion("kind", [
  z.strictObject({ kind: z.literal("literal"), value: z.record(z.string(), z.json()) }),
  z.strictObject({ kind: z.literal("produced"), ...stepPort }),
  savedSource,
]);
export const pureRecipeSchema = z.strictObject({
  steps: z.array(z.strictObject({
    id: stepName,
    operation: operationRefSchema,
    inputs: z.record(portName, recipeSourceSchema),
    after: z.array(z.string().regex(/^[A-Za-z0-9_-]{1,64}$/)).max(64).optional(),
  })).min(1).max(64),
});
export const nativeActionSchema = z.enum([
  "list_operations", "get_operation", "validate", "execute", "execute_dag",
  "get_run", "cancel_run", "diagnostics", "compare_runs",
]);
export type NativeAction = z.infer<typeof nativeActionSchema>;

const utcSecond = z.number().int().min(1).max(253_402_300_799);
export const scheduleTimingSchema = z.discriminatedUnion("kind", [
  z.strictObject({ kind: z.literal("once"), at_utc_seconds: utcSecond }),
  z.strictObject({ kind: z.literal("interval"), first_at_utc_seconds: utcSecond,
    every_seconds: utcSecond, last_at_utc_seconds: utcSecond.nullable().optional() }),
  z.strictObject({ kind: z.literal("calendar"), cron: z.string().min(1).max(512),
    time_zone: z.string().min(1).max(128).regex(/^[A-Za-z0-9/_+-]+$/),
    not_before_utc_seconds: utcSecond, not_after_utc_seconds: utcSecond.nullable().optional() }),
]).refine(timing => timing.kind === "once" || (timing.kind === "interval"
  ? timing.last_at_utc_seconds == null || timing.last_at_utc_seconds >= timing.first_at_utc_seconds
  : timing.cron.trim() === timing.cron && !/[\x00-\x1f\x7f]/.test(timing.cron)
    && (timing.not_after_utc_seconds == null || timing.not_after_utc_seconds >= timing.not_before_utc_seconds)),
  "invalid schedule window or calendar expression");

function canonicalTiming(timing: z.infer<typeof scheduleTimingSchema>): Record<string, unknown> {
  if (timing.kind === "interval") return { ...timing, last_at_utc_seconds: timing.last_at_utc_seconds ?? null };
  if (timing.kind === "calendar") return { ...timing, not_after_utc_seconds: timing.not_after_utc_seconds ?? null };
  return timing;
}

const archivePageSelectionSchema = z.strictObject({
  step: stepName,
  offset: z.number().int().min(0).max(4_294_967_295),
  limit: z.number().int().min(1).max(250),
});
const attemptLabel = z.strictObject({site_key:z.string(),topic_key:z.string(),object:z.string()});
const emptyPayload = z.strictObject({});
const typedInput = z.record(z.string().regex(/^[a-z][a-z0-9_-]{0,63}$/), z.json());

/** Exactly one runtime DTO per fixed MCP command. Dynamic owner data lives
 * only inside typed operation ports, never in transport/control fields. */
export const nativePayloadSchemas = {
  list_operations: emptyPayload,
  get_operation: z.strictObject({ operation: operationRefSchema }),
  validate: pureRecipeSchema.extend({ mode: z.enum(["structure", "owners"]).optional(),
    schedule: scheduleTimingSchema.optional() }),
  execute: z.strictObject({ operation: operationRefSchema, input: typedInput, work:attemptLabel.optional(), installed_scope:z.literal(true).optional() }),
  execute_dag: z.strictObject({
    work:attemptLabel.optional(),
    steps: pureRecipeSchema.shape.steps.optional(), schedule: scheduleTimingSchema.optional(),
    target: z.literal("schedule").optional(), control: z.enum(["resume", "update"]).optional(),
  }).refine(args => args.target === "schedule" || args.control !== undefined
    ? args.target === "schedule" && args.steps === undefined
      && (args.control === "resume" && args.schedule === undefined
        || args.control === "update" && args.schedule !== undefined)
    : args.steps !== undefined, "provide a recipe or exclusive schedule control"),
  get_run: z.strictObject({
    target: z.literal("schedule").optional(), archive_page: archivePageSelectionSchema.optional(),
    view: z.enum(["diagnostics", "outputs"]).optional(), output: selectedOutput.optional(),
  }).refine(args => [args.target, args.archive_page, args.view, args.output].filter(x => x !== undefined).length <= 1,
    "choose one run view"),
  cancel_run: z.strictObject({ target: z.literal("schedule").optional() }),
  diagnostics: emptyPayload,
  compare_runs: z.strictObject({ first_request_id: nativeRequestIdSchema, second_request_id: nativeRequestIdSchema })
    .refine((value) => value.first_request_id !== value.second_request_id, "run identities must differ"),
} as const satisfies Record<NativeAction, z.ZodType>;
export type NativePayload<A extends NativeAction> = z.infer<(typeof nativePayloadSchemas)[A]>;

const resultStatus = z.enum(["available", "structurally_valid", "accepted", "observed", "cancel_requested"]);
const errorStatus = z.enum(["invalid", "not_ready", "start_outcome_unknown", "unavailable"]);
type NativeErrorStatus = z.infer<typeof errorStatus>;
const nativeErrorCodeSchema = z.enum([
  "invalid_payload", "installation_unavailable", "native_application_error",
  "result_serialization_failed", "unexpected_start_result", "native_reply_budget_exceeded",
  "invalid_identity_or_request", "private_native_route_not_configured",
  "native_signing_key_not_configured", "invalid_or_oversized_native_command",
  "native_command_refused", "native_reply_too_large", "native_reply_unattested",
  "native_command_outcome_unconfirmed",
]);
type NativeErrorCode = z.infer<typeof nativeErrorCodeSchema>;
const nativeReplyIdentity = {
  schema_revision: z.literal(1), action: nativeActionSchema, request_id: nativeRequestIdSchema,
};
const diagnosticSchema = z.strictObject({
  stage: z.string().min(1).max(64), code: z.string().min(1).max(128),
  next_action: z.string().min(1).max(128),
});

// Dynamic owner payloads are confined to the result field. The transport
// validates identity, action and precise observation/authority invariants.
export const nativeResultData = z.record(z.string(), z.json());
export const nativeResponseSchema = z.discriminatedUnion("status", [
  z.strictObject({ ...nativeReplyIdentity, status: resultStatus, result: nativeResultData, code: z.never().optional() }),
  z.strictObject({ ...nativeReplyIdentity, status: errorStatus, code: nativeErrorCodeSchema,
    diagnostic: diagnosticSchema.nullable().optional(), result: z.never().optional() }),
]);
export type NativeResponse = z.infer<typeof nativeResponseSchema>;
const successStatus: Record<NativeAction, z.infer<typeof resultStatus>> = {
  list_operations: "available", get_operation: "available", validate: "structurally_valid",
  execute: "accepted", execute_dag: "accepted", get_run: "observed",
  cancel_run: "cancel_requested", diagnostics: "available", compare_runs: "available",
};
const fingerprint = z.string().regex(/^[0-9a-f]{64}$/);
export const artifact = z.strictObject({ id: z.string().min(1), revision: z.number().int().positive() });
const descriptorBase = { schema_id: z.string().min(1), revision: z.number().int().positive() };
const descriptor = z.discriminatedUnion("format", [
  z.strictObject({ ...descriptorBase, format: z.literal("json_schema2020_12"),
    json_schema: z.union([z.boolean(), z.record(z.string(), z.json())]) }),
  z.strictObject({ ...descriptorBase, format: z.literal("protobuf_file_descriptor_set"),
    descriptor_hex: z.string().regex(/^(?:[0-9a-f]{2})+$/).max(131_072) }),
]);
const ownerSchema = z.strictObject({
  fingerprint, inputs: z.record(z.string(), descriptor), outputs: z.record(z.string(), descriptor),
  failure: descriptor,
});
const pins = {
  contract_hash: fingerprint, owner_schema_hash: fingerprint.nullable(),
  owner_schema_build_id: z.string().min(1).nullable().optional(),
};
export const readiness = z.object({
  contract_hash: pins.contract_hash.optional(), owner_schema_hash: pins.owner_schema_hash.optional(),
  owner_schema_build_id: pins.owner_schema_build_id,
  operation: operationRefSchema,
  native_start_mode: z.enum(["pure", "installed_policy", "unavailable"]).optional(),
  evidence: z.object({ route_pin: z.enum(["pinned_in_trusted_catalog", "not_present", "not_assessed"]) }).optional(),
});

export const declarationSchema = z.object({
  contract: z.object({ reference: operationRefSchema, owner: z.string().min(1),
    inputs: z.record(z.string(), artifact), outputs: z.record(z.string(), artifact),
    effects: z.array(z.string()), idempotency: z.enum(["pure", "idempotent", "at_most_once"]) }),
  ...pins,
  runtime_proof: z.literal("not_assessed"),
});
export function sameOperation(a: OperationRef, b: OperationRef) {
  return a.id === b.id && a.revision === b.revision;
}
// A readiness row can come from an older client without the optional pins.
// When supplied, the pins must identify the same revision of the same contract.
function matchesDeclaration(row: z.infer<typeof declarationSchema>, state: z.infer<typeof readiness>) {
  return sameOperation(row.contract.reference, state.operation)
    && (state.contract_hash === undefined || state.contract_hash === row.contract_hash)
    && (state.owner_schema_hash === undefined || state.owner_schema_hash === row.owner_schema_hash)
    && (state.owner_schema_build_id === undefined || row.owner_schema_build_id === undefined
      || state.owner_schema_build_id === row.owner_schema_build_id);
}

const compatiblePorts = z.record(portName, z.array(z.strictObject({operation: operationRefSchema, port: portName})));
const nativeInput = z.object({
  shape: z.enum(["owner_dto", "port_objects"]),
  input_ports: z.record(portName, artifact), output_ports: z.record(portName, artifact),
});
const compatibility = z.object({
  schema_revision: z.literal(1), producers_by_input: compatiblePorts, consumers_by_output: compatiblePorts,
});

type Ports = Record<string, z.infer<typeof artifact>>;
function samePorts<T>(declared: Ports, observed: Record<string, T>, matches: (port: Ports[string], value: T) => boolean) {
  return Object.keys(declared).length === Object.keys(observed).length
    && Object.entries(declared).every(([name, port]) => Object.hasOwn(observed, name) && matches(port, observed[name]!));
}
const matchesDescriptor = (port: Ports[string], dto: z.infer<typeof descriptor>) =>
  port.id === dto.schema_id && port.revision === dto.revision;

// Use the native declaration as the port inventory. A matching fingerprint
// field alone cannot establish that the returned port descriptors agree.
export const operationDetail = z.object({
  operation: declarationSchema, owner_schema: ownerSchema.nullable(), operation_readiness: readiness,
  native_command_scope_path: z.array(z.string().regex(/^[A-Za-z0-9_]{1,64}$/)).min(1).max(4).optional(),
  native_single_input: nativeInput.nullish(), structural_port_compatibility: compatibility.nullish(),
  readiness: z.literal("declaration_only; runtime_not_attested"),
}).refine(({operation, operation_readiness, owner_schema, native_single_input: single,
  native_command_scope_path: path, structural_port_compatibility: links}) => {
  const {inputs, outputs} = operation.contract;
  return matchesDeclaration(operation, operation_readiness)
    && (!path || (operation.contract.effects.length > 0 && Object.keys(inputs).length === 1))
    && (owner_schema?.fingerprint ?? null) === operation.owner_schema_hash
    && (!owner_schema || (samePorts(inputs, owner_schema.inputs, matchesDescriptor)
      && samePorts(outputs, owner_schema.outputs, matchesDescriptor)))
    && (!single || (single.shape === (Object.keys(inputs).length === 1 ? "owner_dto" : "port_objects")
      && samePorts(inputs, single.input_ports, sameOperation) && samePorts(outputs, single.output_ports, sameOperation)))
    && (!links || (samePorts(inputs, links.producers_by_input, () => true)
      && samePorts(outputs, links.consumers_by_output, () => true)));
}, "Operation declaration, readiness and port metadata disagree");

const scheduleObservationSchema = z.strictObject({
  kind: z.literal("schedule"), request_id: nativeRequestIdSchema,
  schedule_id: z.string().regex(/^alegria-schedule-v1-[0-9a-f]{64}-[0-9a-f-]{36}$/),
  timing: scheduleTimingSchema, step_count: z.number().int().min(1).max(64),
  paused: z.boolean(), action_count: z.number().int().nonnegative(),
  overlap_skipped: z.number().int().nonnegative(), missed_catchup_window: z.number().int().nonnegative(),
  future_action_times_utc_seconds: z.array(utcSecond).max(100),
  recent_occurrences: z.array(z.strictObject({
    request_id: nativeRequestIdSchema, launcher_workflow_id: z.string().min(1).max(512),
    nominal_utc_seconds: utcSecond,
  })).max(10),
});

function matchesScheduleObservation(result: unknown, requestId: string) {
  const parsed = scheduleObservationSchema.safeParse(result);
  if (!parsed.success || parsed.data.request_id !== requestId
    || !parsed.data.schedule_id.endsWith("-" + requestId)) return null;
  const nominal = (time: number) => {
    const t = parsed.data.timing;
    if (t.kind === "once") return time === t.at_utc_seconds;
    if (t.kind === "interval") return time >= t.first_at_utc_seconds
      && (t.last_at_utc_seconds == null || time <= t.last_at_utc_seconds)
      && (time - t.first_at_utc_seconds) % t.every_seconds === 0;
    return time >= t.not_before_utc_seconds
      && (t.not_after_utc_seconds == null || time <= t.not_after_utc_seconds);
  };
  if (!parsed.data.future_action_times_utc_seconds.every(nominal)
    || new Set(parsed.data.recent_occurrences.map(o => o.request_id)).size !== parsed.data.recent_occurrences.length) return null;
  return parsed.data;
}

const acceptedResultSchema = z.strictObject({
  status: z.literal("accepted"), request_id: nativeRequestIdSchema,
  step_count: z.number().int().min(1).max(64),
  run_kind: z.enum(["execution", "owner_validation"]),
  parent_workflow_id: z.string().min(1), parent_workflow_run_id: z.string().min(1),
});
const ownerValidationReport = z.strictObject({
  schema_revision: z.literal(1), plan_hash: fingerprint,
  steps: z.record(z.string(), z.strictObject({
    operation: operationRefSchema, owner: z.string().min(1),
    contract_hash: fingerprint, request_hash: fingerprint,
    deferred_input_ports: z.array(z.string().min(1)),
  })),
});
export const outputRow = z.strictObject({
  operation: operationRefSchema, schema: artifact, source: savedSource,
  byte_length: z.number().int().positive(), json_text: z.string().optional(),
  result_ref: z.strictObject({
    dispatch_key: z.string().regex(/^[0-9a-f]{64}$/),
    result_content_hash: z.string().regex(/^[0-9a-f]{64}$/),
  }).optional(),
});

export const outputView = z.strictObject({
  parent_workflow_run_id: z.string().min(1),
  view: z.literal("outputs"), request_id: nativeRequestIdSchema,
  status: z.literal("completed_history_observed_owner_unverified"),
  history_receipt_plan_consistency_verified: z.literal(true),
  owner_receipt_independently_verified: z.literal(false),
  outputs: z.array(outputRow).min(1),
});

// Check exact locators on both reads. Index responses never contain owner data.
// Keep JSON as text to avoid rounding large integers at the JS boundary.
function matchesOutputs(result: unknown, requestId: string, selection: unknown) {
  const view = outputView.safeParse(result);
  if (!view.success || view.data.request_id !== requestId) return false;
  const { outputs } = view.data;
  if (selection === undefined) {
    const seen = new Set<string>();
    for (const {source, json_text, result_ref} of outputs) {
      const key = source.step + ":" + source.port;
      if (source.request_id !== requestId || json_text !== undefined || result_ref !== undefined || seen.has(key)) return false;
      seen.add(key);
    }
    return true;
  }
  const pick = selectedOutput.safeParse(selection);
  if (!pick.success || outputs.length !== 1) return false;
  const {source, json_text, byte_length} = outputs[0]!;
  if (source.request_id !== requestId || source.step !== pick.data.step || source.port !== pick.data.port
      || json_text === undefined || new TextEncoder().encode(json_text).length !== byte_length) return false;
  try {
    const value: unknown = JSON.parse(json_text);
    return value !== null && typeof value === "object" && !Array.isArray(value);
  } catch { return false; }
}

export const observedRunResultSchema = z.object({
  request_id: nativeRequestIdSchema, parent_workflow_id: z.string().min(1),
  parent_workflow_run_id: z.string().min(1),
  history_event_count: z.number().int().positive(),
  validation_children_started: z.number().int().nonnegative(),
  execution_children_started: z.number().int().nonnegative(),
  execution_children_initiated: z.number().int().nonnegative(),
  run_kind: z.enum(["execution", "owner_validation"]),
  owner_validation_report: ownerValidationReport.nullable(),
  failure_observations: z.array(z.strictObject({
    instance: z.string().min(1), operation: operationRefSchema,
    phase: z.enum(["validation", "execution"]), event_id: z.number().int().positive(),
    diagnostic: z.strictObject({
      code: z.string().max(96).regex(/^[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)*$/),
      item_index: z.number().int().min(0).max(65535).nullable(),
    }).nullable(),
  })).max(128),
  history_receipt_plan_consistency_verified: z.boolean(),
  owner_receipt_independently_verified: z.literal(false),
  receipt: z.record(z.string(), z.json()).nullable(),
  status: z.enum(["temporal_running", "temporal_failed", "temporal_canceled",
    "temporal_terminated", "temporal_timed_out", "completed_history_observed_owner_unverified",
    "completed_owner_validation_observed"]),
});

// A diagnostic read never transports the receipt, arbitrary provider fields
// or raw command inputs. Bind each observed failure to the exact plan step.
export const diagnosticRun = observedRunResultSchema.omit({
  receipt: true, owner_validation_report: true, parent_workflow_id: true,
}).extend({
  view: z.literal("diagnostics"), receipt_present: z.boolean(),
  trace: z.strictObject({
    plan_hash: fingerprint, history_span_ms: z.number().int().nonnegative().nullable(),
    steps: z.array(z.strictObject({
      instance: z.string().min(1), operation: operationRefSchema,
      owner: z.string().min(1), contract_hash: fingerprint,
      inputs: z.record(z.string(), z.string()), outputs: z.record(z.string(), z.string()),
    })).min(1).max(64),
  }),
}).strict().refine(run => {
  const steps = new Map(run.trace.steps.map(step => [step.instance, step.operation]));
  const completed = run.status === "completed_history_observed_owner_unverified";
  return steps.size === run.trace.steps.length
    && run.receipt_present === completed && run.history_receipt_plan_consistency_verified === completed
    && (run.run_kind === "execution" ? run.status !== "completed_owner_validation_observed"
      : !completed && !run.execution_children_started && !run.execution_children_initiated)
    && run.execution_children_started <= run.execution_children_initiated
    && (run.status === "temporal_failed" || run.failure_observations.length === 0)
    && run.failure_observations.every(f => {
      const expected = steps.get(f.instance);
      return expected !== undefined && sameOperation(expected, f.operation);
    });
});

// Validate only the transport identity and page boundaries at this edge.
// The native authenticated client verifies the typed content and exact
// immutable SQL/History receipts, not the Cloudflare transport.
const archiveIdentitySchema = z.object({
  admission_id: nativeRequestIdSchema,
  dispatch_execution_key: z.string().regex(/^[0-9a-f]{64}$/),
  raw_bytes: z.number().int().positive(),
  normalized_bytes: z.number().int().positive(),
  normalized_hash: z.string().regex(/^[0-9a-f]{64}$/),
});
const archiveScopeSchema = z.object({ run_id: nativeRequestIdSchema });
const archiveCursor = {
  offset: z.number().int().nonnegative(),
  next_offset: z.number().int().nonnegative().nullable(),
};
const archivePageResultSchema = z.strictObject({
  status: z.literal("verified_paid_archive_page"),
  request_id: nativeRequestIdSchema,
  parent_workflow_run_id: nativeRequestIdSchema,
  step: stepName,
  archive_page: z.discriminatedUnion("kind", [
    z.strictObject({ kind: z.literal("competitors"), page: z.object({
      ...archiveCursor,
      result: z.object({ request: z.object({ scope: archiveScopeSchema }),
        returned_count: z.number().int().min(0).max(1000), archive: archiveIdentitySchema }),
      domains: z.array(z.object({ domain: z.string().min(1) })).max(100),
    }) }),
    z.strictObject({ kind: z.literal("demand"), page: z.object({
      kind: z.enum(["ideas", "metrics"]),
      page: z.object({ ...archiveCursor, archive: archiveIdentitySchema,
        evidence: z.object({ target: z.object({ scope: archiveScopeSchema }),
          provider_result_count: z.number().int().nonnegative().max(4_294_967_295) }),
        rows: z.array(z.json()).max(250),
      }),
    }) }),
  ]),
});

function matchesArchivePage(result: unknown, requestId: string, selection: unknown): boolean {
  const requested = archivePageSelectionSchema.safeParse(selection);
  const parsed = archivePageResultSchema.safeParse(result);
  if (!requested.success || !parsed.success || parsed.data.request_id !== requestId
    || parsed.data.step !== requested.data.step) return false;
  const archive = parsed.data.archive_page;
  const { offset, limit } = requested.data;
  const { page, total, rowCount, runId } = archive.kind === "competitors"
    ? { page: archive.page, total: archive.page.result.returned_count,
      rowCount: archive.page.domains.length, runId: archive.page.result.request.scope.run_id }
    : { page: archive.page.page, total: archive.page.page.evidence.provider_result_count,
      rowCount: archive.page.page.rows.length, runId: archive.page.page.evidence.target.scope.run_id };
  const end = Math.min(offset + limit, total);
  return runId === requestId && page.offset === offset && offset <= total
    && (archive.kind !== "competitors" || limit <= 100)
    && rowCount === end - offset && page.next_offset === (end < total ? end : null);
}

function startsNativeRun(action: NativeAction, payload: Record<string, unknown>): boolean {
  return action === "execute" || action === "execute_dag" || (action === "validate" && payload.mode === "owners");
}

function nativeResultMatchesAction(
  action: NativeAction, response: NativeResponse, requestId: string, payload: Record<string, unknown>,
): boolean {
  if (response.result === undefined) {
    return response.status !== "start_outcome_unknown" || startsNativeRun(action, payload);
  }
  const expectedStatus = action === "validate" && payload.mode === "owners" ? "accepted" : successStatus[action];
  if (response.status !== expectedStatus) return false;
  const result = response.result;
  switch (action) {
    case "list_operations": {
      const parsed = z.object({ operations: z.array(declarationSchema),
        operation_readiness: z.array(readiness),
        readiness: z.literal("declarations_only; live_temporal_owner_and_history_not_assessed") }).safeParse(result);
      if (!parsed.success) return false;
      const key = (operation: z.infer<typeof operationRefSchema>) => operation.id + "@" + operation.revision;
      const ids = new Set(parsed.data.operations.map(row => key(row.contract.reference)));
      const states = new Map(parsed.data.operation_readiness.map(row => [key(row.operation), row]));
      return ids.size === parsed.data.operations.length && states.size === parsed.data.operation_readiness.length
        && ids.size === states.size && parsed.data.operations.every(row => {
          const state = states.get(key(row.contract.reference));
          return state !== undefined && matchesDeclaration(row, state);
        });
    }
    case "get_operation": {
      const parsed = operationDetail.safeParse(result);
      const requested = operationRefSchema.safeParse(payload.operation);
      return parsed.success && requested.success && sameOperation(parsed.data.operation.contract.reference, requested.data);
    }
    case "validate": {
      if (payload.mode === "owners") {
        if (payload.schedule !== undefined) return false;
        const accepted = acceptedResultSchema.safeParse(result);
        return accepted.success && accepted.data.request_id === requestId
          && accepted.data.run_kind === "owner_validation"
          && Array.isArray(payload.steps) && accepted.data.step_count === payload.steps.length;
      }
      const parsed = z.object({
        validation_level: z.literal("installed_contract_and_dag_structure_only"),
        required_effects: z.array(z.string().min(1)),
        effect_policy: z.enum(["not_required", "not_evaluated"]),
        step_count: z.number().int().min(1).max(64), plan_hash: fingerprint,
        owner_dto_validated: z.literal(false), owner_validation: z.literal("not_performed"),
        execution_started: z.literal(false), domain_outcome: z.literal("not_evaluated"),
      }).safeParse(result);
      if (payload.schedule !== undefined) {
        const requested = scheduleTimingSchema.safeParse(payload.schedule);
        const observed = z.strictObject({
          timing: scheduleTimingSchema,
          validation_level: z.literal("timing_shape_and_window_only"),
          temporal_calendar_validation: z.literal("not_performed"),
          schedule_created: z.literal(false), occurrence_authorized: z.literal(false),
        }).safeParse(result.schedule_validation);
        if (!requested.success || !observed.success
          || canonicalBoundedJson(canonicalTiming(requested.data), 4096)
            !== canonicalBoundedJson(canonicalTiming(observed.data.timing), 4096)) return false;
      } else if (result.schedule_validation !== undefined) return false;
      return parsed.success && Array.isArray(payload.steps) && parsed.data.step_count === payload.steps.length
        && new Set(parsed.data.required_effects).size === parsed.data.required_effects.length
        && parsed.data.effect_policy === (parsed.data.required_effects.length === 0 ? "not_required" : "not_evaluated");
    }
    case "execute":
    case "execute_dag": {
      if (action === "execute_dag" && payload.target === "schedule" && payload.control === "resume") {
        return matchesScheduleObservation(result, requestId)?.paused === false;
      }
      if (action === "execute_dag" && payload.target === "schedule" && payload.control === "update") {
        const observed = matchesScheduleObservation(result, requestId);
        const timing = scheduleTimingSchema.safeParse(payload.schedule);
        return observed !== null && observed.paused && timing.success
          && canonicalBoundedJson(canonicalTiming(observed.timing), 4096)
            === canonicalBoundedJson(canonicalTiming(timing.data), 4096);
      }
      if (action === "execute_dag" && payload.schedule !== undefined) {
        const observed = matchesScheduleObservation(result, requestId);
        const timing = scheduleTimingSchema.safeParse(payload.schedule);
        return observed !== null && timing.success && Array.isArray(payload.steps)
          && observed.step_count === payload.steps.length
          && canonicalBoundedJson(canonicalTiming(observed.timing), 4096)
            === canonicalBoundedJson(canonicalTiming(timing.data), 4096);
      }
      const parsed = acceptedResultSchema.safeParse(result);
      return parsed.success && parsed.data.request_id === requestId
        && parsed.data.run_kind === "execution"
        && parsed.data.step_count === (action === "execute" ? 1
          : Array.isArray(payload.steps) ? payload.steps.length : -1);
    }
    case "get_run": {
      const outputs = payload.view === "outputs" || payload.output !== undefined;
      if (payload.view === "diagnostics" || (outputs && result.view === "diagnostics")) {
        const trace = diagnosticRun.safeParse(result);
        return trace.success && trace.data.request_id === requestId && (!outputs || !trace.data.receipt_present);
      }
      if (outputs) return matchesOutputs(result, requestId, payload.output);
      if (payload.target === "schedule") return matchesScheduleObservation(result, requestId) !== null;
      if (payload.archive_page !== undefined) return matchesArchivePage(result, requestId, payload.archive_page);
      const parsed = observedRunResultSchema.safeParse(result);
      if (!parsed.success || parsed.data.request_id !== requestId) return false;
      const completed = parsed.data.status === "completed_history_observed_owner_unverified";
      const validationCompleted = parsed.data.status === "completed_owner_validation_observed";
      return (parsed.data.status === "temporal_failed" || parsed.data.failure_observations.length === 0)
        && parsed.data.history_receipt_plan_consistency_verified === completed
        && (parsed.data.receipt !== null) === completed
        && (parsed.data.owner_validation_report !== null) === validationCompleted
        && (parsed.data.run_kind === "execution"
          ? !validationCompleted
          : !completed && parsed.data.execution_children_started === 0
            && parsed.data.execution_children_initiated === 0
            && (!validationCompleted || Object.keys(parsed.data.owner_validation_report!.steps).length
              === parsed.data.validation_children_started));
    }
    case "cancel_run": {
      if (payload.target === "schedule") return matchesScheduleObservation(result, requestId)?.paused === true;
      const parsed = z.object({ request_id: nativeRequestIdSchema,
        status: z.literal("cancel_requested"), cancellation_observed: z.literal(false) }).safeParse(result);
      return parsed.success && parsed.data.request_id === requestId;
    }
    case "diagnostics": {
      const check = z.enum(["verified", "unavailable", "timed_out", "not_assessed"]);
      return z.object({ catalog: check, temporal_configuration: check, temporal_namespace_read: check,
        effect_policy_configured: z.boolean().optional(),
        owner_runtime: z.literal("not_assessed"), owner_history: z.literal("not_assessed"),
        user_acceptance: z.literal("not_assessed") }).safeParse(result).success;
    }
    case "compare_runs": {
      const parsed = z.object({ first_request_id: nativeRequestIdSchema, second_request_id: nativeRequestIdSchema,
        same_exact_plan_hash: z.boolean(), same_observed_output_bytes_and_schemas: z.boolean(),
        owner_receipt_independently_verified: z.literal(false),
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
  nonce: nativeNonceSchema, payload_json: z.string().min(2).max(NATIVE_COMMAND_MAX_PAYLOAD_BYTES),
  payload_sha256_hex: z.string().regex(/^[0-9a-f]{64}$/),
  signature_hex: z.string().regex(/^[0-9a-f]{64}$/),
});
export type SignedNativeCommand = z.infer<typeof signedNativeCommandSchema>;

const NATIVE_COMMAND_URL = "http://admission.internal/v1/site-architect/command";
const NATIVE_COMMAND_TIMEOUT_MS = 60_000;
const KEY = /^(?!0{64}$)[0-9a-f]{64}$/;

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
  if (!nativeRequestIdSchema.safeParse(requestId).success || !nativeNonceSchema.safeParse(nonce).success
    || !validVerifiedSubject(subject) || !KEY.test(signingKeyHex)) {
    throw new Error("untrusted native command signing inputs");
  }
  const parsedPayload = nativePayloadSchemas[action].safeParse(payload);
  if (!parsedPayload.success || (action === "validate" && payload.mode === "owners" && payload.schedule !== undefined)) {
    throw new Error("invalid native action payload");
  }
  const payload_json = canonicalBoundedJson(parsedPayload.data, NATIVE_COMMAND_MAX_PAYLOAD_BYTES, NATIVE_COMMAND_MAX_NODES);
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
    const next_action = status === "start_outcome_unknown"
      ? "inspect_original_run_before_retry"
      : stage === "configuration" ? "inspect_private_route_and_signer"
      : stage === "identity" ? "verify_identity_and_request_id"
      : stage === "preflight" ? "check_schema_and_command_size"
      : "inspect_correlated_native_logs";
    return { schema_revision: 1, action, request_id: requestId, status, code,
      diagnostic: { stage, code, next_action } };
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
      startsNativeRun(action, payload) ? "start_outcome_unknown" : "unavailable", "private_transport");
  }
  const uncertain = startsNativeRun(action, payload) ? "start_outcome_unknown" : "unavailable";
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
  try { decoded = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(bytes)); }
  catch { return unavailable("native_reply_unattested", uncertain, "reply_decode", response.status); }
  const reply = nativeResponseSchema.safeParse(decoded);
  if (!reply.success || reply.data.request_id !== requestId || reply.data.action !== action
    || !nativeResultMatchesAction(action, reply.data, requestId, payload)) {
    return unavailable("native_reply_unattested", uncertain, "reply_contract", response.status);
  }
  logNativeCommand(action, requestId, "native_reply", reply.data.status,
    startedAt, "code" in reply.data ? reply.data.code : undefined, response.status);
  return reply.data;
}
