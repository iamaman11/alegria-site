// Named requests are stable even if the first response is lost. A name is a
// locator, never an authorization. All actual reads use the signed native client.
import { z } from "zod";
import type { VerifiedSubject } from "./admission.ts";
import {nativeRequestIdSchema, operationRefSchema, outputView, type NativeResponse, type NativePayload} from "./native.ts";

export const key = z.string().regex(/^[a-z0-9][a-z0-9_-]{0,63}$/);
const label = z.string().min(1).max(128).refine(s=>s.trim()===s && !/\p{Cc}/u.test(s) && new TextEncoder().encode(s).length<=128);
export const workSchema = z.strictObject({site_key:key, topic_key:key, object:label, attempt:label});
export const locator = z.union([nativeRequestIdSchema,workSchema]);
export type Locator = z.infer<typeof locator>;
export const previous = z.strictObject({run:locator, step:z.string().regex(/^[A-Za-z0-9_-]{1,64}$/).optional()});
export type Previous = z.infer<typeof previous>;
type Ref = z.infer<typeof operationRefSchema>;
type Input = Record<string,z.infer<ReturnType<typeof z.json>>>;
type Read = (id:string,args:NativePayload<"get_run">)=>Promise<NativeResponse>;

export async function identity(subject:VerifiedSubject, ref:Locator) {
  if(typeof ref==="string") return ref;
  const data = JSON.stringify(["work-v1",subject.issuer,subject.resource,subject.subject,
    ref.site_key,ref.topic_key,ref.object,ref.attempt]);
  const raw = new Uint8Array(await crypto.subtle.digest("SHA-256",new TextEncoder().encode(data)));
  const hex = [...raw.slice(0,16)].map(b=>b.toString(16).padStart(2,"0")).join("");
  return [hex.slice(0,8),hex.slice(8,12),"4"+hex.slice(13,16),
    ((raw[8]!&63)|128).toString(16)+hex.slice(18,20),hex.slice(20)].join("-");
}

export function workFields(ref:Locator) {
  if(typeof ref==="string") return {};
  const {site_key,topic_key,object}=ref;
  return {work:{site_key,topic_key,object}};
}

export function refusal(request_id:string,code:string,action:"get_run"|"execute"="execute"):NativeResponse {
  return {schema_revision:1,action,request_id,status:"invalid",code:"invalid_payload",
    diagnostic:{stage:"work_selection",code,next_action:"inspect_authorized_result_and_choose_one_compatible_step"}};
}

export async function readOne(read:Read,id:string,step?:string) {
  const overview=await read(id,{view:"outputs"});
  if(overview.status!=="observed" || overview.result.view!=="outputs") return {error:overview};
  const items=outputView.parse(overview.result).outputs.filter(x=>!step || x.source.step===step);
  if(items.length!==1) return {error:refusal(id,"select_single_output","get_run")};
  const item=items[0]!;
  const selected=await read(id,{output:{step:item.source.step,port:item.source.port}});
  if(selected.status!=="observed" || selected.result.view!=="outputs") return {error:selected};
  const page=outputView.parse(selected.result);
  const row=page.outputs[0]!;
  if(page.parent_workflow_run_id!==overview.result.parent_workflow_run_id ||
    row.operation.id!==item.operation.id || row.operation.revision!==item.operation.revision ||
    row.byte_length!==item.byte_length || row.schema.id!==item.schema.id || row.schema.revision!==item.schema.revision ||
    !row.json_text || !row.result_ref) return {error:refusal(id,"inconsistent_output","get_run")};
  const doc:unknown=JSON.parse(row.json_text);
  return {row,doc,selected};
}

const digest=z.string().regex(/^[a-f0-9]{64}$/);
const progress=z.object({queued_pages:z.number().int().nonnegative()});
const crawl=z.object({progress,stop:z.string(),inventory:z.object({pending_order:z.array(z.unknown()),skipped_links:z.json()}),
  pages:z.array(z.unknown()),non_pages:z.array(z.unknown())});
