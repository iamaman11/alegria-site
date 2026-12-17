// Run with the unmodified --list-pure-operations export and one
// --get-pure-operation reply per reference (JSON Lines). No Start or network.
import assert from "node:assert/strict";
import { z } from "zod";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { NATIVE_COMMAND_MAX_PAYLOAD_BYTES, operationDetail } from "../src/native.ts";
import { canonicalBoundedJson } from "../src/admission.ts";
import { browse, inspect } from "../src/operation_views.ts";
import { executeWork } from "../src/work_contracts.ts";
import { prepareExecution } from "../src/work.ts";
import { exactSection, inputs, tenant } from "./stage-two-inputs.mjs";

const work = {site_key:"shop",topic_key:"delivery",object:"rates",attempt:"fixture"};
const subject = {subject:"mcp-fixture",issuer:"https://issuer.example",resource:"https://mcp.example/mcp"};
const validateOne = process.env.MCP_VALIDATE_ONE;
const shortCases = [];
const ownerCases = [];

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
    assert.equal(brief.permission,"not_evaluated");
    assert.equal(brief.cost,"not_estimated");
    assert.equal(brief.route,observed.route);
    assert.equal(brief.start_mode,observed.start_mode);
    for (const {port, full_input} of brief.fields) assert.deepEqual(full_input,{view:"inputs",port});
    if(brief.short_example){
      const {operation,input,request_id}=brief.short_example;
      assert.deepEqual(operation,observed.operation);
      const prepared = await prepareExecution(async () => { throw Error("unexpected read"); }, subject,
        executeWork.parse({request_id,operation,input,short:true}), 1797465600);
      assert.equal(prepared.kind,"ready",key);
    }
    const fixture = inputs.get(key);
    assert.ok(fixture, key);
    const operation = observed.operation;
    const ownerInput = {};
    for (const [port, descriptor] of Object.entries(result.owner_schema.inputs)) {
      assert.equal(descriptor.format, "json_schema2020_12");
      const portInput = brief.input_shape === "port_objects" ? fixture.input[port] : fixture.input;
      ownerInput[port] = canonicalBoundedJson(portInput, NATIVE_COMMAND_MAX_PAYLOAD_BYTES);
      const shape = z.fromJSONSchema(descriptor.json_schema).safeParse(portInput);
      assert.ok(shape.success, `${key}: ${shape.error?.message}`);
    }
    ownerCases.push({operation,inputs:ownerInput});
    let validation = "exported_owner_schema";
    if (validateOne) {
      const checked = JSON.parse(execFileSync(validateOne, ["--validate-pure-one"], {
        input: JSON.stringify({operation,input:fixture.input}), encoding:"utf8",
      }));
      assert.equal(checked.validation_level,"installed_contract_and_dag_structure_only",key);
      assert.equal(checked.step_count,1,key);
      assert.equal(checked.owner_dto_validated,false,key);
      assert.equal(checked.execution_started,false,key);
      validation = "exported_owner_schema_and_native_structure";
    }
    if (fixture.scopePath) {
      const short = fixture.shortInput ?? structuredClone(fixture.input);
      if (!fixture.shortInput) {
        const field = fixture.scopePath.at(-1);
        if (field === "scope") {
          const parent = fixture.scopePath.slice(0,-1).reduce((object,name) => object[name], short);
          delete parent.scope;
        } else {
          delete short.tenant_id;
        }
      }
      const prepared = await prepareExecution(async () => { throw Error("unexpected read"); }, subject,
        executeWork.parse({request_id:work,operation,input:short,short:true}), 1797465600);
      assert.equal(prepared.kind,"ready", key);
      assert.deepEqual(prepared.payload.operation, operation);
      shortCases.push({command:prepared.payload, expected:fixture.input});
    } else {
      assert.equal(brief.short_form,"full_input",key);
      const prepared = await prepareExecution(async () => { throw Error("unexpected read"); }, subject,
        executeWork.parse({request_id:work,operation,input:fixture.input}),1797465600);
      assert.equal(prepared.kind,"ready",key);
      assert.deepEqual(prepared.payload.input,fixture.input);
    }
    const inputView=call({view:"inputs"}).result;
    const outputs=call({view:"outputs"}).result;
    assert.ok(inputView && outputs && call({view:"failure"}).result);
    assert.deepEqual(outputs,call({view:"outputs"}).result);
    assert.equal(call({view:"inputs",port:"missing_port"}).status,"invalid");
    const links=result.structural_port_compatibility;
    const count=x=>Object.values(x).flat().length;
    // #237 lists twenty changes. K09 was extended separately in #238.
    const in237=design.mode==="revise" && action!=="K09";
    reports.push({action,key,in237,start:observed.start_mode,example:brief.reviewed.example,
      producer_ports:count(links.producers_by_input),consumer_ports:count(links.consumers_by_output),
      outcome:brief.reviewed.outcome,readback:brief.reviewed.readback, form:brief.short_form, validation,
      brief_bytes:bytes(brief),full_bytes:bytes(result)});
  }
}
assert.equal(reports.length,36);
assert.equal(reports.filter(x=>x.in237).length,20);
assert.equal(new Set(reports.map(x=>x.key)).size,36);
assert.equal(details.size,36);
assert.equal(inputs.size,36);
assert.equal(shortCases.length,24);
// @1 remains a supported exact-quotation path outside the 36 reviewed revisions.
const quoteOperation = {id:"evidence.sources.read",revision:1};
const quote = await prepareExecution(async () => { throw Error("unexpected read"); }, subject,
  executeWork.parse({request_id:work,operation:quoteOperation,input:{selection:exactSection.selection},short:true}),
  1797465600);
