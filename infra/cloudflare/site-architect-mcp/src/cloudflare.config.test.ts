import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import test from "node:test";

const config = new URL("../cloudflare.config.ts", import.meta.url).pathname;

function configuredWorker(channel: string | undefined, release = false): { name: string; workersDev: boolean } {
  const env = { ...process.env };
  delete env.SITE_ARCHITECT_MCP_RELEASE_CHANNEL;
  delete env.SITE_ARCHITECT_ENABLE_PUBLIC_MCP;
  if (channel !== undefined) env.SITE_ARCHITECT_MCP_RELEASE_CHANNEL = channel;
  if (release) {
    env.SITE_ARCHITECT_ENABLE_PUBLIC_MCP = "yes";
    env.SITE_ARCHITECT_ACCESS_ISSUER_URL = "https://auth.example.test";
    env.SITE_ARCHITECT_ACCESS_AUD = "fixture-aud";
    env.SITE_ARCHITECT_NATIVE_VPC_SERVICE_ID = "fixture-service";
  }
  const child = spawnSync(process.execPath, ["--experimental-strip-types", "--input-type=module", "-e",
    `import(${JSON.stringify(`file://${config}`)}).then(({default:c}) => console.log(JSON.stringify({name:c.worker.name,workersDev:c.worker.workersDev})))`],
  { env, encoding: "utf8" });
  if (child.status !== 0) throw new Error(child.stderr);
  return JSON.parse(child.stdout);
}

test("canary has a separate exact Worker name and is disabled by default", () => {
  assert.deepEqual(configuredWorker(undefined), { name: "alegria-site-architect-mcp", workersDev: false });
  assert.deepEqual(configuredWorker("canary"), { name: "alegria-site-architect-mcp-canary", workersDev: false });
  assert.deepEqual(configuredWorker("canary", true), { name: "alegria-site-architect-mcp-canary", workersDev: true });
  assert.throws(() => configuredWorker("unknown"), /Unknown siteArchitect MCP release channel/);
});
