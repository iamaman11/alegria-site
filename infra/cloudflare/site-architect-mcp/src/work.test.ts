import assert from "node:assert/strict";
import test from "node:test";
import { executeWork, identity, resultLocator, workSchema, type Locator, type ResultLocator } from "./work_contracts.ts";
import { readOne, resolveRun as locateRun, selectOutput, selectAttempt, type RunReader } from "./work_selection.ts";
import { bindPrevious as bind, shortInput } from "./work_input.ts";
import { readSummary as summary } from "./work_summary.ts";
import { prepareExecution } from "./work.ts";

const bindPrevious = (...args: Parameters<typeof bind> extends [...infer Input, number] ? Input : never) =>
  bind(...args, Date.now() / 1000);
async function resolveRun(read: RunReader, user: typeof subject, ref: ResultLocator, target?: Locator) {
  const resolution = await locateRun(read, user, ref, target);
  return resolution.kind === "selected" ? resolution.id : undefined;
}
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
  assert.equal(result.kind, "selected");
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
  assert.equal((await locateRun(history(state, observation), subject, target, {...work,topic_key:"other"})).kind,"incompatible_work_scope");
  assert.equal((await readOne(history(state,observation,true),id)).kind,"inconsistent_output");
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
  assert.deepEqual(args,{crawl:input,resume_from:null});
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

test("short continuation scenarios match the full owner input and preserve the original choice", async () => {
  const resume = { ...work, attempt: "afternoon" };
  const crawlInput = { seed: { source_url: "https://shop.example/" }, max_pages: 1,
    max_depth: 2, max_total_bytes: 4096, max_total_seconds: 7 };
  const policy = { schema_key: "rates", schema_revision: 1 };
  const review = { ...policy, snapshot, edition, examples: [], stale_count: 0,
    conflicts: { comparison_complete: false, next_offset: 6, pairs: [] } };
  const samples = [
    { operation: crawl, input: crawlInput, doc: { progress: { queued_pages: 1 }, stop: "page_limit",
      inventory: { pending_order: [1], skipped_links: 2 }, pages: [{}], non_pages: [] },
    full: { crawl: crawlInput, resume_from: ref } },
    { operation: search, input: { edition, review: policy }, doc: { snapshot, expired: false, rows: [], review },
      full: { include_history: false, window: { scope, edition, snapshot, limit: 1, offset: 0 },
        review: { ...policy, pair_offset: 6 } } },
  ];
  for (const {operation,input,doc,full} of samples) {
    const started = performance.now();
    const reads: { selection: object; result_bytes: number }[] = [];
    const stored = history(operation, doc);
    const port: Parameters<typeof readOne>[0] = async (id, selection) => {
      const reply = await stored(id, selection);
      reads.push({ selection, result_bytes: Buffer.byteLength(JSON.stringify(reply.result)) });
      return reply;
    };
    const previous = {run: work};
    const id = await resolveRun(port, {...subject}, previous.run, resume);
    assert.ok(id);
    const output = await readOne(port, id);
    assert.equal(output.kind, "selected");
    const projected = shortInput(operation, input, resume);
    assert.ok(projected);
    assert.deepEqual(bindPrevious(operation, projected, output, resume), full);
    const brief = body(await summary(output, port));
    assert.equal(reads.length, 2);
    assert.deepEqual(reads.map(read => read.selection), [{view:"outputs"}, {output:{step:"one_step",port:"output"}}]);
    if (process.env.MCP_SCENARIO_REPORT) console.log(JSON.stringify({ operation,
      short: { request_id: resume, operation, input, short: true, previous }, reads,
      full, brief, required_input_fields: Object.keys(input).length,
      summary_bytes: Buffer.byteLength(JSON.stringify(brief)), elapsed_ms: performance.now() - started,
      price: "not_measured", owner_effect: "not_attempted" }));
  }
  const first = { overview: work, number: 1 };
  const frozen = history(state, observation);
  assert.equal(await resolveRun(frozen, subject, first, resume), attempt);
  const found = await readOne(history(read, { snapshot, expired: false, rows: [1, 2].map(n =>
    ({ source: { reference: { source_key: "same-title", snapshot_ref: `edition-${n}` } } })) }), id);
  assert.equal(found.kind, "selected");
  const sections = op(read.id, 1);
  const ambiguous = shortInput(sections, {}, work)!;
  assert.equal(bindPrevious(sections, ambiguous, found, work), undefined);
  const selected = bindPrevious(sections, { ...ambiguous, number: 2 }, found, work);
  assert.deepEqual(selected, {scope, selection:{kind:"list_sections",limit:3,offset:0,
    snapshot:{source_key:"same-title",snapshot_ref:"edition-2"}}});
});


