import assert from "node:assert/strict";
import test from "node:test";
import {bindPrevious,identity,inScope,readOne,resolveRun,shortInput,summary,workSchema} from "./work.ts";
import {nativeRequestIdSchema,type NativeResponse} from "./native.ts";

const subject={subject:"user",issuer:"issuer",resource:"worker"};
const work={site_key:"shop",topic_key:"support",object:"Delivery",attempt:"morning"};
const id=await identity(subject,work);
const op=(id:string,revision=2)=>({id,revision});
const scope={site_key:work.site_key,topic_key:work.topic_key};
const ref={dispatch_key:"b".repeat(64),result_content_hash:"c".repeat(64)};
const snapshot={scope:{...scope,tenant_id:"tenant"},snapshot_id:crypto.randomUUID(),count:10011,
  expires_at:Math.floor(Date.now()/1000)+600,sha256:"a".repeat(64)};
const edition={market:"ch",language:"de"};
const crawl=op("web.site.crawl"),search=op("knowledge.verified.search"),read=op("evidence.sources.read");
const state=op("site.state.read"),projects=op("site.project.list",1);
const attempt=crypto.randomUUID();
const observation={request:{...scope,operation:crawl.id},next_after:attempt,history_required:true,
  historical_coverage_complete:false,attempts:[attempt,crypto.randomUUID()].map(request_id=>({
    request_id,object:"Delivery",issued_at:"2026-12-17",operations:[crawl],expired:false,revoked:false}))};

function history(operation:ReturnType<typeof op>,doc:unknown,changed=false):Parameters<typeof readOne>[0] {
  return async(request_id,{output})=>{
    const json_text=JSON.stringify(doc);
    return {action:"get_run",schema_revision:1,status:"observed",request_id,result:{
      request_id,view:"outputs",parent_workflow_run_id:output && changed?"changed":"parent",
      status:"completed_history_observed_owner_unverified",history_receipt_plan_consistency_verified:true,
      owner_receipt_independently_verified:false,outputs:[{operation,schema:{id:"example",revision:1},
        byte_length:Buffer.byteLength(json_text),source:{kind:"saved",request_id,step:"one_step",port:"output"},
        ...(output?{json_text,result_ref:ref}:{})}]}};
  };
}

async function found(operation:ReturnType<typeof op>,doc:unknown) {
  const result=await readOne(history(operation,doc),id);
  if("error" in result) throw Error(JSON.stringify(result.error));
  return result;
}
const denied:Parameters<typeof readOne>[0]=async(request_id)=>({action:"get_run",schema_revision:1,
  status:"invalid",code:"invalid_payload",request_id});
function body(r:NativeResponse){assert.equal(r.status,"observed");return r.result;}

test("same work after lost response, distinct principals, scopes, attempts and read-only recovery",async()=>{
  assert.equal(nativeRequestIdSchema.parse(id),await identity({...subject},{...work}));
  assert.equal(await identity(subject,id),id);
  assert.notEqual(await identity({...subject,subject:"stranger"},work),id);
  assert.notEqual(await identity(subject,{...work,attempt:"evening"}),id);
  assert.equal(workSchema.safeParse({...work,topic_key:"other|tenant"}).success,false);
  const target={overview:work,number:1};
  assert.equal(await resolveRun(history(state,observation),subject,target),attempt);
  assert.equal(await resolveRun(history(state,observation),subject,{...target,number:3}),undefined);
  assert.equal(await resolveRun(history(state,observation),subject,target,{...work,site_key:"other"}),undefined);
  assert.equal(await resolveRun(denied,subject,target),undefined);
  assert.equal(inScope({...work,topic_key:"other"},target),false);
  assert.ok("error" in await readOne(history(state,observation,true),id));
  const result=await found(state,observation);
  const brief=body(await summary(result,denied,{status:"unknown"}));
  assert.deepEqual(brief.unavailable,[1,2]);
  assert.equal(brief.history_reads,2);
  assert.equal(brief.owner_verified,false);
  assert.ok(!JSON.stringify(brief).includes(attempt));
  assert.deepEqual(bindPrevious(state,shortInput(state,{},work)!,result,work),
    {...observation.request,page:{limit:10,after:attempt}});
  assert.equal(bindPrevious(state,shortInput(state,{object:"another"},work)!,result,work),undefined);
});

