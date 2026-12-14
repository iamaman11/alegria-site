// Presentation only. The SEO owner has already computed SiteChangesV1.
// Do not accept changes from MCP arguments or infer a database commit.
import { z } from "zod";
import { observedRunResultSchema, type NativeResponse } from "./native.ts";

const id = z.string().min(1).max(512);
const page = z.object({
  page_node_key: id, canonical_url_path: id.startsWith("/"), parent_page_node_key: z.string().max(512),
  menu_group: z.string().max(512), hierarchy_depth: z.number().int().nonnegative(), lifecycle_state: id,
});
const link = z.object({
  key: id, source_key: id, target_key: id, role: id, status: id, required: z.boolean(),
});
// Select only the fields used for display. Other snapshot or owner fields
// (including content, evidence, and tenant data) must not enter the reply.
const state = z.object({
  tree: z.object({page_nodes: z.array(page)}),
  links: z.object({links: z.array(link)}),
});
const changes = state.extend({
  source: z.object({current: state}),
  retired_page_keys: z.array(id), orphan_page_keys: z.array(id), conflict_keys: z.array(id),
});
const artifact = z.object({
  schema: z.strictObject({id: z.literal("planning.site_changes"), revision: z.literal(1)}),
  scope: z.object({run_id: id, tenant_id: id}),
  payload: z.array(z.number().int().min(0).max(255)).nonempty().max(512 * 1024),
});
const result = z.object({dispatch_execution_key: id, outputs: z.strictObject({changes: artifact})});
const evidence = z.object({producer: id, port: z.literal("changes"), artifact_id: id, dispatch_execution_key: id});
const receipt = z.object({
  order: z.array(id).max(64), owner_results: z.record(z.string(), z.unknown()),
  produced_evidence: z.record(z.string(), z.unknown()), artifacts: z.record(z.string(), z.unknown()),
});

function display(snapshot: z.infer<typeof state>) {
  const pages = new Map(snapshot.tree.page_nodes.map(p => [p.page_node_key, {
    url_path: p.canonical_url_path, parent_key: p.parent_page_node_key,
    menu_group: p.menu_group, depth: p.hierarchy_depth, lifecycle: p.lifecycle_state,
  }]));
  const links = new Map(snapshot.links.links.map(l => [l.key, {
    from: l.source_key, to: l.target_key,
    from_path: pages.get(l.source_key)?.url_path ?? null, to_path: pages.get(l.target_key)?.url_path ?? null,
    role: l.role, status: l.status, required: l.required,
  }]));
  if (pages.size !== snapshot.tree.page_nodes.length || links.size !== snapshot.links.links.length
    || [...links.values()].some(l => !l.from_path || !l.to_path)) return null;
  return {pages, links};
}

function difference<T>(current: Map<string, T>, next: Map<string, T>) {
  return [...new Set([...current.keys(), ...next.keys()])].sort().flatMap(key => {
    const before = current.get(key) ?? null;
    const after = next.get(key) ?? null;
    return JSON.stringify(before) === JSON.stringify(after) ? [] : [{key, before, after}];
  });
}

function extract(raw: unknown, step: string, requestId: string) {
  const parsed = receipt.parse(raw);
  if (!parsed.order.includes(step) || new Set(parsed.order).size !== parsed.order.length) return null;
  const owner = result.parse(parsed.owner_results[step]);
  const output = owner.outputs.changes;
  if (output.scope.run_id !== requestId) return null;
  const matches = Object.entries(parsed.produced_evidence).filter(([, value]) => {
    const entry = evidence.safeParse(value);
    return entry.success && entry.data.producer === step;
  });
  const match = matches[0];
  if (!match || matches.length !== 1) return null;
  const [key, proof] = match;
  const record = evidence.parse(proof);
  const stored = artifact.parse(parsed.artifacts[key]);
  if (record.artifact_id !== key || record.dispatch_execution_key !== owner.dispatch_execution_key
    || stored.scope.run_id !== requestId || stored.scope.tenant_id !== output.scope.tenant_id
    || stored.payload.length !== output.payload.length
    || stored.payload.some((byte, i) => byte !== output.payload[i])) return null;
  const bytes = Uint8Array.from(output.payload);
  const plan = changes.parse(JSON.parse(new TextDecoder("utf-8", {fatal:true}).decode(bytes)));
  const current = display(plan.source.current);
  const next = display(plan);
  if (!current || !next) return null;
  return {
    pages: difference(current.pages, next.pages), links: difference(current.links, next.links),
    retired_page_keys: plan.retired_page_keys, orphan_page_keys: plan.orphan_page_keys,
    conflict_keys: plan.conflict_keys,
  };
}

export function previewRun(reply: NativeResponse, step: string): NativeResponse {
  if (reply.action !== "get_run" || reply.status !== "observed") return reply;
  const refused: NativeResponse = {
    schema_revision: 1, action: "get_run", request_id: reply.request_id, status: "unavailable",
    code: "native_reply_unattested", diagnostic: {
      stage: "site_plan_preview", code: "missing_or_inconsistent_changes",
      next_action: "inspect_original_run_and_changes_step",
    },
  };
  try {
    const run = observedRunResultSchema.parse(reply.result);
    if (run.request_id !== reply.request_id || run.run_kind !== "execution") return refused;
    const base = {view: "site_plan_preview", step, request_id: run.request_id, status: run.status,
      parent_workflow_run_id: run.parent_workflow_run_id, owner_receipt_independently_verified: false};
    if (run.status !== "completed_history_observed_owner_unverified") {
      return {...reply, result: {...base, failure_observations: run.failure_observations,
        next_action: run.status === "temporal_running" ? "observe_original_request" : "inspect_original_run"}};
    }
    if (!run.history_receipt_plan_consistency_verified) return refused;
    const diff = extract(run.receipt, step, run.request_id);
    if (!diff || new TextEncoder().encode(JSON.stringify(diff)).byteLength > 512 * 1024) return refused;
    return {...reply, result: {...base, changes: diff, history_receipt_plan_consistency_verified: true,
      next_action: "review_changes_and_verify_site_state"}};
  } catch {
    // A malformed result must never fall back to forwarding the full receipt.
    return refused;
  }
}