const capture=z.object({source_url:z.string().min(1),content_hash:digest});
const snapshot=z.object({scope:z.object({tenant_id:z.string(),site_key:key,topic_key:key}),
  snapshot_id:z.string().uuid(),count:z.number().int().nonnegative().safe(),sha256:digest,
  expires_at:z.number().int().positive().safe()});
const knowledge=z.object({expired:z.literal(false),snapshot,review:z.object({
  snapshot,edition:z.json(),schema_key:key,schema_revision:z.number().int().safe().positive(),
  conflicts:z.object({next_offset:z.number().int().positive().nullable()})}).nullish(),
  next_offset:z.number().int().positive().safe().nullish()});
const opKey=(r:Ref)=>r.id+"@"+r.revision;
type Found = Extract<Awaited<ReturnType<typeof readOne>>,{row:unknown}>;

// Do not accept caller-controlled hashes, continuation queues or file paths.
// Each downstream owner independently verifies the selected source.
export function bindPrevious(target:Ref,input:Input,found:Found,work:Locator):Input|undefined {
  const {row,doc}=found;
  const from=opKey(row.operation),to=opKey(target);
  if(from==="web.site.crawl@2" && to===from) {
    const data=crawl.safeParse(doc);
    if(!data.success || !data.data.progress.queued_pages || data.data.stop==="frontier_exhausted" ||
      data.data.inventory.pending_order.length!==data.data.progress.queued_pages ||
      Object.hasOwn(input,"resume_from") || !input.crawl) return;
    return {...input,resume_from:row.result_ref!};
  }
  if(["web.public_pdf.fetch@1","web.public_page.fetch@1"].includes(from) && to==="evidence.raw_source.register@1"){
    const data=capture.safeParse(doc);
    if(!data.success || typeof work==="string" || Object.keys(input).length) return;
    return {context_key:"topic|"+work.site_key+"|"+work.topic_key,
      capture_dispatch_key:row.result_ref!.dispatch_key,...data.data};
  }
  if(from===to && ["knowledge.verified.search@2","knowledge.research_questions.query@2","evidence.sources.read@2"].includes(from)){
    const data=knowledge.safeParse(doc);
    if(!data.success || data.data.snapshot.expires_at<=Date.now()/1000) return;
    const {snapshot:s,review,next_offset}=data.data;
    const w=z.object({scope:z.object({site_key:key,topic_key:key,tenant_id:z.string().optional()})}).passthrough().safeParse(input.window);
    if(!w.success || w.data.scope.site_key!==s.scope.site_key || w.data.scope.topic_key!==s.scope.topic_key ||
       w.data.snapshot!=null || (w.data.offset!=null && w.data.offset!==0) ||
       (w.data.scope.tenant_id && w.data.scope.tenant_id!==s.scope.tenant_id)) return;
    if(review) {
      const current=z.object({schema_key:key,schema_revision:z.number().int(),pair_offset:z.literal(0).optional()}).passthrough().safeParse(input.review);
      if(!current.success || !review.conflicts.next_offset || current.data.schema_key!==review.schema_key ||
        current.data.schema_revision!==review.schema_revision || JSON.stringify(s)!==JSON.stringify(review.snapshot)) return;
      return {...input,window:{...input.window as Input,snapshot:s,offset:0},
        review:{...input.review as Input,pair_offset:review.conflicts.next_offset}};
    }
    if(!next_offset || next_offset>=s.count || input.review!=null) return;
    return {...input,window:{...input.window as Input,snapshot:s,offset:next_offset}};
  }
  return;
}

