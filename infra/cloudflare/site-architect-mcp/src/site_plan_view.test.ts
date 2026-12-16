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
    r => { r.outputs[0]!.operation.id = "planning.site_inventory.read"; },
    r => { r.outputs[0]!.operation.revision = 2; },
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

function sitePreview(site = "workshop", producer = "planning.site_inventory.read", sourceState = "planned", targetState = "published") {
  const author = example();
  const setText = (response:ReturnType<typeof example>, data:unknown) => {
    const item = response.result.outputs[0]!;
    item.json_text = JSON.stringify(data);
    item.byte_length = new TextEncoder().encode(item.json_text).length;
  };
  const plan = JSON.parse(author.result.outputs[0]!.json_text);
  plan.source.current.scope = {site_key:"workshop", topic_key:"desks"};
  plan.tree.page_nodes[0].lifecycle_state = sourceState;
  setText(author,plan);
  const read = example();
  const output = read.result.outputs[0]!;
  output.operation.id = producer;
  output.schema.id = "planning.site_inventory.page";
  output.source = {...output.source, port:"output", step:"inventory"};
  const scope = {site_key:site,topic_key:"ergonomics"};
  setText(read,{site_key:site, observed_at:"2026-12-01", next_after:"e", pages:[
    {scope, page_key:"c", url_path:"/new", lifecycle:"published", body:"private-content"},
    {scope, page_key:"d", url_path:"/height/", lifecycle:targetState},
    {scope, page_key:"e", url_path:"/obsolete/", lifecycle:"blocked"},
  ]});
  return previewRun(nativeResponseSchema.parse(author),"author",{
    selection:{request_id,step:"inventory",links:["c","d","e","absent"].map(to_page_key => ({
      from_page_key:"a",to_page_key,
    }))}, reply:nativeResponseSchema.parse(read),
  });
}

test("site preview flags equivalent paths in another topic and checks links on one inventory page", () => {
  const response = sitePreview();
  assert.equal(response.status,"observed");
  assert.equal(response.result.next_action,"resolve_site_path_conflicts");
  const check = response.result.site_inventory as ReturnType<typeof import("./site_inventory_view.ts").compareInventory>;
  assert.equal(check.coverage,"observed_page_only");
  assert.equal(check.has_more,true);
  assert.deepEqual(check.conflicts,[{planned_page_key:"b",occupied_by:"c",url_path:"/new",topic_key:"ergonomics"}]);
  assert.deepEqual(check.links.map((link:{status:string})=>link.status),["blocked","candidate","blocked","unresolved"]);
  assert.equal(check.links[1]!.to_path,"/height/");
  assert.doesNotMatch(JSON.stringify(response), /private-|json_text/);
});

test("site preview rejects inventory from another site or producer", () => {
  assert.equal(sitePreview("elsewhere").status,"unavailable");
  assert.equal(sitePreview("workshop","planning.site_plan.read").status,"unavailable");
});

test("site preview finds a collision and link on later inventory pages, including other markets of one topic", () => {
  const author = example();
  const set = (response:ReturnType<typeof example>, value:unknown) => {
    const item=response.result.outputs[0]!;
    item.json_text=JSON.stringify(value);
    item.byte_length=new TextEncoder().encode(item.json_text).length;
  };
  const plan=JSON.parse(author.result.outputs[0]!.json_text);
  const scope={site_key:"shop",topic_key:"desks",market:"us",locale:"en"};
  plan.source.current.scope=scope;
  set(author,plan);
  const inventory=(step:string, key:string, url_path:string, topic_key:string, more:boolean) => {
    const reply=example();
    const item=reply.result.outputs[0]!;
    item.operation.id="planning.site_inventory.read";
    item.schema.id="planning.site_inventory.page";
    item.source={...item.source,step,port:"output"};
    set(reply,{site_key:"shop",observed_at:"2026-12-01",next_after:more?key:null,
      pages:[{scope:{...scope,topic_key,market:"gb"},page_key:key,url_path,lifecycle:"planned"}]});
    return nativeResponseSchema.parse(reply);
  };
  const first=inventory("first","c","/old/","chairs",true);
  const second=inventory("second","d","/new/","desks",true);
  const third=inventory("third","e","/chair/","chairs",false);
  const selection={request_id,step:"first",additional_pages:[{request_id,step:"second"},{request_id,step:"third"}],
    links:[{from_page_key:"a",to_page_key:"e"}]};
  const check=(additional:typeof first[])=>previewRun(nativeResponseSchema.parse(author),"author",
    {selection,reply:first,additional});
  const result=check([second,third]).result!.site_inventory as ReturnType<typeof import("./site_inventory_view.ts").compareInventory>;
  assert.equal(result.coverage,"observed_pages_only");
  assert.equal(result.rows_checked,3);
  assert.equal(result.has_more,false);
  assert.equal(result.conflicts[0]?.occupied_by,"d");
  assert.equal(result.links[0]?.status,"candidate");
  assert.equal(result.links[0]?.to_market,"gb");
  assert.equal(result.links[0]?.to_lifecycle,"planned");
  const opaque = check([second,inventory("third","e","/"+"a".repeat(64)+"/","chairs",false)]);
  assert.equal((opaque.result!.site_inventory as typeof result).links[0]?.status,"blocked");
  // An old and a new inventory page can both claim the same route even
  // with strictly ascending keys. Never recommend the ambiguous target.
  assert.equal(check([second,inventory("third","e","/old","chairs",false)]).status,"unavailable");
  assert.equal(check([second]).status,"unavailable");
  assert.equal(check([third,second]).status,"unavailable");
  assert.equal(check([inventory("second","c","/bad/","chairs",true),third]).status,"unavailable");
  assert.equal(check([inventory("second","d","/new/","desks",false),third]).status,"unavailable");
});

test("cross-topic links require eligible pages at both ends", () => {
  for (const state of ["stale", "needs_rebuild", "blocked", "deprecated"]) {
    for (const response of [sitePreview(undefined,undefined,state),sitePreview(undefined,undefined,"planned",state)]) {
      const inventory = response.result!.site_inventory as ReturnType<typeof import("./site_inventory_view.ts").compareInventory>;
      assert.equal(inventory.links[1]!.status,"blocked");
    }
  }
});

test("reconciliation can also produce a site plan preview", () => {
  const reply=example();
  reply.result.outputs[0]!.operation.id="planning.site_reconcile";
  assert.equal(previewRun(nativeResponseSchema.parse(reply),"author").status,"observed");
});