test("pure selections distinguish pages and ports, and reject stale snapshot attempts", async () => {
  const first = observation.attempts[0]!;
  const laterPage = {...observation, attempts: [...observation.attempts].reverse()};
  assert.deepEqual(selectAttempt(observation, 1, work), {kind:"selected",id:first.request_id});
  assert.notDeepEqual(selectAttempt(laterPage, 1, work), selectAttempt(observation, 1, work));
  assert.deepEqual(selectAttempt({...observation,attempts:[{...first,revoked:true}]}, 1, work), {kind:"stale_attempt"});
  assert.deepEqual(selectAttempt({...observation,attempts:[{...first,expired:true}]}, 1, work), {kind:"stale_attempt"});
  assert.equal(resultLocator.safeParse({overview:work,number:0}).success,false);
  assert.equal(resultLocator.safeParse({...work,lookup:"different"}).success,false);

  const selected = await found(crawl, {});
  const extra = {...selected.row, source:{...selected.row.source, port:"other"}};
  assert.equal(selectOutput([selected.row,extra], {step:"one_step"}).kind,"select_single_output");
  assert.deepEqual(selectOutput([extra,selected.row], {step:"one_step",port:"output"}),
    {kind:"selected",row:selected.row});
  const otherStep = {...selected.row, source:{...selected.row.source,step:"verify"}};
  assert.deepEqual(selectOutput([otherStep,selected.row], {step:"verify"}), {kind:"selected",row:otherStep});
});

test("execute preparation refuses a substituted scope, changed edition, missing rights, or exhausted output", async () => {
  const now = Date.now() / 1000;
  const policy = {schema_key:"rates",schema_revision:1};
  const report = {snapshot,expired:false,review:{...policy,snapshot,edition,
    conflicts:{next_offset:6}}};
  const args = executeWork.parse({request_id:{...work,attempt:"review next"}, operation:search,
    short:true, previous:{run:work}, input:{edition,review:policy}});
  const port = history(search,report);
  const prepared = await prepareExecution(port, {...subject}, args, now);
  assert.equal(prepared.kind,"ready");
  assert.deepEqual(prepared.payload, {operation:search,installed_scope:true,
    work:{...scope,object:work.object},input:{include_history:false,
      window:{scope,edition,limit:1,offset:0,snapshot},review:{...policy,pair_offset:6}}});
  assert.equal((await prepareExecution(port,subject,{...args,input:{...args.input,
    edition:{market:"ch",language:"fr"}}},now)).kind,"refused");
  const notRead: RunReader = async () => { throw Error("must reject scope before reading"); };
  assert.equal((await prepareExecution(notRead,subject,{...args,previous:{run:{...work,site_key:"other"}}},now)).kind,"refused");
  assert.equal((await prepareExecution(denied,subject,args,now)).kind,"refused");
  assert.equal((await prepareExecution(port,subject,args,snapshot.expires_at)).kind,"refused");
  assert.equal((await prepareExecution(history(search,{...report,review:{...report.review,conflicts:{next_offset:null}}}),
    subject,args,now)).kind,"refused");
  const crawlByUuid = await prepareExecution(notRead, subject, {...args,operation:crawl,
    previous:{run:id},input:{seed:{source_url:"https://shop.example/"}}},now);
  assert.equal(crawlByUuid.kind,"refused");
  assert.equal((await locateRun(notRead,subject,id)).kind,"selected");
  assert.equal(executeWork.safeParse({...args,previous:{run:work,port:"output"}}).success,false);
});

