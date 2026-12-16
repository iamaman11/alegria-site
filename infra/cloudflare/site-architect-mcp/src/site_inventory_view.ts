// Compare only outputs read through the authenticated native listener. An
// inventory page can be filtered, paginated or older than the plan.
import { z } from "zod";
import { outputView, type NativeResponse, nativeRequestIdSchema } from "./native.ts";

const key = z.string().min(1).max(512);
const path = key.startsWith("/").refine(value => !value.startsWith("//"));
const scope = z.object({site_key:key, topic_key:key, market:key.optional(), locale:key.optional()});
const inventory = z.object({
  site_key:key, observed_at:key, next_after:key.nullable().optional(),
  pages:z.array(z.object({page_key:key, url_path:path, scope, lifecycle:key})).max(50),
});
const plan = z.object({
  source:z.object({current:z.object({scope})}),
  tree:z.object({page_nodes:z.array(z.object({page_node_key:key, canonical_url_path:path, lifecycle_state:key}))}),
  retired_page_keys:z.array(key),
});
const locator = z.strictObject({
  request_id:nativeRequestIdSchema, step:z.string().regex(/^[A-Za-z0-9_-]{1,64}$/),
});
export const inventorySelection = locator.extend({
  additional_pages:z.array(locator).max(15).optional(),
  links:z.array(z.strictObject({from_page_key:key, to_page_key:key})).max(64).optional(),
});
export type InventoryRead = {selection:z.infer<typeof inventorySelection>, reply:NativeResponse, additional?:NativeResponse[]};

// Only offer pages eligible for link planning. A candidate still needs a
// release check, especially when it belongs to another locale or market.
function eligible(state:string, url:string) {
  return ["candidate","planned","draft_ready","review_required","approved","published"].includes(state)
    && !url.split("/").some(part => /^[a-fA-F0-9]{32,}$/.test(part.trim().replace(/^sha256:/,"").replaceAll("-","")));
}

function canonical(url:string) {
  return url.replace(/\/+$/, "") || "/";
}

function readPage(selection:z.infer<typeof locator>, reply:NativeResponse) {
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
  return inventory.parse(JSON.parse(item.json_text));
}

export function compareInventory(changes:string, {selection, reply, additional=[]}:InventoryRead) {
  const next = plan.parse(JSON.parse(changes));
  const current = next.source.current.scope;
  const references = [selection, ...(selection.additional_pages ?? [])];
  const replies = [reply,...additional];
  if (references.length !== replies.length || references.length > 16)
    throw new Error("Missing inventory result");
  const pages = references.map((ref,i)=>readPage(ref,replies[i]!));
  // The result does not carry its input filters or starting cursor. Even
  // sorted, disjoint rows with a terminal cursor do not prove full coverage.
  for (const [i,page] of pages.entries()) {
    if (page.site_key !== current.site_key || (i > 0 && !pages[i-1]!.next_after)
      || (page.next_after && page.next_after !== page.pages.at(-1)?.page_key))
      throw new Error("Inconsistent inventory page");
  }
  const observed = pages.flatMap(p=>p.pages);
  if (observed.some((row,i)=>row.scope.site_key !== current.site_key
      || (i > 0 && observed[i-1]!.page_key >= row.page_key)))
    throw new Error("Inconsistent inventory rows");
  // Pagination is ordered by key, not path. Independently fetched pages
  // can disagree about who owns a route after a move or reassignment.
  if (new Set(observed.map(row => canonical(row.url_path))).size !== observed.length)
    throw new Error("Ambiguous inventory path");
  const rows = new Map(observed.map(row => [row.page_key,row]));
  const retired = new Set(next.retired_page_keys);
  const targets = new Map<string,string>();
  const sources = new Map<string,typeof next.tree.page_nodes[number]>();
  for (const node of next.tree.page_nodes) {
    if (retired.has(node.page_node_key)) continue;
    sources.set(node.page_node_key, node);
    targets.set(canonical(node.canonical_url_path), node.page_node_key);
  }
  if (targets.size !== sources.size) throw new Error("Ambiguous plan path");
  const conflicts = observed.flatMap(row => {
    const planned = targets.get(canonical(row.url_path));
    const sameScope = row.scope.topic_key === current.topic_key &&
      row.scope.market === current.market && row.scope.locale === current.locale;
    if (!planned || planned === row.page_key || sameScope) return [];
    return [{url_path:row.url_path, planned_page_key:planned, occupied_by:row.page_key, topic_key:row.scope.topic_key}];
  });
  const blocked = new Set(conflicts.flatMap(c => [c.planned_page_key,c.occupied_by]));
  const links = (selection.links ?? []).map(({from_page_key:from,to_page_key:to}) => {
    const source = sources.get(from);
    const target = rows.get(to);
    if (!source || !target || target.scope.topic_key === current.topic_key || from === to)
      return {from, to, status:"unresolved"};
    if (blocked.has(from) || blocked.has(to)
      || !eligible(source.lifecycle_state,source.canonical_url_path) || !eligible(target.lifecycle,target.url_path))
      return {from, to, status:"blocked"};
    return {from, to, from_path:source.canonical_url_path, to_path:target.url_path, to_topic:target.scope.topic_key,
      to_market:target.scope.market ?? null, to_locale:target.scope.locale ?? null, to_lifecycle:target.lifecycle, status:"candidate"};
  });
  return {request_id:selection.request_id, step:selection.step, observed_at:pages[0]!.observed_at,
    observations:pages.map(p=>({observed_at:p.observed_at,rows:p.pages.length})),
    rows_checked:rows.size,
    coverage:pages.length === 1 ? "observed_page_only" : "observed_pages_only", has_more:!!pages.at(-1)!.next_after, conflicts, links};
}
