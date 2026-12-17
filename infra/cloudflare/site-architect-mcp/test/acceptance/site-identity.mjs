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

async function execute(id, revision, input, failure, allowSuccess = false) {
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
    if (failure && (!allowSuccess || result.status === "temporal_failed")) {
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

  const key = { ...site, topic_key: "repairs" };
  const draft = { ...key, expected_revision: 0, title: "Repairs", purpose: "Repair guides" };
  await execute("site.topic.commit", 2, { ...draft, site_key: "missing-" + randomUUID() },
    "knowledge.schema.admission_denied");
  const created = await execute("site.topic.commit", 2, draft);
  assert.equal(created.tenant_id, tenant_id);
  assert.equal(created.previous_revision, 0);
  assert.deepEqual(created.topic, { site_key: site.site_key, topic_key: key.topic_key,
    title: draft.title, purpose: draft.purpose, revision: 1 });
  const rename = { ...key, expected_revision: 1, title: "Appliance repairs" };
  const renamed = await execute("site.topic.commit", 2, rename);
  assert.equal(renamed.previous_revision, 1);
  assert.deepEqual(renamed.topic, { ...created.topic, title: rename.title, revision: 2 });
  await execute("site.topic.commit", 2, rename, conflict);
  const legacy = { ...renamed.topic, revision: 3, title: "Maintenance" };
  await execute("site.topic.commit", 1, { tenant_id, expected_revision: 2, topic: legacy });
  const changed = await execute("site.topic.commit", 2, {
    ...key, expected_revision: 3, purpose: "Troubleshooting",
  });
  assert.deepEqual(changed.topic, { ...legacy, purpose: "Troubleshooting", revision: 4 });
  for (const topic of [created.topic, renamed.topic, legacy, changed.topic]) {
    const saved = await execute("site.topic.list", 1, { ...key, revision: topic.revision, limit: 1 });
    assert.deepEqual(saved.topics, [topic]);
  }
  const current = await execute("site.topic.list", 1, { ...key, limit: 1 });
  assert.deepEqual(current.topics, [changed.topic]);

  // A v1 writer and a v2 writer starting at the same revision cannot both win.
  const full = { ...changed.topic, revision: 5, title: "Full replacement" };
  const partial = { ...key, expected_revision: 4, title: "Partial edit" };
  const [v1, v2] = await Promise.all([
    execute("site.topic.commit", 1, { tenant_id, expected_revision: 4, topic: full }, conflict, true),
    execute("site.topic.commit", 2, partial, conflict, true),
  ]);
  assert.equal([v1, v2].filter(Boolean).length, 1);
  const winner = v1 ? full : { ...full, title: partial.title };
  assert.deepEqual((v1 ?? v2).topic, winner);
  const latest = await execute("site.topic.list", 1, { ...key, limit: 1 });
  assert.deepEqual(latest.topics, [winner]);
  console.log("SITE_TOPIC_REVISIONS_MCP=PASS");
} finally {
  await client.close();
}
