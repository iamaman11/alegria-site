import { z } from "zod";
import { nativeResultData, operationKey as opKey, type NativeResponse } from "./native.ts";
import { filters, key } from "./work_contracts.ts";
import { crawl, overviewPage, summaryWindow, usesWindow } from "./work_results.ts";
import { refusal, type RunReader, type SelectedOutput } from "./work_selection.ts";

type Filter = z.infer<typeof filters>;

// A site identity view cannot supply a topic attempt or a continuation.
const siteIdentity = z.object({
  request:z.object({tenant_id:z.string(),site_key:key,topic_key:z.null()}),
  project_revision:z.number().int().positive().safe(),
  project:z.object({
    tenant_id:z.string(),site_key:key,revision:z.number().int().positive().safe(),
    settings:z.object({title:z.string(),purpose:z.string(),audience:z.string(),
      visitor_tasks:z.array(z.string()),locales:z.array(z.string()),markets:z.array(z.string())}),
  }).optional(),
  attempts:z.array(z.never()).length(0),next_after:z.null(),topic_revision:z.null(),
}).refine(({project, request, project_revision}) => !project ||
  (project.site_key === request.site_key && project.tenant_id === request.tenant_id
    && project.revision === project_revision));

// Read at most ten History entries. Missing observations are exposed to the
// projection instead of being inferred from a reservation.
export async function readSummary(found: SelectedOutput, read: RunReader, filter: Filter = {}) {
  const statuses = new Map<string, string>();
  if (opKey(found.row.operation) === "site.state.read@2" && !filter.title && !filter.domain) {
    const parsed = overviewPage.safeParse(found.doc);
    if (parsed.success) {
      for (const {request_id} of parsed.data.attempts.slice(0, 10)) {
        if (statuses.has(request_id)) continue;
        const reply = await read(request_id, {view:"diagnostics"});
        statuses.set(request_id, reply.status === "observed" && typeof reply.result.status === "string"
          ? reply.result.status : "unknown");
      }
    }
  }
  return summarize(found, filter, Date.now() / 1000, statuses);
}

export function summarize(found: SelectedOutput, filter: Filter, now: number,
  statuses: ReadonlyMap<string, string> = new Map()): NativeResponse {
  const {selected,row,doc}=found;
  const id=opKey(row.operation);
  if((filter.status && id!=="site.state.read@2") || ((filter.domain || filter.title) && id!=="site.project.list@1"))
    return refusal(selected.request_id,"wrong_summary_filter","get_run");
  const json = z.json().safeParse(doc);
  if (!json.success) return refusal(selected.request_id, "invalid_output_json", "get_run");
  let detail: Record<string, unknown> = {source: row.source, result: json.data};
  if(id==="web.site.crawl@2"){
    const r=crawl.safeParse(doc);
    if(!r.success) return refusal(selected.request_id,"invalid_crawl","get_run");
    const {progress,stop,pages,non_pages,inventory}=r.data;
    detail={progress,stop,pages:pages.length,non_pages:non_pages.length,skipped:inventory.skipped_links,
      remaining:inventory.pending_order.length,scope:"admitted_frontier_only",
      next_action:inventory.pending_order.length?"resume_with_new_authorized_budget":"inspect_skips"};
  } else if(id==="site.project.list@1"){
    const r=z.object({sites:z.array(z.object({site_key:key,title:z.string(),revision:z.number().safe(),
      locales:z.array(z.string())})),next_after:key.nullable()}).safeParse(doc);
    if(!r.success) return refusal(selected.request_id,"invalid_project_list","get_run");
    const sites=r.data.sites.filter(x=>!filter.title || x.title.toLowerCase().includes(filter.title.toLowerCase()));
    detail={sites,more:!!r.data.next_after,scope:"this_page",domain_binding:"unavailable",
      next_action:"choose_by_site_key_and_locale"};
  } else if(id==="site.state.read@2"){
    const site = siteIdentity.safeParse(doc);
    if (site.success) {
      if (filter.status) return refusal(selected.request_id,"wrong_summary_filter","get_run");
      const {request,project,project_revision} = site.data;
      detail = {site:request.site_key, project_revision, settings:project?.settings ?? null,
        scope:"site_identity",history_reads:0,more:false};
    } else {
      const result=overviewPage.safeParse(doc);
      if(!result.success) return refusal(selected.request_id,"invalid_overview","get_run");
      const {attempts,request,next_after,...rest}=result.data;
      const observed = attempts.map(({request_id, ...attempt}, index) => ({
        ...attempt, number: index + 1, status: statuses.get(request_id) ?? "unchecked", effect: "unverified",
      }));
      detail={...rest,site:request.site_key,topic:request.topic_key,more:!!next_after,
        attempts:observed.filter(a=>!filter.status || a.status===filter.status),
        unavailable:observed.filter(a=>["unknown","unchecked"].includes(a.status)).map(a=>a.number),
        history_reads:statuses.size,next_action:"select_by_overview_and_number_before_any_retry"};
    }
  } else if(usesWindow(id)){
    const data=summaryWindow.safeParse(doc);
    if(!data.success) return refusal(selected.request_id,"invalid_window","get_run");
    const {snapshot:s,expired,review,rows,next_offset}=data.data;
    const stale=expired || s.expires_at<=now;
    const {pairs,...stats}=review?.conflicts ?? {};
    detail={site:s.scope.site_key,topic:s.scope.topic_key,total:s.count,expires_at:s.expires_at,expired:stale,
      more:!stale && !!(review?review.conflicts.next_offset:next_offset),
      sample:stale?[]:(review?.examples ?? rows).slice(0,5),
      ...(review && !stale?{edition:review.edition,stale_count:review.stale_count,comparison:stats,
        ...(review.coverage === undefined ? {} : {coverage: review.coverage}), examples_of_pairs:Array.isArray(pairs)?pairs.slice(0,5):[]}:{}),
      next_action:stale?"restart_expired_selection":"inspect_evidence_or_continue"};
  }
  const result = nativeResultData.safeParse(detail);
  if (!result.success) return refusal(selected.request_id, "invalid_output_json", "get_run");
  const compact={...result.data,view:"summary",operation:row.operation,owner_verified:false,cost:"not_measured"};
  if(new TextEncoder().encode(JSON.stringify(compact)).length>32768)
    return {...selected,result:{view:"summary",operation:row.operation,owner_verified:false,
      detail:"summary_too_large_read_exact_output",source:row.source,bytes:row.byte_length}};
  return {...selected,result:compact};
}
