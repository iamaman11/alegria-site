import test from "node:test";
import assert from "node:assert/strict";
import { nativePayloadSchemas, recipeSourceSchema } from "./native.ts";

test("saved inputs identify a previous output without supplying authority or bytes", () => {
  const saved = {kind:"saved", request_id:"3aa527ad-3d9b-44eb-94aa-9b817b34ba1f", step:"prepare", port:"output"};
  const recipe = {steps:[{id:"load", operation:{id:"graph.projection.materialize",revision:1},inputs:{input:saved}}]};
  assert.deepEqual(nativePayloadSchemas.validate.parse(recipe),recipe);
  assert.deepEqual(nativePayloadSchemas.execute_dag.parse(recipe),recipe);
  for (const change of [{request_id:"unknown"},{step:""},{port:"/a"},{tenant:"other"},{payload:[]},
    {kind:"resolved"},{kind:"produced"},{value:{}}]) {
    assert.equal(recipeSourceSchema.safeParse({...saved,...change}).success,false);
  }
});
