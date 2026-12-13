import { defineConfig } from "astro/config";
import { isAbsolute } from "node:path";

const output = process.env.ALEGRIA_ASTRO_OUTPUT;
if (output && !isAbsolute(output)) throw new Error("Absolute private output path required");
export default defineConfig({
  output: "static",
  trailingSlash: "always",
  build: { format: "directory" },
  publicDir: "private-empty-public",
  ...(output ? { outDir: output } : {}),
  devToolbar: { enabled: false },
});
