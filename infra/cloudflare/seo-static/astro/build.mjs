// Internal process interface, invoked only with a Rust-validated snapshot and
// owner-staged, physically verified bytes. Never deploy from this script.
import { build } from "astro";
import { readFile, lstat, mkdir, copyFile, writeFile, cp, mkdtemp, rm, symlink } from "node:fs/promises";
import { isAbsolute, join, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { tmpdir } from "node:os";
import config from "./astro.config.mjs";
import { loadSnapshot, releaseOrigin, releaseSitemaps, selectedAssets, validateRoutes } from "./src/lib/snapshot.ts";

const state = process.env.ALEGRIA_ASTRO_INCREMENTAL_STATE;
const dependencies = process.env.ALEGRIA_ASTRO_DEPENDENCIES;
const batch = process.env.ALEGRIA_ASTRO_BATCH;
if (dependencies || batch) {
  if (state || releaseOrigin() || (dependencies && batch)) throw new Error("Conflicting private modes");
  const {inputs} = await import("./incremental.mjs");
  const snapshot = loadSnapshot();
  validateRoutes(snapshot);
  const pages = inputs(snapshot, undefined);
  if (dependencies) {
    await writeFile(dependencies, JSON.stringify(pages), {flag:"wx"});
  } else {
    const expected = new Map(pages.map(page => [page.path,page.input]));
    const selected = JSON.parse(await readFile(batch, "utf8"));
    if (!Array.isArray(selected) || selected.some(p => !expected.has(p.path) || expected.get(p.path) !== p.input)
        || new Set(selected.map(p => p.path)).size !== selected.length) throw new Error("Invalid private batch");
    await render(process.env.ALEGRIA_ASTRO_OUTPUT, selected.map(p => p.path));
  }
} else if (state) {
  if (process.env.ALEGRIA_ASTRO_OUTPUT) throw new Error("Conflicting output modes");
  const {publish} = await import("./incremental.mjs");
  console.log(JSON.stringify(await publish(state, render)));
} else {
  await render(process.env.ALEGRIA_ASTRO_OUTPUT);
}

async function render(output, dirty) {
const staged = process.env.ALEGRIA_ASTRO_STAGED_ASSETS;
if (!output || !staged || !isAbsolute(output) || !isAbsolute(staged)) throw new Error("Private absolute paths required");
try {
  await lstat(output);
  throw new Error("Output path must be new");
} catch (error) {
  if (error?.code !== "ENOENT") throw error;
}
// Astro 7 requires a string publicDir. No arbitrary public directory may
// contribute files to a candidate, even if the installed tree is modified.
const publicDir = fileURLToPath(new URL("./private-empty-public", import.meta.url));
try {
  await lstat(publicDir);
  throw new Error("Unmanaged Astro public directory is forbidden");
} catch (error) {
  if (error?.code !== "ENOENT") throw error;
}
const snapshot = loadSnapshot();
validateRoutes(snapshot);
const origin = releaseOrigin();
const assets = new Map([...selectedAssets(snapshot).values()].map(asset => [asset.relativePath, asset]));
for (const asset of assets.values()) {
  const path = join(staged, asset.relativePath);
  const stat = await lstat(path);
  if (!stat.isFile() || stat.isSymbolicLink() || stat.size !== asset.inspection.byte_length) {
    throw new Error("Staged asset size or identity mismatch: " + asset.relativePath);
  }
}
// Astro generates project-local .astro files as well as Vite caches.
// Use a fresh project root for every build, keeping installed dependencies
// and templates read-only. Only the small trusted source tree is copied.
const installed = fileURLToPath(new URL(".", import.meta.url));
const workspace = await mkdtemp(join(tmpdir(), "alegria-astro-build-"));
const previousCwd = process.cwd();
try {
  await cp(join(installed, "src"), join(workspace, "src"), {recursive:true, errorOnExist:true, force:false});
  await copyFile(join(installed, "package.json"), join(workspace, "package.json"));
  await copyFile(join(installed, "tsconfig.json"), join(workspace, "tsconfig.json"));
  await symlink(join(installed, "node_modules"), join(workspace, "node_modules"), "dir");
  // Astro 7 getOutDirWithinCwd resolves its intermediate prerender
  // directory relative to process.cwd(), independently of config.root.
  // This process owns one build; both must refer to the private workspace.
  delete process.env.ALEGRIA_RENDER_LIST;
  if (dirty) {
    const list = join(workspace, "render.json");
    await writeFile(list, JSON.stringify(dirty), {flag:"wx"});
    process.env.ALEGRIA_RENDER_LIST = list;
  }
  process.chdir(workspace);
  await build({...config, configFile:false, root:workspace,
    outDir:output, cacheDir:join(workspace, "astro-cache"),
    vite:{...config.vite, cacheDir:join(workspace, "vite-cache")}});
} finally {
  process.chdir(previousCwd);
  await rm(workspace,{recursive:true,force:true});
}
for (const asset of assets.values()) {
  const destination = join(output, asset.relativePath);
  await mkdir(dirname(destination), {recursive:true});
  await copyFile(join(staged, asset.relativePath), destination);
}
if (origin) {
  for (const [name, xml] of releaseSitemaps(snapshot, origin)) {
    await writeFile(join(output, name), xml, {flag:"wx"});
  }
}
// Both modes are private staging. The owner must independently verify and
// admit exact release bytes before copying them into the delivery contour.
// Never write the immutable public marker or claim CMS publication here.
await writeFile(join(output, "_alegria-private-preview"), "private candidate; not authorized for delivery\n", {flag:"wx"});
}
