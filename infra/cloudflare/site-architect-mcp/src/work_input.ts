import { z } from "zod";
import { canonicalBoundedJson } from "./admission.ts";
import { nativePayloadSchemas, operationKey as opKey, type OperationRef } from "./native.ts";
import { intended } from "./product_guide.ts";
import { key, workName, type Locator, type WorkName } from "./work_contracts.ts";
import { capture, crawl, digest, knowledge, overviewPage, snapshot, usesWindow } from "./work_results.ts";
import type { SelectedOutput } from "./work_selection.ts";

const inputSchema = nativePayloadSchemas.execute.shape.input;
type Input = z.infer<typeof inputSchema>;
const explicitSectionInput = z.strictObject({
  selection: z.object({kind: z.string().min(1)}).catchall(z.json()),
});
const editionSchema = z.record(z.string(), z.json());
const windowInput = z.object({scope:z.object({site_key:key,topic_key:key,tenant_id:z.string().optional()}),
  edition:editionSchema.optional(), snapshot:z.json().nullish(), offset:z.number().int().nullish()}).catchall(z.json());
const reviewInput = z.object({schema_key:key,schema_revision:z.number().int(),pair_offset:z.literal(0).optional()}).catchall(z.json());

function checkedInput(value: unknown): Input | undefined {
  const parsed = inputSchema.safeParse(value);
  return parsed.success ? parsed.data : undefined;
}

function sameEdition(input: z.infer<typeof editionSchema> | undefined, observed: unknown): boolean {
  const edition = editionSchema.safeParse(observed);
  if (!input || !edition.success) return false;
  try {
    return canonicalBoundedJson(input, Infinity) === canonicalBoundedJson(edition.data, Infinity);
  } catch {
    return false;
  }
}

