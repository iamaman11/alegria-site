// Isolated signed MCP acceptance for the site-wide plan and route revisions.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { readFile } from "node:fs/promises";
import { connect } from "./mcp.mjs";
import { executeSite } from "./execute-site.mjs";

const { tenant_id, native } = JSON.parse(await readFile(process.argv[2], "utf8"));
const client = await connect(native);
const editor = client.session();
const observer = client.session();
const site = { tenant_id, site_key: "guides-" + randomUUID() };
const settings = {
  title: "Repair " + site.site_key, purpose: "Maintain appliances", audience: "Home owners",
  visitor_tasks: ["Find a repair guide"], locales: ["en", "fr"], markets: ["GB", "FR"],
};
const execute = executeSite.bind(null, editor, observer);
const conflict = "knowledge.schema.revision_conflict";
const denied = "knowledge.schema.admission_denied";
const page = (key, topic_key, locale, title, position) => ({
  key, topic_key, locale, market: locale === "fr" ? "FR" : "GB", path: "/" + key + "/",
  parent: null, kind: "article", intent: "informational",
  seo_title: title + " | Guides", h1: title, breadcrumb: title + " guide",
  menu: { group: "main", label: title + " menu", position, pinned: false },
  translation_group: null, links: [],
});
const guide = { ...page("repair", "machines", "en", "Repair", 1),
  translation_group: "repairs", links: ["contact", "old"] };
const translated = { ...page("reparer", "machines", "fr", "Réparer", 1),
  translation_group: "repairs" };
const contact = { ...page("contact", "support", "en", "Contact", 3),
  kind: "contact", parent: guide.key, menu: { group: "main", label: "Help", pinned: true, position: 3 } };
const old = { ...page("old", "machines", "en", "Legacy", 2), parent: guide.key };
const group = { group: "washing", market: "GB", locale: "en", visitor_task: "Fix washer",
  queries: ["fix washer", "repair washer", "repair machine", "washer repair", "washer fix",
    "fix appliance", "washer service"], page: guide.key, reason: "One task",
  observations: ["manual-01"], alternatives: ["Split by model"] };
const plan = {
  pages: [guide, contact, translated, old],
  assignments: [group, { ...group, group: "drying", page: null, queries: ["drying"],
    reason: "Await safety evidence" }],
  exceptions: ["Contact has no search demand"],
  experiment: { hypothesis: "One guide resolves the task", metric: "Completed repairs",
    review_on: "2027-02-01", groups: ["washing"] },
};
const changes = { ...site, expected_revision: 0, reason: "First structure", plan };
const inventory = { ...site, offset: 0, limit: 1 };

