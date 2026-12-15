import assert from "node:assert/strict";
import test from "node:test";
import { previewRun } from "./site_plan_view.ts";
import { nativeResponseSchema } from "./native.ts";

const request_id = "f115441b-9ba9-4be4-a6dc-7e6a5586ccbf";
const page = (key: string, url: string) => ({
  page_node_key:key, canonical_url_path:url, parent_page_node_key:"",
  hierarchy_depth:1, menu_group:"pages", lifecycle_state:"planned",
});
const link = {key:"a-b", source_key:"a", target_key:"b", status:"candidate", role:"hub_child", required:true};
function state(url: string) {
  return {tree:{page_nodes:[page("a","/"),page("b",url)]}, links:{links:[link]}};
}
function example() {
  const plan = {
    ...state("/new/"), source:{current:state("/old/"), other:"private-source"},
    retired_page_keys:[], orphan_page_keys:[], conflict_keys:["overlap"],
  };
  const json_text = JSON.stringify(plan);
  const output = {
    source:{kind:"saved",request_id,step:"author",port:"changes"},
    operation:{id:"planning.site_plan.author",revision:1},
    schema:{id:"planning.site_changes", revision:1},
    json_text, byte_length:new TextEncoder().encode(json_text).length,
  };
  return {
    action:"get_run", schema_revision:1, status:"observed", request_id, result:{
      view:"outputs", request_id, parent_workflow_run_id:"run",
      status:"completed_history_observed_owner_unverified", history_receipt_plan_consistency_verified:true,
      owner_receipt_independently_verified:false, outputs:[output],
    },
  };
}

test("site plan view compares stable page and link identities without forwarding receipts", () => {
  const response = previewRun(nativeResponseSchema.parse(example()), "author");
  assert.equal(response.status,"observed");
  assert.equal(response.result.owner_receipt_independently_verified,false);
  assert.deepEqual(response.result.changes,{
    pages:[{key:"b",before:{url_path:"/old/",depth:1,parent_key:"",menu_group:"pages",lifecycle:"planned"},
      after:{url_path:"/new/",depth:1,parent_key:"",menu_group:"pages",lifecycle:"planned"}}],
    links:[{key:"a-b",before:{from:"a",to:"b",from_path:"/",to_path:"/old/",status:"candidate",role:"hub_child",required:true},
      after:{from:"a",to:"b",from_path:"/",to_path:"/new/",status:"candidate",role:"hub_child",required:true}}],
    retired_page_keys:[], orphan_page_keys:[], conflict_keys:["overlap"],
  });
  assert.doesNotMatch(JSON.stringify(response), /private-|never-return|payload|receipt_bytes/);
});

test("inconsistent plan output, step, provenance and scope all fail closed", () => {
  const mutations: ((result: ReturnType<typeof example>["result"]) => void)[] = [
    r => { r.outputs[0]!.source.request_id = crypto.randomUUID(); },
    r => { r.outputs[0]!.source.step = "read"; },
    r => { r.outputs[0]!.source.port = "wrong"; },
    r => { r.outputs[0]!.schema.revision = 2; },
    r => { r.outputs[0]!.byte_length++; },
    r => { r.outputs.push(r.outputs[0]!); },
    r => { r.history_receipt_plan_consistency_verified = false; },
    r => { r.outputs[0]!.json_text = "{}"; r.outputs[0]!.byte_length = 2; },
  ];
  for (const mutate of mutations) {
    const reply = example();
    mutate(reply.result);
    const response = previewRun(nativeResponseSchema.parse(reply), "author");
    assert.equal(response.status,"unavailable");
    assert.equal(response.result,undefined);
    assert.doesNotMatch(JSON.stringify(response),/private-|never-return/);
  }
  assert.equal(previewRun(nativeResponseSchema.parse(example()), "other").status, "unavailable");
});
