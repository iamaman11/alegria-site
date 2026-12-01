// Separate resource Worker; never alter alegria-seo-staging or its routes.
// The default configuration has no public route. Release requires a separate
// Access-protected MCP application with Managed OAuth and an email Allow rule.
import { bindings, defineConfig } from "cf/config";

const publicRelease = process.env.SITE_ARCHITECT_ENABLE_PUBLIC_MCP === "yes";
// An explicit canary is a different Worker and a different Access resource.
// Never overwrite the legacy MCP while native private readiness is unknown.
const releaseChannel = process.env.SITE_ARCHITECT_MCP_RELEASE_CHANNEL ?? "stable";
if (releaseChannel !== "stable" && releaseChannel !== "canary") {
  throw new Error("Unknown siteArchitect MCP release channel");
}
const canary = releaseChannel === "canary";
// Account and technical hostname are canonical for this project. A release
// cannot silently inherit another Cloudflare account or point at alegria.by.
const workerName = canary ? "alegria-site-architect-mcp-canary" : "alegria-site-architect-mcp";
const technicalMcpResourceUrl = `https://${workerName}.alegria-site.workers.dev/mcp`;
const accessIssuerUrl = process.env.SITE_ARCHITECT_ACCESS_ISSUER_URL;
const accessAud = process.env.SITE_ARCHITECT_ACCESS_AUD;
const nativeVpcServiceId = process.env.SITE_ARCHITECT_NATIVE_VPC_SERVICE_ID;

if (publicRelease && (!accessIssuerUrl || !accessAud || !nativeVpcServiceId)) {
  throw new Error("Public MCP requires Access issuer and AUD, and native private VPC Service");
}
if (publicRelease && !accessIssuerUrl?.startsWith("https://")) {
  throw new Error("Public MCP Access issuer must use HTTPS");
}

export default defineConfig({
  accountId: "78e5fcb3762c1473113d51838556da74",
  worker: {
    name: workerName,
    entrypoint: "./src/index.ts",
    compatibilityDate: "2026-11-27",
    compatibilityFlags: ["nodejs_compat"],
    workersDev: publicRelease,
    // Pilot operations must be traceable by request UUID without exposing
    // query-string material in Cloudflare's invocation diagnostics.
    observability: {
      enabled: true,
      redactQueryString: true,
      logs: { enabled: true, headSamplingRate: 1 },
      traces: { enabled: true, headSamplingRate: 1 },
    },
    env: {
      // Set only with Cloudflare's secret management; never committed as text.
      NATIVE_MCP_SIGNING_KEY_HEX: bindings.secret(),
      ACCESS_ALLOWED_EMAIL: bindings.secret(),
      ACCESS_AUD: accessAud ? bindings.text(accessAud) : undefined,
      ACCESS_ISSUER_URL: accessIssuerUrl ? bindings.text(accessIssuerUrl) : undefined,
      MCP_SERVER_URL: publicRelease ? bindings.text(technicalMcpResourceUrl) : undefined,
      NATIVE_COMMAND: nativeVpcServiceId
        ? bindings.vpcService({ id: nativeVpcServiceId })
        : undefined,
    },
  },
});
