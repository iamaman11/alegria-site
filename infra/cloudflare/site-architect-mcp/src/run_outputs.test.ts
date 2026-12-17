import test from "node:test";
import assert from "node:assert/strict";
import { invokeNativeCommand, nativePayloadSchemas } from "./native.ts";

const request_id = "3aa527ad-3d9b-44eb-94aa-9b817b34ba1f";
const output = {step:"one_step", port:"output"};
const source = {kind:"saved", request_id, ...output};
const json_text = '{"name":"Дом","id":9007199254740993}';
const row = {source, operation:{id:"site.state.read",revision:1},
  schema:{id:"site.state",revision:1}, byte_length:new TextEncoder().encode(json_text).length};
const read = (selection: Record<string, unknown>, outputs: unknown[], extra = {}) => invokeNativeCommand(
  {fetch: async () => Response.json({
    schema_revision:1, action:"get_run", request_id, status:"observed",
    result:{view:"outputs", request_id, parent_workflow_run_id:"run", status:"completed_history_observed_owner_unverified",
      history_receipt_plan_consistency_verified:true, owner_receipt_independently_verified:false,
      outputs, ...extra}
  })},
  {issuer:"https://auth.example.org", subject:"verified-human-123", resource:"https://mcp.example.org/mcp"},
  "ab".repeat(32), "get_run", request_id, selection);

test("get_run selects one output without rounding owner IDs or leaking other ports", async () => {
  const full = {...row, json_text};
  const reply = await read({output}, [full]);
  assert.equal(reply.status,"observed");
  if (reply.status === "observed") assert.deepEqual(reply.result.outputs,[full]);
  assert.equal((await read({view:"outputs"},[row])).status,"observed");
  for (const bad of [[row], [full,full], [{...full,byte_length:json_text.length}],
    [{...full,source:{...source,port:"other"}}], [{...full,source:{...source,request_id:crypto.randomUUID()}}],
    [{...full,json_text:"[]",byte_length:2}]]) {
    assert.equal((await read({output},bad)).status,"unavailable");
  }
  for (const bad of [[row,row], [full], []]) {
    assert.equal((await read({view:"outputs"},bad)).status,"unavailable");
  }
  for (const extra of [{history_receipt_plan_consistency_verified:false},
    {owner_receipt_independently_verified:true},{status:"temporal_running"},{receipt:{}}]) {
    assert.equal((await read({view:"outputs"},[row],extra)).status,"unavailable");
  }
});

test("get_run selectors cannot mix outputs, diagnostics, archives or schedules", () => {
  for (const extra of [{view:"outputs"},{view:"diagnostics"},{target:"schedule"},
    {archive_page:{step:"one_step",offset:0,limit:10}}]) {
    assert.equal(nativePayloadSchemas.get_run.safeParse({output,...extra}).success,false);
  }
  assert.equal(nativePayloadSchemas.get_run.safeParse({output:{...output,tenant:"other"}}).success,false);
});

test("selected output carries the exact continuation locator only on detail reads", async () => {
  const result_ref = {dispatch_key: "a".repeat(64), result_content_hash: "b".repeat(64)};
  const full = {...row, json_text, result_ref};
  const reply = await read({output}, [full]);
  assert.equal(reply.status, "observed");
  if (reply.status === "observed") assert.deepEqual(reply.result.outputs, [full]);
  assert.equal((await read({view:"outputs"}, [{...row,result_ref}])).status, "unavailable");
  assert.equal((await read({output}, [{...full,result_ref:{...result_ref,dispatch_key:"bad"}}])).status, "unavailable");
});
