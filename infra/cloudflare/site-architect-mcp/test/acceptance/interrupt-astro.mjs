// Test entrypoint for an isolated copy of the Astro project only. Stop the
// second cold batch before writing it. A resumed build starts at model-0256
// and its second batch contains only model-0512. No state or test flags in
// the production renderer. Only this fixture's own process exits.
import { readFile } from "node:fs/promises";
const batch = process.env.ALEGRIA_ASTRO_BATCH;
if (batch?.endsWith("/batch-256/pages.json")) {
  const paths = JSON.parse(await readFile(batch, "utf8"));
  if (paths.length === 256 && paths[0].path === "/model-0256/") {
    console.error("Interrupted the second private batch for the recovery fixture");
    process.exit(1);
  }
}
await import("./build.mjs");
