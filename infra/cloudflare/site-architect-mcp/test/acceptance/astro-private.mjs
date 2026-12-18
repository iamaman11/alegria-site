// Signed Worker, two MCP sessions, a new site, no delivery or external reads.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { readFile } from "node:fs/promises";
import { connect } from "./mcp.mjs";
import { executeSite } from "./execute-site.mjs";
import { design, page } from "./design-fixture.mjs";

const { tenant_id, native } = JSON.parse(await readFile(process.argv[2], "utf8"));
const count = Number(process.argv[3] ?? 3);
assert(Number.isInteger(count) && count >= 2 && count <= 513);
const client = await connect(native);
const editor = client.session(), reader = client.session();
const scope = { tenant_id, site_key: "private-" + randomUUID() };
const run = executeSite.bind(null, editor, reader);
const selection = { scope, plan_revision: 1, design_revision: 1, overrides: [] };
const pages = Array.from({ length: count }, (_, i) => page("model-" + String(i).padStart(4, "0")));
try {
  await editor.open();
  await reader.open();
  console.log("SITE", scope.site_key);
  await run("site.project.create", 1, { ...scope, settings: { title: "Guides", purpose: "Maintain appliances",
    audience: "Owners", visitor_tasks: ["Find a manual"], locales: ["en"], markets: ["GB"] } });
  await run("site.topic.commit", 2, { ...scope, topic_key: "products", expected_revision: 0,
    title: "Products", purpose: "Catalogue" });
  if (count <= 100) {
    await run("planning.site_plan.commit", 2, { ...scope, expected_revision: 0, reason: "Guides",
      plan: { pages, assignments: [], exceptions: [] } });
  } else {
    const upload = { ...scope, expected_revision: 0, upload_id: randomUUID(), part_count: Math.ceil(count / 200) };
    const send = action => run("planning.site_plan.upload", 1, { ...upload, action });
    const checksums = [];
    for (let index = 0; index < upload.part_count; ++index) {
      const result = await send({ kind: "part", index, pages: pages.slice(index * 200, index * 200 + 200), assignments: [] });
      checksums.push(result.checksum);
    }
    await send({ kind: "commit", reason: "Guides", checksums, exceptions: [], experiment: null });
  }
  await run("design.site_spec.commit", 2, { scope, plan_revision: 1, expected_revision: 0, reason: "First design",
    design, set: [], remove: [] });
  await run("publishing.snapshot.read", 1, selection, "publishing.snapshot.missing_revision");
  const inventory = [];
  let snapshot;
  for (let offset = 0; offset < count; offset += 25) {
    const result = await run("planning.site_inventory.read", 2, { ...scope, offset, limit: 25, snapshot });
    snapshot = result.snapshot;
    inventory.push(...result.items);
    const items = result.items.map(({ key, page_node_key }) => ({
      change: { page: { ...scope, page_key: page_node_key }, expected_revision_id: null, reason: "New guide",
        content: { title: "Guide to " + key, meta_description: "Manual " + key,
          blocks: [{ key: "intro", body: { kind: "text", runs: [{ kind: "text", text: "Connect power." }] }, evidence: [] }] } },
      context: { locale: "en", manual: true, brief: "Set up appliance", required_answers: ["Power?"],
        unique_fields: ["model"], constraints: ["No offers"], template_exceptions: [], original: null },
    }));
    const saved = await run("cms.content.commit", 2, { ...scope, batch_id: "manual-" + offset, items });
    assert.ok(saved.items.every(row => row.outcome === "saved"));
  }
  assert.equal(inventory.length, count);
  const pin = await run("publishing.snapshot.read", 1, selection);
  assert.equal(pin.pages, count);
  assert.equal(pin.parts, Math.ceil(count / 512));
  console.log("PIN", JSON.stringify(pin));
  await run("publishing.astro.build", 1, { ...pin, parts_sha256: "0".repeat(64) }, "publishing.identity_mismatch");
  const { doc, reference } = await run("publishing.astro.build", 1, pin, undefined, false, true);
  assert.deepEqual(doc.snapshot, pin);
  assert.ok(doc.file_count >= count + 2);
  const target = inventory.at(-1);
  const request = { page: { scope, build_run_id: reference.run_id, dispatch_key: reference.dispatch_key,
    snapshot_hash: doc.snapshot_hash, page_key: target.page_node_key, byte_offset: 0 }, manifest_hash: doc.manifest_hash,
    viewport_width_css_px: 390, viewport_height_css_px: 844, observe_browser: process.argv.includes("--browser") };
  console.log("PREVIEW", JSON.stringify(request));
  await run("publishing.preview.read", 2, { ...request, manifest_hash: "0".repeat(64) }, "publishing.identity_mismatch");
  for (const width of [390, 1440]) {
    const output = await executeSite(reader, editor, "publishing.preview.read", 2,
      { ...request, viewport_width_css_px: width });
    assert.equal(output.title, "Guide to " + target.key);
    assert.equal(output.description, "Manual " + target.key);
    assert.match(output.page.html_chunk, /noindex,nofollow/);
    assert.equal(output.canonical, null);
    assert.equal(output.page.request.page_key, target.page_node_key);
    if (request.observe_browser) {
      assert.equal(output.browser.content_hash, output.page.content_hash);
      assert.equal(output.browser.request.viewport_width_css_px, width);
    } else assert.equal(output.browser, null);
  }
  console.log("PRIVATE_ASTRO=PASS", count, doc.file_count, doc.manifest_hash);
} finally {
  await client.close();
}
