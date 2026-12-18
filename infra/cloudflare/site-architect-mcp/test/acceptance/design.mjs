// Isolated signed MCP, real owners and a fresh site on every run.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { readFile } from "node:fs/promises";
import { connect } from "./mcp.mjs";
import { executeSite } from "./execute-site.mjs";

const { tenant_id, native } = JSON.parse(await readFile(process.argv[2], "utf8"));
const client = await connect(native);
const editor = client.session(), observer = client.session();
const scope = { tenant_id, site_key: "manuals-" + randomUUID() };
const run = executeSite.bind(null, editor, observer);
const conflict = "design.site_spec.revision_conflict";
const style = { typography: "body", padding: "small", gap: "small", radius: "none", width: "full", alignment: "start" };
const template = { body_typography: "body", header: true, navigation: true, footer: true, components: {} };
const kinds = ["heading", "text", "list", "table", "media", "cards", "faq", "quote", "chart", "call_to_action"];
const design = {
  colors: { ink: { red: 20, green: 30, blue: 40 }, paper: { red: 255, green: 255, blue: 255 } },
  fonts: { body: { kind: "system", family: "sans_serif" } },
  spacing_px: { small: 8, large: 24 }, radius_px: { none: 0 },
  typography: { body: { font: "body", size_px: 16, weight: 400, line_height_percent: 150,
    foreground: "ink", background: "paper" } },
  grid: [
    { key: "base", min_width_px: 0, columns: 1, max_content_width_px: 720, gutter: "small", gap: "small" },
    { key: "wide", min_width_px: 960, columns: 3, max_content_width_px: 1280, gutter: "large", gap: "small" },
  ],
  components: Object.fromEntries(kinds.map(kind => [kind, style])),
  templates: { standard: template, local: { ...template, components: { text: style } } },
  default_template: "standard",
};
const page = key => ({ key, locale: "en", market: "GB", topic_key: "products", kind: "article",
  intent: "informational", path: "/" + key + "/", seo_title: key, h1: key, breadcrumb: key, links: [] });
const query = { scope, plan_revision: 1, revision: 1, widths_px: [390, 1440], offset: 0, limit: 10 };
const resolve = (options, error) => run("design.site_spec.resolve", 1, { ...query, ...options }, error);
const commit = (patch, error) => run("design.site_spec.commit", 2, patch, error);

async function inspectFiles() {
  const inspect = (data, content_hash) => run("media.asset.inspect", 2, { site: scope,
    source: { content_hash, byte_length: data.length, content: { kind: "inline", bytes: [...data] } } });
  const image = await inspect(Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGNgYGAAAAAEAAH2FzhVAAAAAElFTkSuQmCC", "base64"),
    "d50492a307dcde3c0afa423c19b65bcccd8b30e77e7e79999070b780ee622c30");
  assert.equal(image.format, "png");
  assert.deepEqual(image.dimensions, { width: 1, height: 1 });
  const unknown = await inspect(Buffer.from("unknown"), "2bb428db1de5004a25689e6fa442bc080e7fbe62fcc8e33f71c63419eaaec54f");
  assert.equal(unknown.level, "unrecognized");
  assert.equal(unknown.format, "unknown");
  console.log("MEDIA_INSPECT=PASS");
}