const sourceRef=z.object({source_key:z.string().min(1),snapshot_ref:z.string().min(1)});
function sourceFrom(found: SelectedOutput, work: WorkName, number: number | undefined, now: number) {
  const from=opKey(found.row.operation);
  if(from==="evidence.sources.read@2"){
    const selection=z.object({snapshot,expired:z.literal(false),rows:z.array(z.object({
      source:z.object({reference:sourceRef})}))}).safeParse(found.doc);
    if(!selection.success || selection.data.snapshot.scope.site_key!==work.site_key ||
      selection.data.snapshot.scope.topic_key!==work.topic_key || selection.data.snapshot.expires_at<=now) return;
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
export function bindPrevious(target:OperationRef,input:Input,found:SelectedOutput,work:Locator,now:number):Input|undefined {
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
    const savedQuery = inputSchema.parse(q);
    if(Object.keys(input).some(k=>k!=="page" && input[k]!==savedQuery[k])) return;
    return {...savedQuery,page:{...limit.data,after:page.data.next_after}};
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
    const source=sourceFrom(found,work,number,now);
    if(source) return {scope,selection:{kind:"list_sections",snapshot:source,offset:0,limit}};
    return;
  }
  if(to==="evidence.sources.read@2" && from!==to && typeof work!=="string"){
    const source=sourceFrom(found,work,undefined,now);
    if(source && Object.keys(input).length===1 && input.window) return {...input,...source};
    return;
  }
  if(from==="web.site.crawl@2" && to===from) {
    const data=crawl.safeParse(doc);
    if(!data.success || !data.data.progress.queued_pages || data.data.stop==="frontier_exhausted" ||
      data.data.inventory.pending_order.length!==data.data.progress.queued_pages ||
      input.resume_from != null || !input.crawl) return;
    return {...input,resume_from:row.result_ref};
  }
  if(["web.public_pdf.fetch@1","web.public_page.fetch@1"].includes(from) && to==="evidence.raw_source.register@1"){
    const data=capture.safeParse(doc);
    if(!data.success || typeof work==="string" || Object.keys(input).length) return;
    return {context_key:"topic|"+work.site_key+"|"+work.topic_key,
      capture_dispatch_key:row.result_ref.dispatch_key,...data.data};
  }
  if(from === to && usesWindow(from)){
    const data=knowledge.safeParse(doc);
    if(!data.success || data.data.snapshot.expires_at<=now) return;
    const {snapshot:s,review,next_offset}=data.data;
    const w=windowInput.safeParse(input.window);
    if(!w.success || w.data.scope.site_key!==s.scope.site_key || w.data.scope.topic_key!==s.scope.topic_key ||
       w.data.snapshot!=null || (w.data.offset!=null && w.data.offset!==0) ||
       (w.data.scope.tenant_id && w.data.scope.tenant_id!==s.scope.tenant_id)) return;
    if(review) {
      const current=reviewInput.safeParse(input.review);
      if(!current.success || !review.conflicts.next_offset || current.data.schema_key!==review.schema_key ||
        current.data.schema_revision!==review.schema_revision ||
        !sameEdition(w.data.edition, review.edition)) return;
      return checkedInput({...input, window:{...w.data,snapshot:s,offset:0},
        review:{...current.data,pair_offset:review.conflicts.next_offset}});
    }
    if(!next_offset || next_offset>=s.count || input.review!=null) return;
    return checkedInput({...input,window:{...w.data,snapshot:s,offset:next_offset}});
  }
  return;
}

// Keep the supported short forms and their discovery status in one place.
export function shortForm(ref: OperationRef) {
  const operation = opKey(ref);
  switch (operation) {
    case "site.project.list@1":
    case "site.topic.list@1": return "list";
    case "site.state.read@2": return "overview";
    case "evidence.sources.read@1": return "sections";
    case "web.site.crawl@2": return "crawl";
    case "web.public_page.fetch@1":
    case "web.public_pdf.fetch@1": return "fetch";
    case "knowledge.verified.search@2": return "search";
    case "knowledge.research_questions.query@2": return "questions";
    case "evidence.sources.read@2": return "sources";
    default: {
      const target = intended(ref.id);
      // For the remaining E/K owners the trusted adapter fills only scope.
      if (target?.ref === operation && target.action.stage === 2 && target.operation.effect !== "P"
        && operation !== "evidence.raw_source.register@1") return "installed_scope";
      return "full_input";
    }
  }
}

// The author still chooses edition, policy, budget and which observation to trust.
export function shortInput(ref: OperationRef, input: Input, work: Locator): Input | undefined {
  const form = shortForm(ref);
  if (form === "list") return {limit:20,...input};
  if (form === "overview" && typeof work === "string") {
    const site = z.strictObject({site_key:key}).safeParse(input);
    return site.success ? site.data : undefined;
  }
  if (typeof work !== "string" && "lookup" in work) return;
  // The Web owner checks the exact canonical DTO, including a null continuation on the first round.
  if (form === "crawl") return {crawl:input,resume_from:null};
  if (form === "fetch") return input;
  const name = workName(work);
  if (!name) return;
  const scope = {site_key:name.site_key,topic_key:name.topic_key};
  switch (form) {
    case "overview":
      if ("site_key" in input || "topic_key" in input) return;
      return {...scope,page:{limit:10},...input};
    case "sections": {
      if ("scope" in input) return input;
      if ("selection" in input) {
        const selected = explicitSectionInput.safeParse(input);
        return selected.success ? {scope, ...selected.data} : undefined;
      }
      return {scope,limit:3,...input};
    }
    case "installed_scope": return input;
    case "full_input": return;
    case "search":
    case "questions":
    case "sources": {
      if ("window" in input) return;
      const {edition,limit,review,...rest} = input;
      const window = {scope, ...(edition ? {edition} : {}), limit:limit ?? 5, offset:0};
      if (review !== undefined) {
        if (form !== "search" || !review || typeof review !== "object" || Array.isArray(review)
          || "pair_offset" in review || !edition || limit !== undefined) return;
        return {include_history:false,...rest,review:{...review,pair_offset:0},window:{...window,limit:1}};
      }
      if (form === "search") return {window,include_history:false,...rest};
      if (form === "questions") return {window,open_only:true,include_history:false,...rest};
      return {window,...rest};
    }
  }
}

export function shortExample(ref:OperationRef) {
  const operation=opKey(ref);
  const request_id={site_key:"shop",topic_key:"delivery",object:"rates",attempt:"morning"};
  const edition={market:"ch",language:"de"};
  const seed={source_url:"https://shop.example.org/",allowed_hosts:["shop.example.org"],
    max_response_bytes:262144,max_redirects:2,timeout_seconds:10};
  const command=(input:Input)=>({request_id,operation:ref,short:true,input});
  switch(operation){
    case "site.project.list@1": return {...command({}),request_id:{lookup:"my-projects"}};
    case "site.topic.list@1": return {...command({site_key:"shop"}),request_id:{lookup:"shop-topics"}};
    case "site.state.read@2": return command({operation:"web.site.crawl"});
    case "web.site.crawl@2": return command({seed,max_pages:10,max_depth:2,max_total_bytes:1048576,max_total_seconds:60});
    case "web.public_page.fetch@1": return command(seed);
    case "web.public_pdf.fetch@1": return command({...seed,source_url:"https://shop.example.org/rates.pdf"});
    case "evidence.authored_source.import@2": return command({edition,request:{kind:"text",material:{
      origin:"author_statement",origin_reference:"Delivery policy",observed_at_utc_seconds:1797465600,
      permission:"internal_research",text:"Delivery within three days."}}});
    case "evidence.sources.read@2": case "knowledge.research_questions.query@2": return command({edition});
    case "knowledge.verified.search@2": return command({edition,review:{schema_key:"rates",schema_revision:1}});
  }
}
