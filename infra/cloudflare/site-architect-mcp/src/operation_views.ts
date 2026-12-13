// Read-only views of already authenticated native responses. No second catalog,
// routing decisions, input defaults or synthetic authorization.
import { z } from "zod";
import { readiness, artifact, declarationSchema, nativeRequestIdSchema, observedRunResultSchema,
  operationRefSchema, type NativeResponse } from "./native.ts";

export const discovery = z.strictObject({
  query: z.string().trim().min(1).max(128).optional(),
  owner: z.string().min(1).max(128).optional(),
  accepts: artifact.strict().optional(),
  produces: artifact.strict().optional(),
  idempotency: z.enum(["pure", "idempotent", "at_most_once"]).optional(),
  limit: z.number().int().min(1).max(50).optional(),
  after: operationRefSchema.optional(),
});
export const diagnosis = z.strictObject({
  operation: operationRefSchema.optional(),
  request_id: nativeRequestIdSchema.optional(),
}).refine(x => !(x.operation && x.request_id), "Inspect either an operation or a run");

type Ref = z.infer<typeof operationRefSchema>;
type Options = z.infer<typeof discovery>;
const compare = (a: Ref, b: Ref) => a.id === b.id ? a.revision - b.revision : a.id < b.id ? -1 : 1;
const key = (ref: Ref) => ref.id + "@" + ref.revision;
function overview(row: z.infer<typeof declarationSchema>, state: z.infer<typeof readiness>) {
  const {reference, owner, inputs, outputs, effects, idempotency} = row.contract;
  return { operation: reference, owner, inputs, outputs, effects, idempotency,
    schema_pinned: row.owner_schema_hash !== null, route: state.evidence?.route_pin ?? "not_assessed",
    start_mode: state.native_start_mode ?? "not_assessed", runtime: row.runtime_proof };
}

function matches(item: ReturnType<typeof overview>, options: Options) {
  const has = (ports: Record<string, Ref>, ref?: Ref) =>
    !ref || Object.values(ports).some(p => compare(p, ref) === 0);
  const fields = [item.operation.id, item.owner, ...item.effects,
    ...Object.values(item.inputs).map(key), ...Object.values(item.outputs).map(key)].join(" ").toLowerCase();
  return (!options.owner || item.owner === options.owner)
    && (!options.idempotency || item.idempotency === options.idempotency)
    && has(item.inputs, options.accepts) && has(item.outputs, options.produces)
    && (!options.query || options.query.toLowerCase().split(/\s+/).every(word => fields.includes(word)));
}

// Projection is deliberately downstream of nativeResultMatchesAction, which
// rejects duplicate operations, mismatched identities and missing readiness.
export function browse(reply: NativeResponse, options: Options): NativeResponse {
  if (reply.status !== "available" || reply.action !== "list_operations" || !Object.keys(options).length) return reply;
  const rows = z.array(declarationSchema).parse(reply.result.operations);
  const states = z.array(readiness).parse(reply.result.operation_readiness);
  const index = new Map(states.map(s => [key(s.operation), s]));
  const filtered = rows.map(row => overview(row, index.get(key(row.contract.reference))!))
    .filter(item => matches(item, options)).sort((a,b) => compare(a.operation, b.operation));
  const tail = filtered.filter(row => !options.after || compare(row.operation, options.after) > 0);
  const page = tail.slice(0, options.limit ?? 15);
  return {...reply, result: { view: "discovery", readiness: reply.result.readiness!,
    total: rows.length, matched: filtered.length, operations: page,
    next_after: tail.length > page.length ? page[page.length-1]!.operation : null,
    next_action: page.length ? "inspect_exact_revision_with_get_operation" : "broaden_filters_or_restart_paging" }};
}

// Keep the identity of the actual authenticated read, including failed reads.
// Never copy arbitrary provider output, document bodies or receipts here.
export function diagnose(reply: NativeResponse, elapsed: number): NativeResponse {
  if (reply.status !== "available" && reply.status !== "observed") return reply;
  const base = { view: "diagnostics", read_elapsed_ms: Math.max(0, elapsed) };
  if (reply.action === "get_run") {
    const run = observedRunResultSchema.parse(reply.result);
    const {receipt, owner_validation_report, ...progress} = run;
    const steps = Object.entries(owner_validation_report?.steps ?? {}).map(([instance, step]) =>
      ({instance, operation: step.operation, owner: step.owner, contract_hash: step.contract_hash,
        deferred_input_ports: step.deferred_input_ports}));
    const next_action = run.status === "temporal_running" ? "observe_original_request"
      : run.status === "completed_owner_validation_observed" ? "review_deferred_ports_before_execution"
      : run.status === "completed_history_observed_owner_unverified" ? "inspect_receipt_and_verify_effect"
      : run.failure_observations.length && run.execution_children_initiated === 0
        ? "inspect_failed_operation_and_input" : "reconcile_original_run_and_effects_before_retry";
    return {...reply, result: {...base, ...progress, validation_steps: steps,
      receipt_present: receipt !== null, next_action }};
  }
  if (reply.action === "get_operation") {
    const row = declarationSchema.parse(reply.result.operation);
    const state = readiness.parse(reply.result.operation_readiness);
    const item = overview(row, state);
    const missing = [
      ...(!item.schema_pinned ? ["owner_schema"] : []),
      ...(item.route !== "pinned_in_trusted_catalog" ? ["route_pin"] : []),
      ...(["unavailable", "not_assessed"].includes(item.start_mode) ? ["native_start_mode"] : []),
    ];
    return {...reply, result: {...base, ...item, contract_hash: row.contract_hash,
      owner_schema_hash: row.owner_schema_hash, missing_or_unassessed: missing,
      next_action: missing.length ? "inspect_owner_export_and_installed_catalog" : "inspect_schema_and_validate_inputs" }};
  }
  if (reply.action !== "diagnostics") return reply;
  const checks = ["catalog", "temporal_configuration", "temporal_namespace_read"];
  const unresolved = checks.filter(check => reply.result[check] !== "verified");
  return {...reply, result: {...reply.result, ...base, unresolved,
    next_action: unresolved.length ? "inspect_" + unresolved[0] : "inspect_operation_or_run" }};
}