try {
  await editor.open();
  await observer.open();
  await run("site.project.create", 1, { ...scope, settings: { title: "Guides", purpose: "Maintain appliances",
    audience: "Owners", visitor_tasks: ["Find a manual"], locales: ["en"], markets: ["GB"] } });
  console.log("SITE", scope.site_key);
  assert.equal((await run("design.site_spec.read", 1, { scope })).selected, null);
  const asset = { site: scope, asset_key: "logo" };
  assert.equal((await run("media.library.read", 1, asset)).selected, null);
  assert.deepEqual((await run("media.library.list", 1, {
    site: scope, selection: { kind: "current" }, limit: 1 })).entries, []);
  assert.deepEqual((await run("media.library.usage", 1, { ...asset, limit: 1 })).entries, []);
  console.log("INDEPENDENT_READS=PASS");
  await inspectFiles();
  assert.equal((await run("design.site_spec.validate", 2, design)).status, "consistent");
  const invalid = structuredClone(design);
  invalid.typography.body.foreground = "paper";
  assert.equal((await run("design.site_spec.validate", 2, invalid)).issue.code, "insufficient_contrast");
  await run("site.topic.commit", 2, { ...scope, topic_key: "products", expected_revision: 0,
    title: "Products", purpose: "Catalogue" });
  await run("planning.site_plan.commit", 2, { ...scope, expected_revision: 0, reason: "Guides",
    plan: { pages: ["care", "repair", "setup"].map(page), assignments: [], exceptions: [] } });
  const inventory = await run("planning.site_inventory.read", 2, { ...scope, offset: 0, limit: 10 });
  const items = inventory.items.map(({ key, page_node_key }) => ({
    change: { page: { ...scope, page_key: page_node_key }, expected_revision_id: null,
      reason: "First manual", content: { title: "Guide to " + key, meta_description: null,
        blocks: [{ key: "intro", body: { kind: "text", runs: [{ kind: "text", text: "Connect power." }] }, evidence: [] }] } },
    context: { locale: "en", manual: true, brief: "Set up appliance", required_answers: ["Power?"],
      unique_fields: ["model"], constraints: ["No offers"], template_exceptions: [], original: null },
  }));
  const saved = await run("cms.content.commit", 2, { ...scope, batch_id: "manual", items });
  assert.equal(saved.items.length, 3);
  assert.ok(saved.items.every(row => row.outcome === "saved"));
  const local = { target: { by: "page", key: "setup" }, template: "local" };
  const first = { scope, plan_revision: 1, expected_revision: 0, reason: "Select template", design, set: [local], remove: [] };
  assert.equal((await commit(first)).summary.revision, 1);
  const patch = structuredClone({ ...first, reason: "Roomier text", expected_revision: 1, set: [] });
  patch.design.components.text = { ...style, padding: "large" };
  const preview = await resolve({ preview: patch });
  assert.deepEqual(preview.pages.map(row => row.screens.map(s => s.changed)),
    [[true, true], [true, true], [false, false]]);
  assert.deepEqual(preview.pages[2].screens.map(s => s.columns), [1, 3]);
  assert.equal((await run("design.site_spec.read", 1, { scope })).latest_revision, 1);
  await commit({ ...patch, plan_revision: 2 }, conflict);
  const results = await Promise.all([0, 1].map(() => run("design.site_spec.commit", 2, patch, conflict, true)));
  assert.equal(results.filter(Boolean).length, 1);
  assert.deepEqual(results.find(Boolean).assignments, [local]);
  const fresh = client.session();
  await fresh.open();
  const read = executeSite.bind(null, fresh, observer);
  const current = await read("design.site_spec.resolve", 1, { ...query, page: "setup", revision: 2, plan_revision: null });
  assert.equal(current.plan_revision, 1);
  assert.deepEqual(current.pages[0].source, local.target);
  assert.equal(current.pages[0].template, "local");
  assert.deepEqual((await read("design.site_spec.read", 1, { scope, revision: 1 })).selected.design, design);
  assert.deepEqual((await read("design.site_spec.history", 1, { scope, limit: 5 })).entries.map(r => r.revision), [2, 1]);
  // Legacy writes cannot silently lose the page exception. Explicit removal can.
  await run("design.site_spec.commit", 1, { scope, expected_revision: 2, reason: "Legacy", design }, conflict);
  const remove = { ...patch, expected_revision: 2, remove: [local.target] };
  assert.deepEqual((await commit(remove)).assignments, []);
  assert.equal((await resolve({ revision: 3, page: "setup" })).pages[0].template, "standard");
  assert.equal((await resolve({ revision: 2, page: "setup" })).pages[0].template, "local");
  for (const { page_key, revision_id } of saved.items) {
    const history = await read("cms.content.history", 2, { page: { ...scope, page_key }, limit: 10 });
    assert.deepEqual(history.history.entries.map(r => r.revision_id), [revision_id]);
  }
  console.log("DESIGN_ASSIGNMENTS=PASS");
} finally {
  await client.close();
}