test("handoff preserves the exact E06 citation and K12 edition with scope and review limits", async () => {
  const citation = {quote:"Delivery within three days.",source:{source_key:"terms",snapshot_ref:"revision-7",section_id:"delivery"}};
  const sourceRow = {source:{reference:citation.source}, section:{...citation, context:"Delivery policy"}};
  const sources = await found(read,{snapshot,expired:false,rows:[sourceRow],next_offset:4});
  const sourceSummary = body(await summary(sources,denied));
  assert.deepEqual(sourceSummary.sample,[sourceRow]);
  assert.equal(sourceSummary.more,true);
  const report = {snapshot,expired:false,rows:[],review:{snapshot,edition,schema_key:"rates",schema_revision:1,
    examples:[{statement:"Three days",citation}],stale_count:2,conflicts:{comparison_complete:false,next_offset:6,pairs:[]},
    coverage:{complete:false,unknown:["weekends"]}}};
  const verified = await found(search,report);
  const factSummary = body(await summary(verified,denied));
  assert.deepEqual(factSummary.edition,edition);
  assert.deepEqual([factSummary.site,factSummary.topic],[scope.site_key,scope.topic_key]);
  assert.deepEqual(factSummary.sample,report.review.examples);
  assert.deepEqual(factSummary.coverage,report.review.coverage);
  assert.equal(factSummary.expired,false);
  assert.equal(factSummary.more,true);
  assert.equal(factSummary.owner_verified,false);
  assert.equal(verified.row.json_text, JSON.stringify(report));
});

test("expired pages and reviews never advertise a usable continuation", async () => {
  const review = {snapshot,edition,schema_key:"rates",schema_revision:1,examples:["old"],
    stale_count:0,conflicts:{next_offset:6,pairs:[]}};
  for (const expired of [true,false]) {
    const frozen = expired ? snapshot : {...snapshot,expires_at:1};
    for (const operation of [read,search,op("knowledge.research_questions.query")]) {
      const output = await found(operation,{snapshot:frozen,expired,rows:["old"],next_offset:4,
        ...(operation === search ? {review:{...review,snapshot:frozen}} : {})});
      const result = body(await summary(output,denied));
      assert.equal(result.expired,true);
      assert.equal(result.more,false);
      assert.deepEqual(result.sample,[]);
      assert.equal(result.comparison,undefined);
      assert.equal(result.next_action,"restart_expired_selection");
    }
  }
});

test("a review cannot describe or continue a different selection", async () => {
  const policy={schema_key:"rates",schema_revision:1};
  const input=shortInput(search,{edition,review:policy},work)!;
  for (const mismatch of [{sha256:"f".repeat(64)}, {count:5},
    {scope:{...snapshot.scope,site_key:"other"}}]) {
    const output=await found(search,{snapshot,expired:false,rows:[],review:{
      ...policy,snapshot:{...snapshot,...mismatch},edition,examples:["foreign"],stale_count:0,
      conflicts:{comparison_complete:true,next_offset:6,pairs:[]}}});
    const result=await summary(output,denied);
    assert.equal(result.status,"invalid");
    assert.equal(result.diagnostic?.code,"invalid_window");
    assert.equal(bindPrevious(search,input,output,work),undefined);
  }
});

test("site settings need only the site key and cannot select a topic attempt", async () => {
  const request = {tenant_id:"tenant",site_key:"shop",topic_key:null};
  const settings = {title:"Shop",purpose:"Compare offers",audience:"Visitors",
    visitor_tasks:["Compare"],locales:["en"],markets:["CA"]};
  const project = {tenant_id:"tenant",site_key:"shop",revision:2,settings};
  const doc = {request,project,project_revision:2,topic_revision:null,attempts:[],next_after:null};
  assert.deepEqual(shortInput(state,{site_key:"shop"},id),{site_key:"shop"});
  assert.equal(shortInput(state,{site_key:"shop"},work),undefined);
  assert.equal(shortInput(state,{site_key:"shop",tenant_id:"other"},id),undefined);
  const output = await found(state,doc);
  const brief = body(await summary(output,denied));
  assert.deepEqual(brief.settings,settings);
  assert.equal(brief.history_reads,0);
  assert.equal(selectAttempt(doc,1).kind,"invalid_overview");
  const mismatched = await found(state,{...doc,project:{...project,site_key:"other"}});
  assert.equal((await summary(mismatched,denied)).status,"invalid");
});
