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
