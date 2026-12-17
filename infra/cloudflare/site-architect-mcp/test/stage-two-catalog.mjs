// Run with the unmodified --list-pure-operations export and one
// --get-pure-operation reply per reference (JSON Lines). No Start or network.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { operationDetail } from "../src/native.ts";
import { browse, inspect } from "../src/operation_views.ts";
import { shortInput } from "../src/work.ts";

const [catalogPath,detailsPath,sha]=process.argv.slice(2);
assert.match(sha,/^[0-9a-f]{40}$/);
const reply={schema_revision:1,action:"list_operations",request_id:crypto.randomUUID(),
  status:"available",result:JSON.parse(readFileSync(catalogPath,"utf8"))};
const details=new Map();
for(const line of readFileSync(detailsPath,"utf8").trim().split("\n")){
  const doc=operationDetail.parse(JSON.parse(line));
  const {id,revision}=doc.operation.contract.reference;
  assert.equal(doc.operation.owner_schema_build_id,sha);
  assert.ok(!details.has(id+"@"+revision));
  details.set(id+"@"+revision,doc);
}
const bytes=x=>Buffer.byteLength(JSON.stringify(x));
const guide=guide=>browse(reply,{guide}).result;
const tasks=Object.keys(guide("tasks").tasks);
assert.equal(tasks.length,22);
const actions=new Set(tasks.flatMap(task=>Object.entries(guide(task).targets)
  .filter(([,target])=>target.stage===2).map(([action])=>action)));
assert.equal(actions.size,23);
const reports=[];
for(const action of actions){
  for(const [key,{observed,design}] of Object.entries(guide(action).final_operations)){
    const result=details.get(key);
    assert.ok(observed && result,key);
    assert.equal(observed.owner,design.owner);
    assert.equal(observed.route,"pinned_in_trusted_catalog");
    assert.equal(observed.start_mode,design.effect==="P"?"pure":"installed_policy");
    assert.equal(result.owner_schema.fingerprint,observed.owner_schema_hash);
    assert.deepEqual(result.operation.contract.reference,observed.operation);
    const call=options=>inspect({...reply,action:"get_operation",result},options);
    const brief=call({view:"brief"}).result;
    assert.equal(brief.reviewed.action,action);
    assert.ok(brief.reviewed.example && brief.reviewed.outcome && brief.reviewed.authority);
    assert.equal(brief.effect_verified,false);
    if(brief.short_example){
      const {operation,input,request_id}=brief.short_example;
      assert.deepEqual(operation,observed.operation);
      assert.ok(shortInput(operation,input,request_id));
    }
    const inputs=call({view:"inputs"}).result;
    const outputs=call({view:"outputs"}).result;
    assert.ok(inputs && outputs && call({view:"failure"}).result);
    assert.deepEqual(outputs,call({view:"outputs"}).result);
    assert.equal(call({view:"inputs",port:"missing_port"}).status,"invalid");
    const links=result.structural_port_compatibility;
    const count=x=>Object.values(x).flat().length;
    // #237 lists twenty changes. K09 was extended separately in #238.
    const in237=design.mode==="revise" && action!=="K09";
    reports.push({action,key,in237,start:observed.start_mode,example:brief.reviewed.example,
      producer_ports:count(links.producers_by_input),consumer_ports:count(links.consumers_by_output),
      outcome:brief.reviewed.outcome,readback:brief.reviewed.readback,
      brief_bytes:bytes(brief),full_bytes:bytes(result)});
  }
}
assert.equal(reports.length,36);
assert.equal(reports.filter(x=>x.in237).length,20);
assert.equal(new Set(reports.map(x=>x.key)).size,36);
assert.equal(details.size,36);
const metrics=[];
for(const query of ["найти сайт","продолжить обход","обойти сайт","проверить факты","найти источники","импортировать источник"]){
  const before=performance.now();
  const result=browse(reply,{query}).result;
  const {id,revision}=result.operations[0].operation;
  assert.equal(id+"@"+revision,result.target);
  assert.equal(result.target_route_ready,true);
  metrics.push({query,id,revision,bytes:bytes(result),projection_ms:performance.now()-before});
}
console.log(JSON.stringify({sha,coverage:"catalog_and_views_only",tasks:tasks.length,actions:actions.size,
  raw_bytes:bytes(reply.result),guide_bytes:bytes(guide("tasks")),metrics,reports},null,2));