test("homonymous sites stay distinct, domain alone is not evidence",async()=>{
  const sites=["one","two"].map((site_key,i)=>({site_key,title:"Store",locales:[i?"en":"fr"],revision:1}));
  const listed=await found(projects,{sites,next_after:"two"});
  const brief=body(await summary(listed,denied,{title:"store",domain:"one.example"}));
  assert.deepEqual(brief.sites,sites);
  assert.equal(brief.domain_binding,"unavailable");
  assert.deepEqual(bindPrevious(projects,{limit:20},listed,work),{limit:20,after:"two"});
});

test("crawl reference comes only from the selected output and preserves explicit round budgets",async()=>{
  const input={seed:{source_url:"https://shop.example/"},max_total_bytes:100,max_pages:1,max_depth:2,max_total_seconds:7};
  const page={progress:{queued_pages:1,attempted_pages:1},stop:"page_limit",inventory:{
    pending_order:[1],skipped_links:2},pages:[{}],non_pages:[]};
  const result=await found(crawl,page);
  const args=shortInput(crawl,input,work)!;
  assert.deepEqual(bindPrevious(crawl,args,result,work),{crawl:input,resume_from:ref});
  assert.equal(bindPrevious(crawl,{...args,resume_from:{}},result,work),undefined);
  assert.equal(bindPrevious(crawl,args,await found(crawl,{...page,stop:"frontier_exhausted"}),work),undefined);
  assert.equal(body(await summary(result,denied)).remaining,1);
});

test("HTML and PDF captures, registration, metadata and exact quotation without copying bytes",async()=>{
  const source_url="https://shop.example/a",content_hash=snapshot.sha256;
  for(const kind of ["page","pdf"]){
    const from=await found(op("web.public_"+kind+".fetch",1),{source_url,content_hash,body_bytes:42});
    const register=op("evidence.raw_source.register",1);
    const capture=bindPrevious(register,{},from,work);
    assert.deepEqual(capture,{source_url,content_hash,context_key:"topic|shop|support",capture_dispatch_key:ref.dispatch_key});
    assert.equal(bindPrevious(register,{content_hash},from,work),undefined);
    const saved=await found(register,{capture,final_url:source_url,page_id:17});
    const reference={source_key:source_url,snapshot_ref:"pg-page:17:"+content_hash};
    const args=shortInput(read,{},work)!;
    assert.deepEqual(bindPrevious(read,args,saved,work),{...args,...reference});
    const rows=[{source:{reference}},{source:{reference:{...reference,snapshot_ref:"old"}}}];
    const page=await found(read,{snapshot,expired:false,rows});
    const sections=op(read.id,1);
    assert.equal(bindPrevious(sections,shortInput(sections,{},work)!,page,work),undefined);
    assert.deepEqual(bindPrevious(sections,shortInput(sections,{number:1},work)!,page,work),
      {scope,selection:{kind:"list_sections",snapshot:reference,limit:3,offset:0}});
  }
});

test("review continues the frozen comparison only, explicit edition, expiration and scope",async()=>{
  const policy={schema_key:"rates",schema_revision:1};
  const args=shortInput(search,{edition,review:policy},work)!;
  const report={snapshot,expired:false,rows:[],next_offset:null,review:{...policy,snapshot,edition,
    examples:[1,2,3,4,5],stale_count:2,conflicts:{comparison_complete:false,next_offset:6,pairs:[]}}};
  const result=await found(search,report);
  assert.deepEqual(bindPrevious(search,args,result,work),{include_history:false,
    window:{scope,edition,snapshot,limit:1,offset:0},review:{...policy,pair_offset:6}});
  assert.equal(bindPrevious(search,{...args,review:{...policy,pair_offset:4}},result,work),undefined);
  assert.equal(bindPrevious(search,args,await found(search,{...report,expired:true}),work),undefined);
  assert.equal(bindPrevious(search,args,await found(search,{...report,snapshot:{...snapshot,sha256:"f".repeat(64)}}),work),undefined);
  const brief=body(await summary(result,denied));
  assert.equal(brief.total,10011);
  assert.equal(brief.stale_count,2);
  assert.deepEqual(brief.sample,report.review.examples);
  assert.equal(shortInput(search,{review:policy},work),undefined);
  assert.equal(shortInput(search,{edition,review:{...policy,pair_offset:3}},work),undefined);
});
