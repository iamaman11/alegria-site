// Private, single-writer staging. The owner still verifies and admits the
// complete output independently. No CMS writes or delivery credentials.
import { createHash } from "node:crypto";
import { readFileSync, readdirSync, lstatSync, realpathSync, mkdirSync, writeFileSync,
  renameSync, symlinkSync, readlinkSync, mkdtempSync, rmdirSync, rmSync } from "node:fs";
import { join, dirname, isAbsolute } from "node:path";
import { fileURLToPath } from "node:url";
import { breadcrumbPages, href, navigationFor, routes, validateRoutes, loadSnapshot, releaseOrigin } from "./src/lib/snapshot.ts";

const digest = value => createHash("sha256").update(value).digest("hex");
const encode = value => JSON.stringify(value, (_,v) => typeof v === "bigint" ? JSON.rawJSON(String(v)) : v);
const project = fileURLToPath(new URL(".", import.meta.url));

function renderer() {
  const sources = ["build.mjs","incremental.mjs","astro.config.mjs","package-lock.json","package.json","tsconfig.json"];
  for (const name of readdirSync(join(project,"src"), {recursive:true}).sort()) {
    if (lstatSync(join(project,"src",name)).isFile()) sources.push("src/" + name);
  }
  return digest(encode([process.version, sources.map(name => [name,digest(readFileSync(join(project,name)))])]));
}

export function inputs(snapshot, origin) {
  const {pages, ...global} = snapshot;
  const shared = digest(encode([renderer(), origin, global]));
  const home = routes(snapshot).paths.get("/");
  const label = p => [p.url_path, p.revision.content.title];
  const design = snapshot.design.design;
  return pages.map(page => {
    const template = design.templates[page.template ?? design.default_template];
    const menu = template.navigation && navigationFor(snapshot,page);
    const targets = [];
    // Resolve typed links even for reused pages. A removed target must fail
    // the whole candidate before the previous release can be superseded.
    function visit(value) {
      if (!value || typeof value !== "object") return;
      if (value.kind === "page" && "page_key" in value) targets.push(href(snapshot,value));
      else for (const child of Object.values(value)) visit(child);
    }
    visit(page.revision.content.blocks);
    const input = digest(encode([shared,page,targets,
      (template.header || template.footer) && home && label(home),
      menu && [menu.shared.map(label),menu.children.map(label)],
      (origin || menu) && breadcrumbPages(snapshot,page).map(label)]));
    return {path:page.url_path,input};
  });
}

function html(root, path) {
  const name = join(root,path,"index.html");
  if (!lstatSync(name).isFile() || realpathSync(name) !== name) throw new Error("Invalid HTML file");
  return readFileSync(name);
}

// The state directory is private to one owner and site. Only the complete
// tree under current/ is served locally, never its sibling state files.
export async function publish(state, build) {
  if (!isAbsolute(state)) throw new Error("Absolute private staging directory required");
  mkdirSync(state,{recursive:true, mode:0o700});
  state = realpathSync(state);
  const lock = join(state,"writer.lock");
  mkdirSync(lock);
  let generation;
  try {
    const current = join(state,"current");
    let previous;
    try { previous = readlinkSync(current); }
    catch (e) { if (e.code !== "ENOENT") throw e; }
    const snapshot = loadSnapshot();
    const origin = releaseOrigin();
    if (!origin) throw new Error("Incremental release requires configured origin");
    validateRoutes(snapshot);
    const scope = snapshot.design.scope;
    let baseline = new Map();
    if (previous) {
      if (!/^release-[a-zA-Z0-9]+\/site$/.test(previous)) throw new Error("Invalid baseline");
      const data = JSON.parse(readFileSync(join(state,dirname(previous),"pages.json"),"utf8"));
      if (data.origin !== origin || data.scope.tenant_id !== scope.tenant_id || data.scope.site_key !== scope.site_key)
        throw new Error("Different site or origin");
      baseline = new Map(data.pages.map(p => [p.path,p]));
    }
    const pages = inputs(snapshot, origin);
    const dirty = pages.filter(p => baseline.get(p.path)?.input !== p.input).map(p => p.path);
    generation = mkdtempSync(join(state,"release-"));
    const output = join(generation,"site");
    await build(output,dirty.length === pages.length ? undefined : dirty);
    for (const page of pages) {
      const old = baseline.get(page.path);
      if (old?.input === page.input) {
        const bytes = html(join(state,previous),page.path);
        if (digest(bytes) !== old.hash) throw new Error("Baseline HTML checksum mismatch");
        const dest = join(output,page.path,"index.html");
        mkdirSync(dirname(dest),{recursive:true});
        writeFileSync(dest,bytes,{flag:"wx"});
        page.hash = old.hash;
      } else {
        page.hash = digest(html(output,page.path));
      }
      baseline.delete(page.path);
    }
    const manifest = encode({scope,origin,pages});
    writeFileSync(join(generation,"pages.json"),manifest,{flag:"wx"});
    const next = join(generation,"next");
    symlinkSync(generation.slice(state.length+1) + "/site", next);
    renameSync(next,current);
    generation = undefined;
    return {pages:pages.length,rendered:dirty.length,reused:pages.length-dirty.length,
      removed:baseline.size,manifest_sha256:digest(manifest)};
  } finally {
    if (generation) rmSync(generation,{recursive:true,force:true});
    rmdirSync(lock);
  }
}
