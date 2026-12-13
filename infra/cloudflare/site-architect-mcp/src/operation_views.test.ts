import test from "node:test";
import assert from "node:assert/strict";
import {browse, diagnose, diagnosis, discovery} from "./operation_views.ts";
import type {NativeResponse} from "./native.ts";

const request_id = "d54eb078-c5e9-49ba-bc6e-c3a91fa778ca";
const reference = (revision: number) => ({id:"demo.create", revision});
const revisions = [20, 2, 1, 10];
const declarations = revisions.map(revision => ({
  contract: {reference:reference(revision), owner:"demo", inputs:{page:{id:"page",revision}},
    outputs:{}, effects:[],idempotency:"pure"},
  contract_hash:"c".repeat(64), owner_schema_hash:null, runtime_proof:"not_assessed",
}));
const states = revisions.map(n => ({operation:reference(n),
  native_start_mode:n === 10 ? "unavailable" : "pure"})).reverse();
const catalog = {schema_revision:1, action:"list_operations", status:"available", request_id,
  result:{operations:declarations, operation_readiness:states,
    readiness:"declarations_only; live_temporal_owner_and_history_not_assessed"}} as const;
function result(reply: NativeResponse) {
  if (reply.status !== "available") throw Error("unavailable");
  return reply.result;
}

test("discovery preserves exact revisions across pages and joins reordered readiness by identity", () => {
  assert.equal(browse(catalog,{}), catalog);
  const first = result(browse(catalog,{limit:2}));
  assert.deepEqual(first.next_after,reference(2));
  const next = result(browse(catalog,{after:reference(2),limit:2}));
  assert.equal(next.next_after,null);
  assert.ok(Array.isArray(next.operations));
  assert.equal(next.operations.length,2);
  assert.equal((next.operations[0] as {start_mode:string}).start_mode,"unavailable");
  assert.equal(result(browse(catalog,{accepts:{id:"page",revision:1}})).matched,1);
  assert.equal(result(browse(catalog,{idempotency:"at_most_once"})).matched,0);
  assert.equal(discovery.safeParse({limit:51}).success,false);
  assert.equal(discovery.safeParse({queue:"hidden"}).success,false);
  assert.equal(diagnosis.safeParse({request_id,operation:reference(1)}).success,false);
});

test("installation and operation checks cannot turn missing evidence into permission", () => {
  const installation = result(diagnose({...catalog,action:"diagnostics",result:{
    catalog:"verified",temporal_configuration:"verified",temporal_namespace_read:"timed_out",
    owner_runtime:"not_assessed",owner_history:"not_assessed",user_acceptance:"not_assessed",
  }}, 12));
  assert.deepEqual(installation.unresolved,["temporal_namespace_read"]);
  assert.equal(installation.next_action,"inspect_temporal_namespace_read");
  const check = result(diagnose({...catalog,action:"get_operation",result:{
    operation:declarations[0]!,operation_readiness:{operation:reference(20)},
  }}, 4));
  assert.deepEqual(check.missing_or_unassessed,["owner_schema","route_pin","native_start_mode"]);
  assert.equal(check.runtime,"not_assessed");
});