assert.equal(quote.kind,"ready");
const {tenant_id: _tenant, ...quoteScope} = exactSection.scope;
assert.deepEqual(quote.payload.input, {scope:quoteScope,selection:exactSection.selection});
shortCases.push({command:quote.payload,expected:exactSection});
let quotePort = "input";
if (validateOne) {
  const detail = operationDetail.parse(JSON.parse(execFileSync(validateOne,["--get-pure-operation"], {
    input:JSON.stringify(quoteOperation),encoding:"utf8",
  })));
  assert.equal(detail.operation.owner_schema_build_id,sha);
  assert.deepEqual(detail.operation.contract.reference,quoteOperation);
  const inputPorts = Object.entries(detail.owner_schema.inputs);
  assert.equal(inputPorts.length,1);
  const [[port, descriptor]] = inputPorts;
  assert.equal(descriptor.format,"json_schema2020_12");
  assert.ok(z.fromJSONSchema(descriptor.json_schema).safeParse(exactSection).success);
  quotePort = port;
}
const compatibilityCases = [{operation:quoteOperation,
  inputs:{[quotePort]:canonicalBoundedJson(exactSection,NATIVE_COMMAND_MAX_PAYLOAD_BYTES)}}];
const metrics=[];
const phrases = new Map([
  ["site.project.list@1", ["найти сайт", "find site"]],
  ["web.site.crawl@2", ["продолжить обход", "resume crawl", "обойти сайт", "crawl site"]],
  ["evidence.authored_source.import@2", ["импортировать источник", "import source"]],
  ["knowledge.verified.search@2", ["проверить факты", "check facts"]],
  ["evidence.sources.read@2", ["найти источники", "find sources"]],
]);
for (const [expected, terms] of phrases) for (const query of terms) {
  const before=performance.now();
  const result=browse(reply,{query}).result;
  const {id,revision}=result.operations[0].operation;
  assert.equal(id+"@"+revision,expected);
  assert.equal(result.target,expected);
  assert.equal(result.target_route_ready,true);
  metrics.push({query,id,revision,bytes:bytes(result),projection_ms:performance.now()-before});
}
console.log(JSON.stringify({sha,tenant,coverage:validateOne ? "catalog_views_schemas_and_native_structure" : "catalog_views_and_schemas",
  tasks:tasks.length,actions:actions.size,raw_bytes:bytes(reply.result),guide_bytes:bytes(guide("tasks")),
  metrics,reports,shortCases,ownerCases,compatibilityCases},null,2));
