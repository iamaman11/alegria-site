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
  const output = {
    scope:{run_id:request_id, tenant_id:"private-tenant"},
    schema:{id:"planning.site_changes", revision:1},
    payload:[...new TextEncoder().encode(JSON.stringify(plan))],
  };
  const receipt = {
    order:["read","author"], artifacts:{change:structuredClone(output)},
    owner_results:{read:{private:"never-return"},author:{dispatch_execution_key:"key",outputs:{changes:output}}},
    produced_evidence:{change:{producer:"author",port:"changes",artifact_id:"change",dispatch_execution_key:"key"}},
  };
  return {
    action:"get_run", schema_revision:1, status:"observed", request_id, result:{
      request_id, parent_workflow_id:"parent", parent_workflow_run_id:"run", history_event_count:8,
      validation_children_started:2, execution_children_started:2, execution_children_initiated:2,
      status:"completed_history_observed_owner_unverified", run_kind:"execution",
      owner_validation_report:null, failure_observations:[], history_receipt_plan_consistency_verified:true,
      owner_receipt_independently_verified:false, receipt,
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
  const mutations: ((receipt: ReturnType<typeof example>["result"]["receipt"]) => void)[] = [
    r => { r.order = ["other"]; },
    r => { r.produced_evidence.change.producer = "read"; },
    r => { r.produced_evidence.change.dispatch_execution_key = "wrong"; },
    r => { r.produced_evidence.change.artifact_id = "wrong"; },
    r => { r.artifacts.change.payload.pop(); },
    r => { r.artifacts.change.scope.tenant_id = "somebody-else"; },
    r => { r.owner_results.author.outputs.changes.scope.run_id = "unrelated"; },
    r => { r.owner_results.author.outputs.changes.schema.revision = 2; },
    r => { r.artifacts.change.payload = r.owner_results.author.outputs.changes.payload = [255]; },
    r => { r.artifacts.change.payload = r.owner_results.author.outputs.changes.payload = [123,125]; },
  ];
  for (const mutate of mutations) {
    const reply = example();
    mutate(reply.result.receipt);
    const response = previewRun(nativeResponseSchema.parse(reply), "author");
    assert.equal(response.status,"unavailable");
    assert.equal(response.result,undefined);
    assert.doesNotMatch(JSON.stringify(response),/private-|never-return/);
  }
  assert.equal(previewRun(nativeResponseSchema.parse(example()), "other").status, "unavailable");
});
