import { randomUUID } from "node:crypto";
import { readFile } from "node:fs/promises";
import { setTimeout as delay } from "node:timers/promises";
import assert from "node:assert/strict";
import { connect } from "./mcp.mjs";

const { native, tenant_id, site, similar_site } = JSON.parse(await readFile(process.argv[2], "utf8"));
const client = await connect(native);
const session = client.session();
async function create(id, body) {
  const request_id = randomUUID();
  const reply = await session.call("execute", {
    request_id, operation: { id, revision: 1 }, input: { tenant_id, expected_revision: 0, ...body },
  });
  assert.equal(reply.status, "accepted", JSON.stringify(reply.diagnostic));
  const deadline = performance.now() + 60000;
  while (performance.now() < deadline) {
    const { result } = await session.call("get_run", { request_id, view: "diagnostics" });
    if (result.status === "temporal_running") { await delay(500); continue; }
    assert.equal(result.status, "completed_history_observed_owner_unverified",
      JSON.stringify(result.failure_observations));
    return;
  }
  assert.fail("Project setup timed out");
}
try {
  await session.open();
  for (const {site_key, topic_key} of [site, similar_site]) {
    await create("site.project.commit", { project: { site_key, revision: 1,
      title: "Catalog " + site_key, purpose: "Independent product catalog", locales: ["en"] } });
    await create("site.topic.commit", { topic: { site_key, topic_key, revision: 1,
      title: "Delivery", purpose: "Check conditions and preserve citations" } });
  }
} finally {
  await client.close();
}
