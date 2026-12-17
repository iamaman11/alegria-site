import assert from "node:assert/strict";
import test from "node:test";
import { boundaryScope, checkSparseReview } from "./review-checks.mjs";

const pair = {left_claim_key:"t00001", right_claim_key:"t10011"};
const expected = {snapshots:1, rows:10011, missing:0, extra:0, different:0,
  first_key:pair.left_claim_key, last_key:pair.right_claim_key, pairs:[{...pair,members:2}]};
const brief = {total:10011, expired:false, more:false, sample:[1,2,3,4,5],
  comparison:{comparison_complete:true, compared:1}, examples_of_pairs:[{...pair,members:2}]};

test("a complete sparse selection includes both boundary keys", () => {
  const checked = checkSparseReview(brief,10011,expected,["t10011","t00001"]);
  assert.equal(checked.matched_rows,10011);
  assert.equal(checked.first_last_pair,true);
});

test("matching totals and a plausible sample cannot hide a corrupt snapshot", () => {
  for (const change of [{snapshots:0},{snapshots:2},{missing:1,extra:1},{different:1},
    {pairs:[]},{pairs:[{...pair,members:3}]},{first_key:"t00002"},{last_key:"t10010"},{rows:10000}]) {
    assert.throws(() => checkSparseReview(brief,10011,{...expected,...change}),assert.AssertionError);
  }
  for (const change of [{expired:true},{more:true},{sample:[]},{examples_of_pairs:[]},
    {comparison:{comparison_complete:false, compared:1}},
    {examples_of_pairs:[{...pair,right_claim_key:"t10010"}]}]) {
    assert.throws(() => checkSparseReview({...brief,...change},10011,expected),assert.AssertionError);
  }
});

test("boundary checks use the intended fixture and refuse cross-site substitutions", () => {
  const site = {site_key:"shop",topic_key:"delivery"};
  const scope = {...site,tenant_id:"t"};
  const input = {window:{scope,snapshot:{scope}}};
  assert.deepEqual(boundaryScope(input,site,"t"),site);
  const large = {...scope,topic_key:"large"};
  assert.deepEqual(boundaryScope({window:{scope:large}},site,"t",true),
    {...site,topic_key:"large"});
  for (const wrong of [{...large,site_key:"other"},{...large,tenant_id:"elsewhere"}]) {
    assert.throws(() => boundaryScope({window:{scope:wrong}},site,"t",true));
  }
  assert.throws(() => boundaryScope({window:{scope,snapshot:{scope:large}}},site,"t"));
  assert.throws(() => boundaryScope(input,site,"t",true));
});
