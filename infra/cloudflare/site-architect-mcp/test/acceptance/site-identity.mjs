// Run only against the isolated signed native listener and disposable web fixture.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { readFile } from "node:fs/promises";
import { setTimeout as delay } from "node:timers/promises";
import { connect } from "./mcp.mjs";

const { tenant_id, native } = JSON.parse(await readFile(process.argv[2], "utf8"));
const client = await connect(native);
const origin = client.session();
const reopened = client.session();
const site = { tenant_id, site_key: "guides-" + randomUUID() };
const settings = {
  title: "Guides", purpose: "Maintain appliances", audience: "Home owners",
  visitor_tasks: ["Find a repair guide"], locales: ["en", "fr"], markets: ["GB", "FR"],
};

async function execute(id, revision, input, failure) {
  const operation = { id, revision };
  const request_id = randomUUID();
  const start = await origin.call("execute", { request_id, operation, input,
    ...(id === "site.state.read" ? {short:true} : {}) });
  assert.equal(start.status, "accepted", JSON.stringify(start.diagnostic));
  const deadline = performance.now() + 120000;
  while (performance.now() < deadline) {
    const reply = await reopened.call("get_run", { request_id, view: "diagnostics" }, "poll");
    if (reply.diagnostic?.code === "history_unavailable" || reply.result?.status === "temporal_running") {
      await delay(500);
      continue;
    }
    assert.equal(reply.status, "observed", JSON.stringify(reply.diagnostic));
    const { result } = reply;
    if (failure) {
      assert.equal(result.status, "temporal_failed");
      assert.equal(result.receipt_present, false);
      assert.equal(result.failure_observations[0].diagnostic.code, failure);
      return;
    }
    assert.equal(result.status, "completed_history_observed_owner_unverified");
    const output = await reopened.call("get_run", { request_id, output: { step: "one_step", port: "output" } });
    assert.equal(output.status, "observed");
    assert.equal(output.result.history_receipt_plan_consistency_verified, true);
    const [row] = output.result.outputs;
    assert.deepEqual(row.operation, operation);
    const doc = JSON.parse(row.json_text);
    if (id === "site.state.read") {
      const summary = await reopened.call("get_run", { request_id, summary: true });
      assert.equal(summary.status, "observed");
      assert.deepEqual(summary.result.settings, doc.project.settings);
      assert.equal(summary.result.history_reads, 0);
    }
    return doc;
  }
  assert.fail("History deadline exceeded for " + request_id);
}

try {
  await origin.open();
  await reopened.open();
  const first = await execute("site.project.create", 1, { ...site, settings });
  assert.deepEqual(first, { ...site, revision: 1, settings });
  const patch = { ...site, expected_revision: 1, markets: ["CA"], purpose: "Repair appliances" };
  const updated = await execute("site.project.commit", 2, patch);
  assert.deepEqual(updated, { ...site, revision: 2, settings: {
    ...settings, markets: patch.markets, purpose: patch.purpose,
  } });
  assert.deepEqual(await execute("site.project.create", 1, { ...site, settings }), first);
  const conflict = "knowledge.schema.revision_conflict";
  await execute("site.project.create", 1, { ...site, settings: updated.settings }, conflict);
  await execute("site.project.commit", 2, patch, conflict);
  const overview = await execute("site.state.read", 2, {site_key:site.site_key});
  assert.deepEqual(overview.project, updated);
  assert.equal(overview.topic_revision, null);
  const page = await execute("site.project.list", 1, { ...site, revision: 1, limit: 1 });
  assert.equal(page.sites.length, 1);
  assert.equal(page.sites[0].site_key, site.site_key);
  assert.equal(page.sites[0].purpose, settings.purpose);
  console.log("SITE_IDENTITY_MCP=PASS");
} finally {
  await client.close();
}
