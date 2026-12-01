import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import test from "node:test";

const config = new URL("../cloudflare.config.ts", import.meta.url).pathname;

type WorkerSnapshot = {
  name: string;
  workersDev: boolean;
  observability: { enabled: boolean; redactQueryString: boolean;
    logs: { enabled: boolean; headSamplingRate: number };
    traces: { enabled: boolean; headSamplingRate: number } };
};

function configuredWorker(channel: string | undefined, release = false): WorkerSnapshot {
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
    `import(${JSON.stringify(`file://${config}`)}).then(({default:c}) => console.log(JSON.stringify({name:c.worker.name,workersDev:c.worker.workersDev,observability:c.worker.observability})))`],
  { env, encoding: "utf8" });
  if (child.status !== 0) throw new Error(child.stderr);
  return JSON.parse(child.stdout);
}

test("canary has a separate exact Worker name and is disabled by default", () => {
  const stable = configuredWorker(undefined);
  const canary = configuredWorker("canary");
  const publishedCanary = configuredWorker("canary", true);
  assert.equal(stable.name, "alegria-site-architect-mcp");
  assert.equal(stable.workersDev, false);
  assert.equal(canary.name, "alegria-site-architect-mcp-canary");
  assert.equal(canary.workersDev, false);
  assert.equal(publishedCanary.name, "alegria-site-architect-mcp-canary");
  assert.equal(publishedCanary.workersDev, true);
  assert.deepEqual(canary.observability, {
    enabled: true, redactQueryString: true,
    logs: { enabled: true, headSamplingRate: 1 },
    traces: { enabled: true, headSamplingRate: 1 },
  });
  assert.throws(() => configuredWorker("unknown"), /Unknown siteArchitect MCP release channel/);
});
