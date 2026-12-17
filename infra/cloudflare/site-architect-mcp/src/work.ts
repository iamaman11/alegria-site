// Named requests are stable even if the first response is lost. A name is a
// locator, never an authorization. All actual reads use the signed native client.
import { intended } from "./product_guide.ts";
import { z } from "zod";
import type { VerifiedSubject } from "./admission.ts";
import {nativeRequestIdSchema, operationRefSchema, outputView, type NativeResponse, type NativePayload} from "./native.ts";

export const key = z.string().regex(/^[a-z0-9][a-z0-9_-]{0,63}$/);
const label = z.string().min(1).max(128).refine(s=>s.trim()===s && !/\p{Cc}/u.test(s) && new TextEncoder().encode(s).length<=128);
export const workSchema = z.strictObject({site_key:key, topic_key:key, object:label, attempt:label});
export const locator = z.union([nativeRequestIdSchema,workSchema,z.strictObject({lookup:label})]);
export type Locator = z.infer<typeof locator>;
// Position refers to one immutable overview output, never a live "latest" list.
export const resultLocator = z.union([locator,z.strictObject({
  overview:locator, number:z.number().int().min(1).max(50),
})]);
export const previous = z.strictObject({run:resultLocator, step:z.string().regex(/^[A-Za-z0-9_-]{1,64}$/).optional()});
export type Previous = z.infer<typeof previous>;
type Ref = z.infer<typeof operationRefSchema>;
type Input = Record<string,z.infer<ReturnType<typeof z.json>>>;
type Read = (id:string,args:NativePayload<"get_run">)=>Promise<NativeResponse>;

export async function identity(subject:VerifiedSubject, ref:Locator) {
  if(typeof ref==="string") return ref;
  const data = JSON.stringify("lookup" in ref
    ? ["discovery-v1",subject.issuer,subject.resource,subject.subject,ref.lookup]
    : ["work-v1",subject.issuer,subject.resource,subject.subject,
    ref.site_key,ref.topic_key,ref.object,ref.attempt]);
  const raw = new Uint8Array(await crypto.subtle.digest("SHA-256",new TextEncoder().encode(data)));
  const hex = [...raw.slice(0,16)].map(b=>b.toString(16).padStart(2,"0")).join("");
  return [hex.slice(0,8),hex.slice(8,12),"4"+hex.slice(13,16),
    ((raw[8]!&63)|128).toString(16)+hex.slice(18,20),hex.slice(20)].join("-");
}

export function workFields(ref:Locator) {
  if(typeof ref==="string" || "lookup" in ref) return {};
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
  if(page.outputs.length!==1 || page.request_id!==id || overview.result.request_id!==id ||
    item.source.request_id!==id || row.source.request_id!==id || row.source.step!==item.source.step ||
    row.source.port!==item.source.port || page.parent_workflow_run_id!==overview.result.parent_workflow_run_id ||
    row.operation.id!==item.operation.id || row.operation.revision!==item.operation.revision ||
    row.byte_length!==item.byte_length || row.schema.id!==item.schema.id || row.schema.revision!==item.schema.revision ||
    !row.json_text || !row.result_ref) return {error:refusal(id,"inconsistent_output","get_run")};
  const doc:unknown=JSON.parse(row.json_text);
  return {row,doc,selected};
}

