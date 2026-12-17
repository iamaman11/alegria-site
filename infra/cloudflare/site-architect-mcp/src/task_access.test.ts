import { execFileSync } from "node:child_process";
import test from "node:test";
import assert from "node:assert/strict";
import {browse, discovery, inspection} from "./operation_views.ts";
import {productGuide, taskCard} from "./product_guide.ts";
import type {NativeResponse} from "./native.ts";

function search(query:string, id:string, revision:number, onlyOld=false) {
  const refs = (onlyOld ? [1] : [1,2]).map(revision=>({id,revision}));
  const reply: NativeResponse = {schema_revision:1,action:"list_operations",status:"available",
    request_id:crypto.randomUUID(),result:{
      operations:refs.map(reference=>({contract:{reference,inputs:{},outputs:{},owner:"demo",
        effects:[],idempotency:"pure"},contract_hash:"a".repeat(64),owner_schema_hash:null,runtime_proof:"not_assessed"})),
      operation_readiness:refs.map(operation=>({operation,native_start_mode:"pure",evidence:{route_pin:"pinned_in_trusted_catalog"}}))}};
  const first=browse(reply,{query,limit:1}).result!;
  assert.ok(Array.isArray(first.operations));
  assert.deepEqual((first.operations[0] as {operation:unknown}).operation,{id,revision});
  if(onlyOld) assert.equal(first.next_action,"target_revision_not_in_catalog_do_not_substitute");
  else if(!query.includes("@")) {
    const other=browse(reply,{query,limit:1,after:{id,revision}}).result!;
    assert.ok(Array.isArray(other.operations));
    assert.deepEqual((other.operations[0] as {operation:unknown}).operation,{id,revision:revision===1?2:1});
  }
}
test("task search prioritizes reviewed versions and never silently substitutes",()=>{
  for(const [id,rev,...terms] of [
    ["site.project.list",1,"find site","найти сайт"],
    ["web.site.crawl",2,"resume crawl","продолжить обход","crawl site","обойти сайт"],
    ["evidence.authored_source.import",2,"импортировать источник","import source"],
    ["knowledge.verified.search",2,"проверить факты","check facts"],
    ["evidence.sources.read",2,"найти источники","find sources"]
  ] as const) {
    for(const term of terms) search(term,id,rev);
    search(id+"@1",id,1);
    if(rev===2) search(terms[0]!,id,1,true);
  }
  assert.equal(discovery.safeParse({full:true,guide:"tasks"}).success,false);
  assert.equal(inspection.safeParse({operation:{id:"web.site.crawl",revision:2},view:"brief",port:"input"}).success,false);
});

test("navigate every task and cover the full stage two contract set once",()=>{
  const tasks=Object.keys(productGuide("tasks",new Map())!.tasks);
  assert.equal(tasks.length,22);
  const actions=new Set<string>(), refs=new Set<string>();
  for(const task of tasks) {
    const guide=productGuide(task,new Map())!;
    assert.ok(Object.keys(guide.targets).length);
    for(const [code,action] of Object.entries(guide.targets)){
      if(action.stage!==2) continue;
      actions.add(code);
      for(const ref of Object.keys(productGuide(code,new Map())!.final_operations)){
        const [id,rev]=ref.split("@");
        const card=taskCard({id:id!,revision:Number(rev)})!;
        assert.ok(card.example && card.outcome && card.authority);
        assert.equal(card.action,code);
        refs.add(ref);
      }
    }
  }
  assert.equal(actions.size,23);
  assert.equal(refs.size,36);
});

test("one matrix revision drives search ranking and the reviewed operation card", () => {
  const script = `
    import assert from "node:assert/strict";
    import { registerHooks } from "node:module";
    registerHooks({load(url, context, next) {
      const loaded = next(url, context);
      if (!url.endsWith("site_architect_action_matrix_v1.json")) return loaded;
      const matrix = JSON.parse(String(Buffer.from(loaded.source)));
      const target = Object.values(matrix.product_review.actions).find(row => row.operations["web.site.crawl@2"]);
      target.operations["web.site.crawl@3"] = target.operations["web.site.crawl@2"];
      delete target.operations["web.site.crawl@2"];
      target.input_basis.example = "Example from the changed Rust matrix";
      return {...loaded, source: JSON.stringify(matrix)};
    }});
    const {browse, inspect} = await import(${JSON.stringify(new URL("./operation_views.ts", import.meta.url).href)});
    const fingerprint = "a".repeat(64);
    const operation = {id:"web.site.crawl",revision:3};
    const artifact = {id:"crawl",revision:3};
    const descriptor = {schema_id:artifact.id,revision:artifact.revision,format:"json_schema2020_12",json_schema:{type:"object"}};
    const declaration = reference => ({contract:{reference,inputs:{input:artifact},outputs:{output:artifact},
      owner:"web",effects:["read"],idempotency:"idempotent"},contract_hash:fingerprint,
      owner_schema_hash:fingerprint,runtime_proof:"not_assessed"});
    const readiness = operation => ({operation,native_start_mode:"installed_policy",evidence:{route_pin:"pinned_in_trusted_catalog"}});
    const rows = [operation,{...operation,revision:2}];
    const reply = {schema_revision:1,action:"list_operations",status:"available",request_id:crypto.randomUUID(),
      result:{operations:rows.map(declaration),operation_readiness:rows.map(readiness)}};
    const discovery = browse(reply,{query:"resume crawl"}).result;
    assert.deepEqual(discovery.operations[0].operation,operation);
    const brief = inspect({...reply,action:"get_operation",result:{operation:declaration(operation),
      operation_readiness:readiness(operation),readiness:"declaration_only; runtime_not_attested",
      owner_schema:{fingerprint,inputs:{input:descriptor},outputs:{output:descriptor},failure:descriptor}}},{view:"brief"}).result;
    assert.equal(brief.target,"web.site.crawl@3");
    assert.equal(brief.reviewed.example,"Example from the changed Rust matrix");
  `;
  execFileSync(process.execPath, ["--experimental-strip-types", "--input-type=module", "-e", script]);
});