export function summary(found:Found):NativeResponse {
  const {selected,row,doc}=found;
  const id=opKey(row.operation);
  let detail:Record<string,unknown>={detail:"use_exact_output",source:row.source};
  if(id==="web.site.crawl@2"){
    const r=crawl.safeParse(doc);
    if(!r.success) return refusal(selected.request_id,"invalid_crawl","get_run");
    const {progress,stop,pages,non_pages,inventory}=r.data;
    detail={progress,stop,pages:pages.length,non_pages:non_pages.length,skipped:inventory.skipped_links,
      remaining:inventory.pending_order.length,scope:"admitted_frontier_only",
      next_action:inventory.pending_order.length?"resume_with_new_authorized_budget":"inspect_skips"};
  } else if(id==="site.state.read@2" || id==="site.project.list@1") {
    const r=z.record(z.string(),z.json()).parse(doc);
    const {request:_,...observed}=r;
    detail={...observed,next_action:id==="site.state.read@2"?"check_attempt_history_before_retry":"select_project"};
  } else if(id==="knowledge.verified.search@2" || id==="evidence.sources.read@2" || id==="knowledge.research_questions.query@2"){
    const data=z.object({expired:z.boolean(),snapshot,rows:z.array(z.unknown()),next_offset:z.number().nullish(),
      review:z.object({examples:z.array(z.unknown()).optional(),stale_count:z.number(),edition:z.json(),
        conflicts:z.record(z.string(),z.json()),coverage:z.json().nullish()}).nullish()}).safeParse(doc);
    if(!data.success) return refusal(selected.request_id,"invalid_window","get_run");
    const {snapshot:s,expired,review,rows,next_offset}=data.data;
    const stale=expired || s.expires_at<=Date.now()/1000;
    const {pairs,...stats}=review?.conflicts ?? {};
    detail={site:s.scope.site_key,topic:s.scope.topic_key,total:s.count,expires_at:s.expires_at,expired:stale,
      more:!!(review?.conflicts.next_offset ?? next_offset),sample:stale?[]:(review?.examples ?? rows.slice(0,5)),
      ...(review && !stale?{edition:review.edition,stale_count:review.stale_count,comparison:stats,
        coverage:review.coverage,examples_of_pairs:Array.isArray(pairs)?pairs.slice(0,5):[]}:{}),
      next_action:stale?"restart_expired_selection":"inspect_evidence_or_continue"};
  }
  const compact={view:"summary",operation:row.operation,owner_verified:false,cost:"not_measured",...detail};
  if(new TextEncoder().encode(JSON.stringify(compact)).length>32768)
    return {...selected,result:{view:"summary",operation:row.operation,owner_verified:false,
      detail:"summary_too_large_read_exact_output",source:row.source,bytes:row.byte_length}};
  return {...selected,result:compact};
}

// Short forms only supply paging mechanics. An author must still choose
// edition, policy, budget and which observation to trust.
export function shortInput(ref:Ref,input:Input,work:Locator):Input|undefined {
  const operation=opKey(ref);
  const scope=typeof work==="string"?undefined:{site_key:work.site_key,topic_key:work.topic_key};
  if(operation==="site.project.list@1") return {limit:20,...input};
  if(operation==="site.state.read@2"){
    if(!scope || "site_key" in input || "topic_key" in input) return;
    return {...scope,page:{limit:10},...input};
  }
  if(operation==="web.site.crawl@2") return {crawl:input};
  if(operation==="web.public_page.fetch@1" || operation==="web.public_pdf.fetch@1") return input;
  if(!scope || !["knowledge.verified.search@2","knowledge.research_questions.query@2","evidence.sources.read@2"].includes(operation)) return;
  if("window" in input) return;
  const {edition,limit,review,...rest}=input;
  const window={scope,...(edition?{edition}:{}),limit:limit??5,offset:0};
  if(operation==="knowledge.verified.search@2"){
    if(review!==undefined){
      if(!review || typeof review!=="object" || Array.isArray(review) || "pair_offset" in review || !edition || limit!==undefined) return;
      return {include_history:false,...rest,review:{...review,pair_offset:0},window:{...window,limit:1}};
    }
    return {window,include_history:false,...rest};
  }
  if(review!==undefined) return;
  return operation==="knowledge.research_questions.query@2"
    ? {window,open_only:true,include_history:false,...rest} : {window,...rest};
}
