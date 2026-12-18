// Signed Worker -> native policy -> Temporal -> PostgreSQL. No direct writes or seed SQL.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { readFile } from "node:fs/promises";
import { connect } from "./mcp.mjs";
import { executeSite } from "./execute-site.mjs";

const { tenant_id, native } = JSON.parse(await readFile(process.argv[2], "utf8"));
const client = await connect(native);
const editor = client.session();
const reader = client.session();
const site = { tenant_id, site_key: "parts-" + randomUUID() };
const execute = executeSite.bind(null, editor, reader);
const read = (view, offset = 0, snapshot) => executeSite(reader, editor, "planning.site_plan.read", 2,
  { ...site, view, offset, limit: 50, snapshot });
const conflict = "knowledge.schema.revision_conflict";
const key = i => "guide-" + String(i).padStart(4, "0");
const pages = Array.from({ length: 1000 }, (_, i) => ({
  key: key(i), topic_key: "machines", market: "GB", locale: "en", path: "/" + key(i) + "/",
  parent: i ? key(0) : null, translation_group: null, kind: "article", intent: "informational",
  seo_title: "Repair and maintenance instructions for washing machine " + i,
  h1: "Troubleshooting washing machine " + i, breadcrumb: "Machine model " + i,
  menu: { group: "main", label: "Maintenance guide " + i, position: i, pinned: false },
  links: [key((i + 1) % 1000)],
}));
const assignment = { group: "repairs", market: "GB", locale: "en", queries: ["repair machine"],
  visitor_task: "Repair machine", page: key(999), reason: "Specific model", observations: [], alternatives: [] };
const upload = { ...site, expected_revision: 1, upload_id: randomUUID(), part_count: 5 };
const part = index => ({ kind: "part", index, pages: pages.slice(index * 200, (index + 1) * 200),
  assignments: index === 0 ? [assignment] : [] });
const send = (batch, action, failure) => execute("planning.site_plan.upload", 1, { ...batch, action }, failure);
const finish = checksums => ({ kind: "commit", reason: "All models", checksums, exceptions: [], experiment: null });

try {
  await editor.open();
  await reader.open();
  const bytes = Buffer.byteLength(JSON.stringify(pages));
  assert.ok(bytes > 384 * 1024);
  console.log("SITE", site.site_key, "PAGE_BYTES", bytes);
  await execute("site.project.create", 1, { ...site, settings: {
    title: "Repair", purpose: "Maintain appliances", audience: "Home owners",
    visitor_tasks: ["Find a repair guide"], locales: ["en"], markets: ["GB"],
  } });
  await execute("site.topic.commit", 2, { ...site, topic_key: "machines", expected_revision: 0,
    title: "Machines", purpose: "Help with repairs" });
  const original = { ...pages[0], links: [], h1: "Original" };
  await execute("planning.site_plan.commit", 2, { ...site, expected_revision: 0, reason: "Seed",
    plan: { pages: [original], assignments: [], exceptions: [], experiment: null } });
  async function unchanged() {
    const view = await read("pages");
    assert.equal(view.snapshot.revision, 1);
    assert.deepEqual(view.pages, [original]);
    const inventory = await execute("planning.site_inventory.read", 2, { ...site, offset: 0, limit: 1 });
    assert.equal(inventory.total, 1);
  }

  const sums = Array(5).fill("0".repeat(64));
  const first = await send(upload, part(4));
  assert.equal(first.status, "staged");
  assert.deepEqual(await send(upload, part(4)), first);
  await send(upload, { ...part(4), pages: [original] }, conflict);
  sums[4] = first.checksum;
  await send(upload, finish(sums), conflict);
  await unchanged();
  for (const index of [1, 0, 3, 2]) {
    const result = await executeSite(reader, editor, "planning.site_plan.upload", 1,
      { ...upload, action: part(index) });
    assert.equal(result.index, index);
    sums[index] = result.checksum;
  }
  await send(upload, finish([...sums].reverse()), conflict);
  await unchanged();
  console.log("STAGING_RETRY_AND_MANIFEST=PASS");

  // Unknown topic on the last page fails inside SQL, after earlier inserts.
  const bad = { ...upload, upload_id: randomUUID() };
  const broken = [];
  for (let i = 0; i < 5; i++) {
    const input = part(i);
    if (i === 4) input.pages[199] = { ...pages[999], topic_key: "missing" };
    broken.push((await send(bad, input)).checksum);
  }
  await send(bad, finish(broken), "knowledge.schema.admission_denied");
  await unchanged();
  console.log("LATE_ROLLBACK=PASS");
  // Two independent Temporal runs target the same expected revision.
  const results = await Promise.all([editor, reader].map(session =>
    executeSite(session, session === editor ? reader : editor, "planning.site_plan.upload", 1,
      { ...upload, action: finish(sums) }, conflict, true)));
  assert.equal(results.filter(Boolean).length, 1);
  const saved = results.find(Boolean);
  assert.equal(saved.status, "committed");
  assert.equal(saved.revision.revision, 2);
  await send(upload, finish(sums), conflict);
  const history = await read("history");
  assert.deepEqual(history.history.map(row => row.revision), [2, 1]);
  assert.equal(history.history[0].checksum, saved.revision.checksum);
  assert.deepEqual((await read("assignments")).assignments, [assignment]);
  const all = [];
  let snapshot;
  do {
    const view = await read("pages", all.length, snapshot);
    snapshot ??= view.snapshot;
    assert.deepEqual(view.snapshot, snapshot);
    assert.equal(view.total, 1000);
    all.push(...view.pages);
    if (view.next_offset === null) break;
    assert.equal(view.next_offset, all.length);
  } while (all.length < 1000);
  assert.deepEqual(all, pages);
  console.log("ATOMIC_UPLOAD=PASS pages=1000 revision=2 checksum=" + saved.revision.checksum);
} finally {
  await client.close();
}
