import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { setTimeout as delay } from "node:timers/promises";

export async function executeSite(origin, reopened, id, revision, input, failure, allowSuccess = false, withReference = false) {
  const operation = { id, revision };
  const request_id = randomUUID();
  const start = await origin.call("execute", { request_id, operation, input,
    ...(id === "site.state.read" ? {short:true} : {}) });
  assert.equal(start.status, "accepted", JSON.stringify({ id, diagnostic: start.diagnostic }));
  const deadline = performance.now() + 120000;
  while (performance.now() < deadline) {
    const reply = await reopened.call("get_run", { request_id, view: "diagnostics" }, "poll");
    if (reply.diagnostic?.code === "history_unavailable" || reply.result?.status === "temporal_running") {
      await delay(500);
      continue;
    }
    assert.equal(reply.status, "observed", JSON.stringify(reply.diagnostic));
    const { result } = reply;
    if (failure && (!allowSuccess || result.status === "temporal_failed")) {
      assert.equal(result.status, "temporal_failed");
      assert.equal(result.receipt_present, false);
      assert.equal(result.failure_observations[0].diagnostic.code, failure);
      return;
    }
    assert.equal(result.status, "completed_history_observed_owner_unverified",
      JSON.stringify({ id, request_id, failures: result.failure_observations }));
    const output = await reopened.call("get_run", { request_id, output: { step: "one_step", port: "output" } });
    assert.equal(output.status, "observed");
    assert.equal(output.result.history_receipt_plan_consistency_verified, true);
    const [row] = output.result.outputs;
    assert.deepEqual(row.operation, operation);
    if (revision === 2 && id.startsWith("planning.")) {
      const repeated = await reopened.call("execute", { request_id, operation, input });
      assert.equal(repeated.status, "start_outcome_unknown");
      const observed = await origin.call("get_run", { request_id, output: { step: "one_step", port: "output" } });
      assert.equal(observed.result.history_receipt_plan_consistency_verified, true);
      assert.equal(observed.result.outputs[0].json_text, row.json_text);
    }
    const doc = JSON.parse(row.json_text);
    if (id === "site.state.read") {
      const summary = await reopened.call("get_run", { request_id, summary: true });
      assert.equal(summary.status, "observed");
      assert.deepEqual(summary.result.settings, doc.project.settings);
      assert.equal(summary.result.history_reads, 0);
    }
    if (withReference) {
      const confirmed = await reopened.call("get_run", { request_id });
      const reference = confirmed.result.dispatch_references.one_step;
      assert.equal(reference.run_id, request_id);
      assert.match(reference.dispatch_key, /^[a-f0-9]{64}$/);
      return { doc, reference };
    }
    return doc;
  }
  assert.fail("History deadline exceeded for " + request_id);
}
