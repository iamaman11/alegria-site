// Isolated signed MCP, real owners and a fresh site on every run.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { readFile } from "node:fs/promises";
import { connect } from "./mcp.mjs";
import { executeSite } from "./execute-site.mjs";

import { design, page } from "./design-fixture.mjs";

const { tenant_id, native } = JSON.parse(await readFile(process.argv[2], "utf8"));
const client = await connect(native);
const editor = client.session(), observer = client.session();
const scope = { tenant_id, site_key: "manuals-" + randomUUID() };
const run = executeSite.bind(null, editor, observer);
const write = (id, input) => run(id, 2, input, undefined, false, true);
const bytes = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAwAAAAGCAIAAAB4jOjWAAAAH0lEQVQI12NkYGhgIARYjI0lqaZIijomMf7//5+gIgDd9QWNlq/3JAAAAABJRU5ErkJggg==", "base64");
const content_hash = "38ccda8f7aa527315dae26a9cfe768048b067d96dfd3fba5fb505111aced10da";
const source = { site: scope, source: { content_hash, byte_length: bytes.length, content: { kind: "inline", bytes: [...bytes] } } };
const asset = { site: scope, asset_key: "cover" };
const list = options => run("media.library.list", 2, { site: scope, limit: 10, ...options });
const usage = options => run("media.library.usage", 2, { ...asset, asset_revision: 2, limit: 10, ...options });
const commit = (input, failure) => run("media.library.commit", 2, input, failure);
try {
  await editor.open();
  await observer.open();
  await run("site.project.create", 1, { ...scope, settings: { title: "Guides", purpose: "Maintain appliances",
    audience: "Owners", visitor_tasks: ["Find a manual"], locales: ["en"], markets: ["GB"] } });
  console.log("SITE", scope.site_key);
  const inspection = await run("media.asset.inspect", 2, source);
  assert.deepEqual(inspection.dimensions, { width: 12, height: 6 });
  const { doc: original, reference } = await write("media.asset.materialize", source);
  assert.deepEqual(original.inspection, inspection);
  const rights = { kind: "licensed", license: "Fixture", evidence: "Private test license", expires_at_utc_seconds: 4102444800 };
  const draft = { ...asset, expected_revision: 0, title: "Cover", reason: "Register", source: "Original fixture",
    original: reference, variants: {}, rights };
  const registration = { draft, inspection, purpose: "manual", locale: "en", allow_derivatives: true };
  await commit({ ...registration, inspection: { ...inspection, byte_length: 1 } }, "media.library.receipt_mismatch");
  const version = await commit(registration);
  assert.equal(version.revision, 1);
  assert.equal(version.content_hash, content_hash);
  await commit(registration, "media.library.revision_conflict");
  const transform = { site: scope, original, max_width: 6, max_height: 6, format: { kind: "webp_lossless" } };
  const request = { asset_key: "cover", asset_revision: 1, transform };
  const denied = "publishing.authority_missing";
  await run("media.asset.rendition", 2, { ...request, asset_revision: 2 }, denied);
  const variant = await write("media.asset.rendition", request);
  const small = variant.doc.image.rendition;
  assert.deepEqual(small.inspection.dimensions, { width: 6, height: 3 });
  assert.equal(small.inspection.format, "webp");
  assert.ok(small.inspection.byte_length > 0);
  assert.deepEqual((await write("media.asset.rendition", request)).doc, variant.doc);
  const registered = { ...draft, expected_revision: 1, variants: { small: variant.reference } };
  assert.equal((await commit({ ...registration, draft: registered })).revision, 2);
  await run("media.asset.rendition", 2, request, denied);
  const fresh = client.session();
  await fresh.open();
  const read = executeSite.bind(null, fresh, observer);
  const state = await read("media.library.read", 1, asset);
  assert.deepEqual(state.selected.asset.variants.small.manifest, small);
  const eligible = await list({ purpose: "manual", locale: "en", format: "png", rights: "eligible", variant: "small" });
  assert.deepEqual(eligible.entries.map(row => row.asset_key), ["cover"]);
  assert.deepEqual((await list({ locale: "fr" })).entries, []);
  console.log("VARIANT_AND_REGISTRATION=PASS");

  await run("site.topic.commit", 2, { ...scope, topic_key: "products", expected_revision: 0,
    title: "Products", purpose: "Catalogue" });
  await run("planning.site_plan.commit", 2, { ...scope, expected_revision: 0, reason: "Guides",
    plan: { pages: ["care", "repair"].map(page), assignments: [], exceptions: [] } });
  // A local WOFF test font with a single glyph. Only one template uses it.
  const fontBytes = Buffer.from(
    "d09GRgABAAAAAAJIAAoAAAAAAmwAAQAAAAAAAAAAAAAAAAAAAAAAAAAAAABPUy8yAAABZAAAAC4AAABgRSlDEWNtYXAAAAGc" +
    "AAAAKQAAADQADACcZ2x5ZgAAAdAAAAAYAAAAGDiLY4RoZWFkAAAA9AAAADYAAAA2LnT/yGhoZWEAAAEsAAAAHgAAACQD6gD9" +
    "aG10eAAAAZQAAAAIAAAACAJYADJsb2NhAAAByAAAAAYAAAAGAAwAAG1heHAAAAFMAAAAFgAAACAABAAGbmFtZQAAAegAAABQ" +
    "AAAAYFZ1jeJwb3N0AAACOAAAAA8AAAAmADAAAAABAAAAAQAAkz4wwV8PPPUAAwPoAAAAAOdLXhYAAAAA50teFgAyAAAAlgK8" +
    "AAAAAwACAAAAAAAAeJxjYGRgYFb4b8HAwDiBwQgIpzEARVAAEwBKuALqAAB4nGNgZGBgYGJgYQDRIBYaAAABEgALAAB4nGNg" +
    "ZtRhnMDAysDCQBgwInPsgQBIeTJ4Miv8t2BgYFZgOIGmXoGBAQCy5QS/AAABkAAAAMgAMnicY2BgYGJgYGAGYhEgyQimWRgU" +
    "gDQLEIL4nv//Q8j/O8B8BgBTPwalAAAAAAAAAAAMAAAAAQAyAAAAlgK8AAMAADMRMxEyZAK8/UR4nCWIwQnAIBAERyNIPqkg" +
    "daQEC7ADHyKCr8MDy8+ZzLLLsEDgwbFxxG833jxy4MJpz2X53Zvdqa+pUnNtOoqQ6CwmilDJ1mY+KMgLS6cMMnicY2BiwA9A" +
    "8joAAKYAMQA=", "base64");
  const fontSource = { site: scope, source: { content_hash: "abdadc46534cf79b49f864b1fea22bfb593d2be311c058327f0ea424d4cd923a",
    byte_length: fontBytes.length, content: { kind: "inline", bytes: [...fontBytes] } } };
  const font = await write("media.asset.materialize", fontSource);
  assert.equal(font.doc.inspection.format, "woff");
  await commit({ draft: { ...draft, asset_key: "font", title: "Test type", original: font.reference,
    rights: { kind: "owned", evidence: "Test glyph" } }, purpose: "font", inspection: font.doc.inspection, allow_derivatives: false });
  const spec = structuredClone(design);
  spec.fonts.custom = { kind: "asset", family: "sans_serif", storage_key: font.doc.storage_key,
    content_hash: font.doc.inspection.content_hash };
  spec.typography.custom = { ...spec.typography.body, font: "custom" };
  spec.templates.local.body_typography = "custom";
  await run("design.site_spec.commit", 2, { scope, plan_revision: 1, expected_revision: 0, reason: "Guides", design: spec,
    set: [{ target: { by: "page", key: "repair" }, template: "local" }], remove: [] });
  const fonts = await usage({ asset_key: "font", asset_revision: 1 });
  assert.equal(fonts.entries[0].font, "custom");
  assert.deepEqual(fonts.entries[0].templates, ["local"]);
  const inventory = await run("planning.site_inventory.read", 2, { ...scope, offset: 0, limit: 10 });
  const media = { storage_key: small.storage_key, content_hash: small.inspection.content_hash, alt: "Blue gradient", decorative: false };
  const items = inventory.items.map(({ key, page_node_key }, i) => ({
    change: { page: { ...scope, page_key: page_node_key }, expected_revision_id: null,
      reason: "First manual", content: { title: "Guide to " + key, meta_description: null,
        blocks: [{ key: "cover", evidence: [], body: i === 0 ? { kind: "media", media } : { kind: "cards",
          cards: [{ title: "Care", description: "Manual", target: { kind: "page", page_key: inventory.items[0].page_node_key }, media }] } }] } },
    context: { locale: "en", manual: true, brief: "Set up appliance", required_answers: ["Power?"],
      unique_fields: ["model"], constraints: ["No offers"], template_exceptions: [], original: null },
  }));
  const saved = await run("cms.content.commit", 2, { ...scope, batch_id: "manual", items });
  assert.ok(saved.items.every(row => row.outcome === "saved"), JSON.stringify(saved.items));
  for (const { page_key, revision_id } of saved.items) {
    const target = { page: { ...scope, page_key }, revision_id };
    const submission = await run("cms.content.request_review", 1, { ...target, reason: "Check", comments: ["Check"], assessment_refs: ["image"] });
    await run("cms.content.review", 2, { ...target, expected_review_number: 1, action: "approve",
      reason: "Reviewed", previous_event: submission.receipt.dispatch_key });
  }
  const first = await usage({ limit: 1, variant: "small" });
  assert.ok(first.eligible_for_new_release && first.next);
  const second = await usage({ limit: 1, variant: "small", after: first.next });
  assert.equal(second.next, null);
  const locations = first.entries.concat(second.entries);
  assert.deepEqual(locations.map(r => r.placement).sort(), ["block", "card"]);
  assert.ok(locations.every(r => r.current_authored && !r.delivery_key && r.block_key === "cover"));
  assert.deepEqual((await usage({ asset_revision: 1 })).entries, []);
  assert.deepEqual((await usage({ variant: "original" })).entries, []);
  console.log("PLACEMENTS=PASS");

  const revoked = { ...registered, expected_revision: 2, rights: { kind: "restricted", reason: "License withdrawn" } };
  assert.equal((await commit({ ...registration, draft: revoked, allow_derivatives: false })).revision, 3);
  await run("media.asset.rendition", 2, { ...request, asset_revision: 3 }, denied);
  assert.equal((await usage({})).eligible_for_new_release, false);
  assert.equal((await usage({})).entries.length, 2);
  assert.equal((await list({ rights: "eligible", purpose: "manual" })).entries.length, 0);
  assert.equal((await list({ rights: "restricted" })).entries[0].revision, 3);
  const expired = { ...draft, asset_key: "other", rights: { ...rights, expires_at_utc_seconds: 1 } };
  await commit({ ...registration, draft: expired });
  await run("media.asset.rendition", 2, { ...request, asset_key: "other" }, denied);
  const same = await list({ content_hash, limit: 1 });
  assert.equal(same.next, "cover");
  assert.equal((await list({ content_hash, after: same.next })).entries[0].asset_key, "other");
  assert.equal((await list({ rights: "expired", has_variants: false })).entries[0].asset_key, "other");
  assert.equal((await read("media.library.read", 1, { ...asset, revision: 2 })).selected.asset.draft.rights.license, "Fixture");
  const blocked = { ...draft, asset_key: "private", rights: { kind: "owned", evidence: "Original" } };
  await commit({ ...registration, draft: blocked, allow_derivatives: false });
  await run("media.asset.rendition", 2, { ...request, asset_key: "private" }, denied);
  await commit({ ...registration, draft: { ...blocked, expected_revision: 1, variants: registered.variants } },
    "media.library.invalid_materialization_reference");
  console.log("REVOKED_AND_EXPIRED=PASS");
} finally {
  await client.close();
}