const digest=z.string().regex(/^[a-f0-9]{64}$/);
const progress=z.object({queued_pages:z.number().int().nonnegative()}).passthrough();
const crawl=z.object({progress,stop:z.enum(["frontier_exhausted","page_limit","time_limit","byte_limit"]),inventory:z.object({pending_order:z.array(z.unknown()),skipped_links:z.json()}),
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

const overviewPage=z.object({
  request:z.object({site_key:key,topic_key:key,operation:z.string().nullish(),
    object:z.string().nullish(),since:z.number().nullish(),before:z.number().nullish()}),
  attempts:z.array(z.object({request_id:nativeRequestIdSchema,object:z.string().nullable(),
    operations:z.array(operationRefSchema),issued_at:z.string(),revoked:z.boolean(),expired:z.boolean()})).max(50),
  history_required:z.literal(true),historical_coverage_complete:z.literal(false),
  next_after:nativeRequestIdSchema.nullable(),
}).passthrough();
export function inScope(work:Locator, prior:z.infer<typeof resultLocator>) {
  const name=typeof prior==="object" && "overview" in prior ? prior.overview : prior;
  return typeof work==="string" || typeof name==="string" || "lookup" in work || "lookup" in name ||
    (work.site_key===name.site_key && work.topic_key===name.topic_key);
}

export async function resolveRun(read:Read, subject:VerifiedSubject, ref:z.infer<typeof resultLocator>, target?:Locator) {
  if(typeof ref==="string" || !("overview" in ref)) return identity(subject,ref);
  const found=await readOne(read,await identity(subject,ref.overview));
  if("error" in found || opKey(found.row.operation)!=="site.state.read@2") return;
  const result=overviewPage.safeParse(found.doc);
  if(!result.success || (target && !inScope(target,{...result.data.request,object:"lookup",attempt:"lookup"}))) return;
  return result.data.attempts[ref.number-1]?.request_id;
}

const sourceRef=z.object({source_key:z.string().min(1),snapshot_ref:z.string().min(1)});
function sourceFrom(found:Found,work:z.infer<typeof workSchema>,number:unknown) {
  const from=opKey(found.row.operation);
  if(from==="evidence.sources.read@2"){
    const selection=z.object({snapshot,expired:z.literal(false),rows:z.array(z.object({
      source:z.object({reference:sourceRef})}))}).safeParse(found.doc);
    if(!selection.success || selection.data.snapshot.scope.site_key!==work.site_key ||
      selection.data.snapshot.scope.topic_key!==work.topic_key || selection.data.snapshot.expires_at<=Date.now()/1000) return;
    const rows=selection.data.rows;
    if(number===undefined && rows.length===1) return rows[0]!.source.reference;
    if(typeof number==="number" && Number.isSafeInteger(number) && number>0) return rows[number-1]?.source.reference;
  } else if(from==="evidence.raw_source.register@1" && number===undefined){
    const result=z.object({capture:z.object({context_key:z.string(),content_hash:digest}),
      final_url:z.string(),page_id:z.number().int().safe().positive()}).safeParse(found.doc);
    if(!result.success || result.data.capture.context_key!=="topic|"+work.site_key+"|"+work.topic_key) return;
    const {final_url,page_id,capture}=result.data;
    return {source_key:final_url,snapshot_ref:"pg-page:"+page_id+":"+capture.content_hash};
  } else if(from==="evidence.authored_source.import@2" && number===undefined){
    const result=z.object({source:z.object({scope:z.object({site_key:key,topic_key:key}),
      source_key:z.string(),snapshot_key:z.string()})}).safeParse(found.doc);
    if(!result.success) return;
    const {scope,source_key,snapshot_key}=result.data.source;
    if(scope.site_key===work.site_key && scope.topic_key===work.topic_key)
      return {source_key:"authored:"+source_key,snapshot_ref:snapshot_key};
  }
}

// Do not accept caller-controlled hashes, continuation queues or file paths.
// Each downstream owner independently verifies the selected source.
export function bindPrevious(target:Ref,input:Input,found:Found,work:Locator):Input|undefined {
  const {row,doc}=found;
  const from=opKey(row.operation),to=opKey(target);
  if(from===to && from==="site.topic.list@1"){
    const page=z.object({next_after:key,site_key:key}).safeParse(doc);
    if(page.success && input.site_key===page.data.site_key && Object.keys(input).every(k=>k==="limit" || k==="site_key"))
      return {...input,after:page.data.next_after};
    return;
  }
  if(from===to && from==="site.project.list@1"){
    const page=z.object({next_after:key}).safeParse(doc);
    if(page.success && Object.keys(input).every(k=>k==="limit")) return {...input,after:page.data.next_after};
    return;
  }
  if(from===to && from==="site.state.read@2"){
    const page=overviewPage.safeParse(doc);
    const limit=z.strictObject({limit:z.number().int()}).safeParse(input.page);
    if(!page.success || !limit.success || !page.data.next_after) return;
    const q=page.data.request;
    if(Object.keys(input).some(k=>k!=="page" && input[k]!==q[k as keyof typeof q])) return;
    return {...q as Input,page:{...limit.data,after:page.data.next_after}};
  }
  if(typeof work!=="string" && "lookup" in work) return;
  if(to==="evidence.sources.read@1" && typeof work!=="string"){
    const args=z.strictObject({scope:z.strictObject({site_key:z.literal(work.site_key),topic_key:z.literal(work.topic_key)}),
      number:z.number().int().positive().optional(),limit:z.number().int().positive()}).safeParse(input);
    if(!args.success) return;
    const {scope,number,limit}=args.data;
    if(from===to && number===undefined){
      const page=z.object({kind:z.literal("sections"),source:z.object({reference:sourceRef}),next_offset:z.number().int().positive()}).safeParse(doc);
      if(page.success) return {scope,selection:{kind:"list_sections",snapshot:page.data.source.reference,offset:page.data.next_offset,limit}};
      return;
    }
    const source=sourceFrom(found,work,number);
    if(source) return {scope,selection:{kind:"list_sections",snapshot:source,offset:0,limit}};
    return;
  }
  if(to==="evidence.sources.read@2" && from!==to && typeof work!=="string"){
    const source=sourceFrom(found,work,undefined);
    if(source && Object.keys(input).length===1 && input.window) return {...input,...source};
    return;
  }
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

export const filters=z.strictObject({title:label.optional(),domain:label.optional(),
  status:z.string().regex(/^[a-z_]{1,64}$/).optional()});
export async function summary(found:Found, read:Read, filter:z.infer<typeof filters>={}):Promise<NativeResponse> {
  const {selected,row,doc}=found;
  const id=opKey(row.operation);
  if((filter.status && id!=="site.state.read@2") || ((filter.domain || filter.title) && id!=="site.project.list@1"))
    return refusal(selected.request_id,"wrong_summary_filter","get_run");
  let detail:Record<string,unknown>={source:row.source,result:doc};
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
    const result=overviewPage.safeParse(doc);
    if(!result.success) return refusal(selected.request_id,"invalid_overview","get_run");
    const {attempts,request,next_after,...rest}=result.data;
    const observed=[];
    // Limit History fan-out even for large advanced pages. Keep the original
    // positions when a status filter is applied and disclose missing History.
    for(const [index,{request_id,...attempt}] of attempts.entries()){
      const reply=index<10?await read(request_id,{view:"diagnostics"}):null;
      const status=!reply?"unchecked":reply.status==="observed" && typeof reply.result.status==="string"
        ?reply.result.status:"unknown";
      observed.push({...attempt,number:index+1,status,effect:"unverified"});
    }
    detail={...rest,site:request.site_key,topic:request.topic_key,more:!!next_after,
      attempts:observed.filter(a=>!filter.status || a.status===filter.status),
      unavailable:observed.filter(a=>["unknown","unchecked"].includes(a.status)).map(a=>a.number),
      history_reads:Math.min(10,attempts.length),next_action:"select_by_overview_and_number_before_any_retry"};
  } else if(id==="knowledge.verified.search@2" || id==="evidence.sources.read@2" || id==="knowledge.research_questions.query@2"){
    const data=z.object({expired:z.boolean(),snapshot,rows:z.array(z.unknown()),next_offset:z.number().nullish(),
      review:z.object({examples:z.array(z.unknown()).optional(),stale_count:z.number(),edition:z.json(),
        conflicts:z.record(z.string(),z.json()),coverage:z.json().nullish()}).nullish()}).safeParse(doc);
    if(!data.success) return refusal(selected.request_id,"invalid_window","get_run");
    const {snapshot:s,expired,review,rows,next_offset}=data.data;
    const stale=expired || s.expires_at<=Date.now()/1000;
    const {pairs,...stats}=review?.conflicts ?? {};
    detail={site:s.scope.site_key,topic:s.scope.topic_key,total:s.count,expires_at:s.expires_at,expired:stale,
      more:!!(review?review.conflicts.next_offset:next_offset),sample:stale?[]:(review?.examples ?? rows.slice(0,5)),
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
  const scope=typeof work==="string" || "lookup" in work ?undefined:{site_key:work.site_key,topic_key:work.topic_key};
  if(operation==="site.project.list@1" || operation==="site.topic.list@1") return {limit:20,...input};
  if(typeof work!=="string" && "lookup" in work) return;
  if(operation==="site.state.read@2"){
    if(!scope || "site_key" in input || "topic_key" in input) return;
    return {...scope,page:{limit:10},...input};
  }
  if(operation==="evidence.sources.read@1" && scope && !("scope" in input)) return {scope,limit:3,...input};
  if(operation==="web.site.crawl@2") return {crawl:input};
  if(operation==="web.public_page.fetch@1" || operation==="web.public_pdf.fetch@1") return input;
  if(!scope) return;
  if(!["knowledge.verified.search@2","knowledge.research_questions.query@2","evidence.sources.read@2"].includes(operation)){
    const target=intended(ref.id);
    // For the remaining E/K owners the trusted adapter only fills scope.
    // Keep every authored decision, revision, permission and edition explicit.
    if(target?.ref===operation && target.action.stage===2 && target.operation.effect!=="P"
        && operation!=="evidence.raw_source.register@1") return input;
    return;
  }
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

export function example(ref:Ref) {
  const operation=opKey(ref);
  const request_id={site_key:"shop",topic_key:"delivery",object:"rates",attempt:"morning"};
  const edition={market:"ch",language:"de"};
  const seed={source_url:"https://shop.example/",allowed_hosts:["shop.example"],
    max_response_bytes:262144,max_redirects:2,timeout_seconds:10};
  const command=(input:Input)=>({request_id,operation:ref,short:true,input});
  switch(operation){
    case "site.project.list@1": return {...command({}),request_id:{lookup:"my-projects"}};
    case "site.topic.list@1": return {...command({site_key:"shop"}),request_id:{lookup:"shop-topics"}};
    case "site.state.read@2": return command({operation:"web.site.crawl"});
    case "web.site.crawl@2": return command({seed,max_pages:10,max_depth:2,max_total_bytes:1048576,max_total_seconds:60});
    case "web.public_page.fetch@1": return command(seed);
    case "web.public_pdf.fetch@1": return command({...seed,source_url:"https://shop.example/rates.pdf"});
    case "evidence.authored_source.import@2": return command({edition,request:{kind:"text",material:{
      origin:"author_statement",origin_reference:"Delivery policy",observed_at_utc_seconds:1797465600,
      permission:"internal_research",text:"Delivery within three days."}}});
    case "evidence.sources.read@2": case "knowledge.research_questions.query@2": return command({edition});
    case "knowledge.verified.search@2": return command({edition,review:{schema_key:"rates",schema_revision:1}});
  }
}
