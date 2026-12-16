// Compare only outputs read through the authenticated native listener. An
// inventory page can be filtered, paginated or older than the plan.
import { z } from "zod";
import { outputView, type NativeResponse, nativeRequestIdSchema } from "./native.ts";

const key = z.string().min(1).max(512);
const path = key.startsWith("/").refine(value => !value.startsWith("//"));
const scope = z.object({site_key:key, topic_key:key});
const inventory = z.object({
  site_key:key, observed_at:key, next_after:key.nullable().optional(),
  pages:z.array(z.object({page_key:key, url_path:path, scope, lifecycle:key})),
});
const plan = z.object({
  source:z.object({current:z.object({scope})}),
  tree:z.object({page_nodes:z.array(z.object({page_node_key:key, canonical_url_path:path}))}),
  retired_page_keys:z.array(key),
});
export const inventorySelection = z.strictObject({
  request_id:nativeRequestIdSchema, step:z.string().regex(/^[A-Za-z0-9_-]{1,64}$/),
  links:z.array(z.strictObject({from_page_key:key, to_page_key:key})).max(64).optional(),
});
export type InventoryRead = {selection:z.infer<typeof inventorySelection>, reply:NativeResponse};

function canonical(url:string) {
  return url.replace(/\/+$/, "") || "/";
}

export function compareInventory(changes:string, {selection, reply}:InventoryRead) {
  if (reply.action !== "get_run" || reply.status !== "observed" || reply.request_id !== selection.request_id)
    throw new Error("Missing inventory read");
  const run = outputView.parse(reply.result);
  const [item] = run.outputs;
  if (run.request_id !== selection.request_id || run.outputs.length !== 1 || !item
    || item.source.request_id !== run.request_id || item.source.step !== selection.step || item.source.port !== "output"
    || item.operation.id !== "planning.site_inventory.read" || item.operation.revision !== 1
    || item.schema.id !== "planning.site_inventory.page" || item.schema.revision !== 1
    || !item.json_text || item.byte_length > 512*1024 || item.byte_length !== new TextEncoder().encode(item.json_text).length)
    throw new Error("Wrong inventory output");
  const page = inventory.parse(JSON.parse(item.json_text));
  const next = plan.parse(JSON.parse(changes));
  const current = next.source.current.scope;
  const rows = new Map(page.pages.map(row => [row.page_key,row]));
  if (page.site_key !== current.site_key || rows.size !== page.pages.length
    || page.pages.some(row => row.scope.site_key !== current.site_key))
    throw new Error("Inconsistent inventory");
  const retired = new Set(next.retired_page_keys);
  const targets = new Map<string,string>();
  const sources = new Map<string,string>();
  for (const node of next.tree.page_nodes) {
    if (retired.has(node.page_node_key)) continue;
    sources.set(node.page_node_key, node.canonical_url_path);
    targets.set(canonical(node.canonical_url_path), node.page_node_key);
  }
  if (targets.size !== sources.size) throw new Error("Ambiguous plan path");
  const conflicts = page.pages.flatMap(row => {
    const planned = targets.get(canonical(row.url_path));
    if (!planned || planned === row.page_key || row.scope.topic_key === current.topic_key) return [];
    return [{url_path:row.url_path, planned_page_key:planned, occupied_by:row.page_key, topic_key:row.scope.topic_key}];
  });
  const blocked = new Set(conflicts.flatMap(c => [c.planned_page_key,c.occupied_by]));
  const links = (selection.links ?? []).map(({from_page_key:from,to_page_key:to}) => {
    const source = sources.get(from);
    const target = rows.get(to);
    if (!source || !target || target.scope.topic_key === current.topic_key || from === to)
      return {from, to, status:"unresolved"};
    if (blocked.has(from) || blocked.has(to) || ["deprecated","blocked"].includes(target.lifecycle))
      return {from, to, status:"blocked"};
    return {from, to, from_path:source, to_path:target.url_path, to_topic:target.scope.topic_key, status:"candidate"};
  });
  return {request_id:run.request_id, step:selection.step, observed_at:page.observed_at,
    coverage:"observed_page_only", has_more:!!page.next_after, conflicts, links};
}
