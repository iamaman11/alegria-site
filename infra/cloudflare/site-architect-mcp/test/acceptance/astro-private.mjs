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
for (const item of pages) item.h1 = item.seo_title = "Guide to " + item.key;
if (count === 3) {
  pages[2].links = [pages[0].key, pages[1].key];
  pages[2].parent = pages[0].key;
  pages[2].seo_title = "Planned title";
}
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
  let snapshot, firstItem, firstRevision;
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
    if (count === 3) {
      const byKey = key => inventory.find(row => row.key === key).page_node_key;
      const item = items.find(row => row.change.page.page_key === byKey(pages[2].key));
      item.change.content.blocks[0].body.runs.push(
        {kind: "link", text: "Read & compare", target: {kind: "page", page_key: byKey(pages[0].key)}},
        ...["page-title", "missing"].map(fragment => ({kind: "link", text: fragment,
          target: {kind: "external", url: "https://preview.invalid/model-0000/#" + fragment}})),
        {kind: "link", text: "External", target: {kind: "external", url: "https://elsewhere.invalid/"}});
    }
    const saved = await run("cms.content.commit", 2, { ...scope, batch_id: "manual-" + offset, items });
    assert.ok(saved.items.every(row => row.outcome === "saved"));
    if (!offset) {
      firstItem = items[0];
      firstRevision = saved.items.find(row => row.page_key === firstItem.change.page.page_key).revision_id;
    }
  }
  assert.equal(inventory.length, count);
  const pin = await run("publishing.snapshot.read", 1, selection);
  assert.equal(pin.pages, count);
  assert.equal(pin.parts, Math.ceil(count / 512));
  console.log("PIN", JSON.stringify(pin));
  await run("publishing.astro.build", 1, { ...pin, parts_sha256: "0".repeat(64) }, "publishing.identity_mismatch");
  const interrupt = process.argv.includes("--interrupt");
  if (interrupt) {
    assert.equal(count, 513);
    await run("publishing.astro.build", 1, pin, "publishing.invalid_input");
    const second = await run("publishing.snapshot.read", 1, selection);
    assert.notEqual(second.snapshot_key, pin.snapshot_key);
    assert.equal(second.parts_sha256, pin.parts_sha256);
    // This must still reach the interrupted batch. Partial checkpoints
    // are not transferable, even with byte-identical input.
    await run("publishing.astro.build", 1, second, "publishing.invalid_input");
  }
  const { doc, reference } = await run("publishing.astro.build", 1, pin, undefined, false, true);
  assert.deepEqual(doc.snapshot, pin);
  assert.ok(doc.file_count >= count + 2);
  assert.deepEqual(doc.progress, interrupt ? {rendered: 257, reused: 0, resumed: 256}
    : {rendered: count, reused: 0, resumed: 0});
  if (interrupt) {
    const replay = await run("publishing.astro.build", 1, pin);
    assert.equal(replay.manifest_hash, doc.manifest_hash);
    assert.deepEqual(replay.progress, {rendered: 0, reused: 513, resumed: 0});
    console.log("RESUMED_ASTRO=PASS same_snapshot_only 256_recovered 257_rendered");
  }
  const target = inventory.find(row => row.key === pages.at(-1).key);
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
    const audit = output.audit;
    assert.equal(audit.plan_revision, pin.plan_revision);
    assert.equal(audit.plan_key, target.key);
    assert.equal(audit.routes_checked, count);
    assert.equal(audit.metadata.h1, output.title);
    assert.equal(audit.metadata.robots, "noindex,nofollow");
    assert.equal(audit.metadata.canonical_count, 0);
    assert.equal(audit.metadata.json_ld_count, 0);
    assert.deepEqual(audit.metadata.issues, []);
    assert.deepEqual(audit.anchors, ["page-title"]);
    assert.equal(audit.rendered, output.link_count);
    if (count === 3) {
      assert.deepEqual(audit.issues, ["plan_title", "breadcrumbs"]);
      assert.equal(audit.plan_title, "Planned title");
      assert.equal(audit.planned, 2);
      assert.equal(audit.reached, 1);
      const links = audit.transitions.filter(row => row.zone === "content");
      assert.equal(links[0].block_key, "intro");
      assert.equal(links[0].text, "Read & compare");
      assert.equal(links[0].authored_text, links[0].text);
      assert.equal(links[0].final_path, "/model-0000/");
      assert.deepEqual(links[0].issues, []);
      assert.equal(links[1].fragment, "page-title");
      assert.ok(!links[1].issues.includes("missing_anchor"));
      assert.ok(links[2].issues.includes("missing_anchor"));
      assert.equal(links[3].destination, "external_unchecked");
      assert.deepEqual(links[4].issues, ["missing_planned_link"]);
      assert.equal(links[4].page_key, inventory.find(row => row.key === pages[1].key).page_node_key);
      assert.ok(audit.g07_rows.includes(audit.transitions.indexOf(links[4])));
      assert.ok(audit.q01_rows.includes(audit.transitions.indexOf(links[2])));
    } else {
      assert.equal(audit.total_findings, 0);
      if (count > 16 && width === 390) {
        const hub = audit.transitions.find(row => row.zone === "menu");
        const directory = {...request, page: {...request.page, page_key: hub.page_key}, observe_browser: false};
        const first = await run("publishing.preview.read", 2, directory);
        assert.equal(first.audit.total_rows, count);
        assert.equal(first.audit.next_offset, 16);
        const last = await run("publishing.preview.read", 2, {...directory, audit_offset: count - 2,
          page: {...directory.page, byte_offset: first.page.next_byte_offset ?? 0}});
        assert.equal(last.page.content_hash, first.page.content_hash);
        assert.equal(last.audit.total_rows, count);
        assert.equal(last.audit.next_offset, null);
        assert.equal(last.audit.total_findings, 0);
        assert.equal(last.audit.transitions.length, 2);
        for (const row of last.audit.transitions) {
          assert.equal(row.destination, "page");
          assert.equal(row.final_path, row.plan_path);
          assert.equal(row.zone, "navigation");
          assert.ok(!first.links.includes(row.href) || count <= 66);
        }
        console.log("ASTRO_A9_DIRECTORY=PASS", count, last.page.request.byte_offset);
      }
    }
    if (request.observe_browser) {
      assert.equal(output.browser.content_hash, output.page.content_hash);
      assert.equal(output.browser.request.viewport_width_css_px, width);
    } else assert.equal(output.browser, null);
  }
  if (count === 3) {
    await run("publishing.preview.read", 2, {...request, audit_offset: 100}, "publishing.invalid_input");
    console.log("ASTRO_A9=PASS plan authored menu fragment external metadata");
    await run("publishing.snapshot.read", 1, {...selection, base_delivery_key: "0".repeat(64)},
      "publishing.snapshot.admission_denied");
    const again = await run("publishing.astro.build", 1, pin);
    assert.deepEqual(again.progress, {rendered: 0, reused: 3, resumed: 0});
    assert.equal(again.manifest_hash, doc.manifest_hash);
    const edit = async (label, changes, expected_revision_id) => {
      Object.assign(firstItem.change.content, changes);
      firstItem.change.expected_revision_id = expected_revision_id;
      const saved = await run("cms.content.commit", 2, {...scope, batch_id: label, items: [firstItem]});
      assert.equal(saved.items[0].outcome, "saved");
      const next = await run("publishing.snapshot.read", 1, selection);
      const built = await run("publishing.astro.build", 1, next, undefined, false, true);
      console.log("EDIT", label, built.reference.dispatch_key, built.doc.progress);
      return {revision: saved.items[0].revision_id, ...built};
    };
    const meta = await edit("edit-description", {meta_description: "Changed description"}, firstRevision);
    assert.deepEqual(meta.doc.progress, {rendered: 1, reused: 2, resumed: 0});
    const renamed = await edit("edit-title", {title: "Shared navigation label"}, meta.revision);
    assert.deepEqual(renamed.doc.progress, {rendered: 3, reused: 0, resumed: 0});
    const other = inventory.find(row => row.page_node_key !== firstItem.change.page.page_key);
    const preview = await run("publishing.preview.read", 2, {...request, page: {...request.page,
      build_run_id: renamed.reference.run_id, dispatch_key: renamed.reference.dispatch_key,
      snapshot_hash: renamed.doc.snapshot_hash, page_key: other.page_node_key},
      manifest_hash: renamed.doc.manifest_hash, observe_browser: false});
    assert.match(preview.page.html_chunk, /Shared navigation label/);
    const restored = await run("publishing.snapshot.read", 1, {...selection,
      overrides: [{page_key: firstItem.change.page.page_key, revision_id: firstRevision}]});
    assert.equal(restored.parts_sha256, pin.parts_sha256);
    const original = await run("publishing.astro.build", 1, restored);
    assert.deepEqual(original.progress, {rendered: 0, reused: 3, resumed: 0});
    assert.equal(original.snapshot_hash, doc.snapshot_hash);
    console.log("SELECTIVE_ASTRO=PASS unchanged description shared_navigation historical_revision");
  }
  console.log("PRIVATE_ASTRO=PASS", count, doc.file_count, doc.manifest_hash);
} finally {
  await client.close();
}
