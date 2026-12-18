// Local renderer acceptance only. Never invoke a provider or a delivery writer.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { design } from "../../../site-architect-mcp/test/acceptance/design-fixture.mjs";

const builder = fileURLToPath(new URL("../build.mjs", import.meta.url));
const scope = { tenant_id: "fixture", site_key: "catalog" };
const page = i => ({
  url_path: i ? "/guide-" + i + "/" : "/", locale: "en", template: null,
  revision: { page: { ...scope, page_key: "g" + i }, revision_id: "r" + i,
    content: { title: "Guide " + i, meta_description: "Instructions for model " + i,
      blocks: [{ key: "intro", evidence: [], body: { kind: "text", runs: [{ kind: "text", text: "Model " + i }] } }] } },
  media_bindings: [],
});

function inventory(root) {
  const files = new Map();
  function visit(prefix) {
    for (const entry of readdirSync(join(root, prefix), { withFileTypes: true })) {
      const path = join(prefix, entry.name);
      if (entry.isDirectory()) visit(path);
      else {
        assert(entry.isFile());
        files.set(path, createHash("sha256").update(readFileSync(join(root, path))).digest("hex"));
      }
    }
  }
  visit("");
  return files;
}

function check(count) {
  assert(Number.isInteger(count) && count >= 2 && count <= 100000);
  const root = mkdtempSync(join(tmpdir(), "astro-scale-"));
  const state = join(root, "state"), input = join(root, "snapshot.json");
  const pages = Array.from({ length: count }, (_, i) => page(i));
  const snapshot = { design: { scope, summary: { revision: 1 }, design }, design_media: [],
    route_plans: [], published_route_plans: [], pages, media: [] };
  function render(mode) {
    const start = performance.now();
    writeFileSync(input, JSON.stringify(snapshot));
    const env = { PATH: process.env.PATH, HOME: root, ASTRO_TELEMETRY_DISABLED: "1",
      ALEGRIA_ASTRO_SNAPSHOT: input, ALEGRIA_ASTRO_STAGED_ASSETS: root,
      ALEGRIA_ASTRO_RELEASE_ORIGIN: "https://catalog.example.test" };
    if (mode === "clean") env.ALEGRIA_ASTRO_OUTPUT = join(root, mode);
    else env.ALEGRIA_ASTRO_INCREMENTAL_STATE = state;
    const run = spawnSync(process.execPath, ["--max-old-space-size=6144", builder], {
      env, encoding: "utf8", maxBuffer: 64 * 1024 * 1024 });
    assert.equal(run.status, 0, String(run.error ?? run.signal) + run.stderr.slice(-2000));
    const result = mode === "clean" ? {} : JSON.parse(run.stdout.trim().split("\n").at(-1));
    console.log(JSON.stringify({ count, mode, ms: Math.round(performance.now() - start), ...result }));
    return result;
  }
  try {
    assert.equal(render("cold").rendered, count);
    pages.at(-1).revision.content.blocks[0].body.runs[0].text = "Changed manual";
    assert.equal(render("selective").rendered, 1);
    render("clean");
    const full = inventory(join(root, "clean")), selected = inventory(join(state, "current"));
    assert.equal([...full.keys()].filter(file => file.endsWith(".html")).length, count);
    assert.equal(full.size, selected.size);
    for (const [file, hash] of full) assert.equal(selected.get(file), hash, file);
    console.log(JSON.stringify({ count, identical: full.size }));
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}
for (const size of process.argv.slice(2).length ? process.argv.slice(2).map(Number) : [512, 513]) check(size);
