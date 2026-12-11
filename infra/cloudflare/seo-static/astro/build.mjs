// Internal process interface, invoked only with a Rust-validated snapshot and
// owner-staged, physically verified bytes. Never deploy from this script.
import { build } from "astro";
import { lstat, mkdir, copyFile, writeFile } from "node:fs/promises";
import { isAbsolute, join, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { loadSnapshot, selectedAssets, validateRoutes } from "./src/lib/snapshot.ts";

const output = process.env.ALEGRIA_ASTRO_OUTPUT;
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
const assets = new Map([...selectedAssets(snapshot).values()].map(asset => [asset.relativePath, asset]));
for (const asset of assets.values()) {
  const path = join(staged, asset.relativePath);
  const stat = await lstat(path);
  if (!stat.isFile() || stat.isSymbolicLink() || stat.size !== asset.inspection.byte_length) {
    throw new Error("Staged asset size or identity mismatch: " + asset.relativePath);
  }
}
await build({root: fileURLToPath(new URL(".", import.meta.url))});
for (const asset of assets.values()) {
  const destination = join(output, asset.relativePath);
  await mkdir(dirname(destination), {recursive:true});
  await copyFile(join(staged, asset.relativePath), destination);
}
await writeFile(join(output, "_alegria-private-preview"), "private candidate; not authorized for delivery\n", {flag:"wx"});