try {
  await editor.open();
  await observer.open();
  console.log("SITE", site.site_key);
  await execute("site.project.create", 1, { ...site, settings });
  for (const topic_key of ["machines", "support"]) {
    await execute("site.topic.commit", 2, { ...site, topic_key, expected_revision: 0,
      title: topic_key, purpose: "Help with " + topic_key });
  }
  const empty = await execute("planning.site_inventory.read", 2, inventory);
  assert.equal(empty.total, 0);
  const assessment = await execute("planning.site_plan.author", 2, { changes, inventory: empty.items });
  assert.deepEqual(assessment, { issues: [], page_count: 4, deferred_groups: ["drying"] });
  const invalid = structuredClone(changes);
  invalid.plan.pages[0].parent = old.key;
  invalid.plan.pages[1].path = "/repair";
  invalid.plan.pages[2].parent = "missing";
  invalid.plan.assignments[1].queries = [group.queries[0]];
  const issues = await execute("planning.site_plan.author", 2, { changes: invalid, inventory: [] });
  assert.deepEqual(issues.issues.map(i => i.problem).sort(),
    ["conflicting_assignment", "cycle", "duplicate_url", "orphan"]);
  console.log("ASSESSMENT=PASS");
  // A later unknown topic must roll back earlier inserts in the same edit.
  const mixed = structuredClone(changes);
  mixed.plan.pages[2].topic_key = "unregistered";
  await execute("planning.site_plan.commit", 2, mixed, denied);
  assert.equal((await execute("planning.site_inventory.read", 2, inventory)).total, 0);
  const first = await execute("planning.site_plan.commit", 2, changes);
  assert.equal(first.revision, 1);
  const before = await execute("planning.site_inventory.read", 2, inventory);
  assert.equal(before.total, 4);
  const read = (view, extra = {}) => executeSite(observer, editor, "planning.site_plan.read", 2,
    { ...site, view, offset: 0, limit: 10, ...extra });
  // Topic snapshots must remain independently reconcilable. The site-wide
  // parent of contact belongs to another topic and is visible in v2.
  for (const topic_key of ["machines", "support"]) {
    const snapshot = await execute("planning.site_plan.read", 1, {
      tenant_id, scope: { site_key: site.site_key, topic_key, market: "gb", locale: "en" },
    });
    const nodes = snapshot.tree.page_nodes;
    assert.equal(nodes.length, topic_key === "machines" ? 2 : 1);
    for (const node of nodes) {
      assert.equal(node.hierarchy_depth, node.canonical_url_path === "/repair/" ? 1 : 2);
      assert.equal(Boolean(node.parent_page_node_key), node.canonical_url_path === "/old/");
    }
  }
  const initial = await read("pages", { limit: 1 });
  assert.deepEqual(initial.pages, [guide]);
  console.log("COMMIT=PASS");

  const edit = title => ({ ...changes, expected_revision: 1, reason: title,
    plan: { ...plan, pages: [{ ...guide, seo_title: title }, contact, translated, old] } });
  const updates = await Promise.all(["A", "B"].map(title =>
    execute("planning.site_plan.commit", 2, edit(title), conflict, true)));
  assert.equal(updates.filter(Boolean).length, 1);
  const winner = updates[0] ? "A" : "B";
  const fresh = client.session();
  await fresh.open();
  const discover = executeSite.bind(null, fresh, observer);
  let found, after;
  do {
    const projects = await discover("site.project.list", 1, { tenant_id, limit: 50, after });
    found = projects.sites.find(p => p.title === settings.title);
    after = projects.next_after;
  } while (!found && after);
  assert.ok(found);
  assert.equal(found.site_key, site.site_key);
  const current = await discover("planning.site_plan.read", 2,
    { tenant_id, site_key: found.site_key, view: "pages", offset: 0, limit: 10 });
  assert.equal(current.snapshot.revision, 2);
  assert.deepEqual(current.pages, edit(winner).plan.pages);
  assert.deepEqual(current.experiment, plan.experiment);
  assert.deepEqual(current.exceptions, plan.exceptions);
  assert.deepEqual((await read("assignments")).assignments, plan.assignments);
  assert.deepEqual((await read("deferred")).assignments, [plan.assignments[1]]);
  assert.deepEqual((await read("menu")).pages.map(p => p.key), ["reparer", "contact", "repair", "old"]);
  assert.deepEqual((await read("pages", { revision: 1 })).pages, plan.pages);
  const tail = await read("pages", { snapshot: initial.snapshot, offset: initial.next_offset });
  assert.deepEqual(tail.pages, plan.pages.slice(1));
  assert.equal(tail.next_offset, null);
  const rest = await execute("planning.site_inventory.read", 2, { ...inventory,
    snapshot: before.snapshot, offset: before.next_offset, limit: 10 });
  assert.deepEqual(rest.snapshot, before.snapshot);
  assert.equal(new Set([...before.items, ...rest.items].map(p => p.key)).size, 4);
  const other = { ...site, site_key: "twin-" + randomUUID() };
  await execute("site.project.create", 1, { ...other, settings: { ...settings, title: "Twin" } });
  await execute("planning.site_inventory.read", 2, { ...inventory, ...other, snapshot: before.snapshot }, conflict);
  await execute("planning.site_plan.read", 2, { ...inventory, ...other, view: "pages", snapshot: initial.snapshot }, conflict);
  const filtered = await execute("planning.site_inventory.read", 2, { ...inventory, locale: "fr" });
  assert.equal(filtered.total, 1);
  assert.equal(filtered.items[0].key, translated.key);
  await execute("planning.site_inventory.read", 2, { ...inventory, locale: "fr", snapshot: before.snapshot }, conflict);
  await execute("planning.site_plan.read", 2, { ...inventory, view: "pages", site_key: "missing" }, denied);
  console.log("RECOVERY_AND_CONCURRENCY=PASS");

  const route = { ...site, page_key: old.key, expected_revision: 2, expected_path: old.path,
    action: { kind: "merge", target: guide.key }, reason: "Same visitor task" };
  await execute("planning.page_route.commit", 2, { ...route, expected_path: "/wrong/" }, conflict);
  await execute("planning.page_route.commit", 2, { ...route, action: { kind: "move", path: "/contact/" } }, conflict);
  await execute("planning.page_route.commit", 2, { ...route, expected_content_revision: "foreign" }, conflict);
  await execute("planning.page_route.commit", 2, { ...route, expected_revision: 1 }, conflict);
  const merge = await execute("planning.page_route.commit", 2, route);
  assert.equal(merge.route.destination, guide.path);
  assert.equal(merge.route.response, 301);
  assert.deepEqual(merge.route.affected_links, [guide.key]);
  await execute("planning.page_route.commit", 2, { ...route, expected_revision: 3, page_key: guide.key,
    expected_path: guide.path, action: { kind: "merge", target: old.key } }, conflict);
  const move = await execute("planning.page_route.commit", 2, { ...route, expected_revision: 3,
    page_key: contact.key, expected_path: contact.path, action: { kind: "move", path: "/help/" } });
  assert.equal(move.route.destination, "/help/");
  const retire = await execute("planning.page_route.commit", 2, { ...route, expected_revision: 4,
    page_key: translated.key, expected_path: translated.path, action: { kind: "retire" } });
  assert.equal(retire.route.response, 410);
  assert.deepEqual((await read("routes")).routes, [merge.route, move.route, retire.route]);
  const history = await read("history");
  assert.deepEqual(history.history.map(h => h.revision), [5, 4, 3, 2, 1]);
  assert.equal(history.history[3].reason, winner);
  assert.equal(history.history[4].checksum, first.checksum);
  console.log("ROUTES_AND_HISTORY=PASS");
} finally {
  await client.close();
}
