import assert from "node:assert/strict";

// The sparse fixture has exactly one comparable pair, at opposite ends.
// The observer gets the execution ID, never the examples returned by MCP.
export function checkSparseReview(brief, count, oracle, expectedPair) {
  assert.equal(oracle.snapshots, 1);
  assert.equal(oracle.rows, count);
  assert.equal(oracle.missing, 0);
  assert.equal(oracle.extra, 0);
  assert.equal(oracle.different, 0);
  assert.equal(oracle.pairs.length, 1);
  assert.equal(oracle.pairs[0].members, 2);
  assert.equal(brief.total, count);
  assert.equal(brief.expired, false);
  assert.equal(brief.more, false);
  assert.equal(brief.comparison.comparison_complete, true);
  assert.equal(brief.comparison.compared, 1);
  assert.equal(brief.sample.length, 5);
  assert.equal(brief.examples_of_pairs.length, 1);
  const keys = ({left_claim_key, right_claim_key}) => [left_claim_key, right_claim_key].sort();
  const actual = keys(brief.examples_of_pairs[0]);
  assert.deepEqual(actual, keys(oracle.pairs[0]));
  assert.deepEqual(actual, [oracle.first_key, oracle.last_key].sort());
  if (expectedPair) assert.deepEqual(actual, [...expectedPair].sort());
  return {count, pair_count: 1, examples: brief.sample.length, matched_rows: oracle.rows,
    first_last_pair: true};
}

// A missing row and an expired reference must belong to the same selection.
// The oversized independent control may use a separate topic of this site.
export function boundaryScope(input, site, tenant, oversized = false) {
  const {scope, snapshot} = input.window;
  assert.equal(scope.tenant_id, tenant);
  assert.equal(scope.site_key, site.site_key);
  assert.ok(scope.topic_key);
  if (oversized) {
    assert.ok(snapshot == null, "oversized control must open a new selection");
  } else {
    assert.equal(scope.topic_key, site.topic_key);
    assert.deepEqual(snapshot.scope, scope);
  }
  return {site_key: scope.site_key, topic_key: scope.topic_key};
}
