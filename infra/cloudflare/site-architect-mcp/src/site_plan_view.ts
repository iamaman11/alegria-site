// Presentation only. The SEO owner has already computed SiteChangesV1.
// Do not accept changes from MCP arguments or infer a database commit.
import { compareInventory, type InventoryRead } from "./site_inventory_view.ts";
import { z } from "zod";
import { diagnosticRun, outputView, type NativeResponse } from "./native.ts";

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

function extract(json: string) {
  const plan = changes.parse(JSON.parse(json));
  const current = display(plan.source.current);
  const next = display(plan);
  if (!current || !next) return null;
  return {
    pages: difference(current.pages, next.pages), links: difference(current.links, next.links),
    retired_page_keys: plan.retired_page_keys, orphan_page_keys: plan.orphan_page_keys,
    conflict_keys: plan.conflict_keys,
  };
}

export function previewRun(reply: NativeResponse, step: string, inventory?: InventoryRead): NativeResponse {
  if (reply.action !== "get_run" || reply.status !== "observed") return reply;
  const refused: NativeResponse = {
    schema_revision: 1, action: "get_run", request_id: reply.request_id, status: "unavailable",
    code: "native_reply_unattested", diagnostic: {
      stage: "site_plan_preview", code: "missing_or_inconsistent_changes",
      next_action: "inspect_original_run_and_changes_step",
    },
  };
  try {
    const run = reply.result.view === "diagnostics"
      ? diagnosticRun.parse(reply.result) : outputView.parse(reply.result);
    if (run.request_id !== reply.request_id) return refused;
    const base = {view: "site_plan_preview", step, request_id: run.request_id, status: run.status,
      parent_workflow_run_id: run.parent_workflow_run_id, owner_receipt_independently_verified: false};
    if (run.view === "diagnostics") {
      if (run.run_kind !== "execution" || run.receipt_present) return refused;
      return {...reply, result: {...base, failure_observations: run.failure_observations,
        next_action: run.status === "temporal_running" ? "observe_original_request" : "inspect_original_run"}};
    }
    const [item] = run.outputs;
    if (!item || run.outputs.length !== 1 || item.source.step !== step || item.source.port !== "changes"
      || !["planning.site_plan.author","planning.site_reconcile"].includes(item.operation.id)
      || item.operation.revision !== 1
      || item.source.request_id !== run.request_id || item.schema.id !== "planning.site_changes"
      || item.schema.revision !== 1 || item.json_text === undefined || item.byte_length > 512 * 1024
      || item.byte_length !== new TextEncoder().encode(item.json_text).length) return refused;
    const diff = extract(item.json_text);
    if (!diff) return refused;
    const comparison = inventory ? compareInventory(item.json_text, inventory) : undefined;
    if (new TextEncoder().encode(JSON.stringify({diff, comparison})).byteLength > 512 * 1024) return refused;
    return {...reply, result: {...base, changes: diff, history_receipt_plan_consistency_verified: true,
      ...(comparison ? {site_inventory:comparison} : {}),
      next_action: comparison?.conflicts.length ? "resolve_site_path_conflicts" : "review_changes_and_verify_site_state"}};
  } catch {
    // A malformed result must never fall back to forwarding the full receipt.
    return refused;
  }
}
