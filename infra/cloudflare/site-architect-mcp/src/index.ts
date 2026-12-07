// Single-boundary MCP behind Cloudflare Access Managed OAuth. Access handles human
// sign-in; this Worker independently pins app audience and verified user.
import { McpServer } from "@modelcontextprotocol/server";
import { createMcpHandler } from "agents/mcp/server";
import packageInfo from "../package.json" with { type: "json" };
import type { VerifiedSubject } from "./admission.js";
import { verifiedAccessSubject } from "./access.js";
import { registerNativeSiteArchitectTools } from "./native_tools.js";

function createServer(subject: VerifiedSubject, releaseEnv: Env) {
  const server = new McpServer({ name: "siteArchitect", version: packageInfo.version });
  registerNativeSiteArchitectTools(server, subject, {
    NATIVE_COMMAND: releaseEnv.NATIVE_COMMAND,
    NATIVE_MCP_SIGNING_KEY_HEX: releaseEnv.NATIVE_MCP_SIGNING_KEY_HEX,
  });
  return server;
}

export default {
  async fetch(request: Request, runtimeEnv: Env, ctx: ExecutionContext): Promise<Response> {
    // Managed OAuth is enabled on the single Access application covering this
    // exact URL. Never accept the same signed-in user on another resource URL.
    const url = new URL(request.url);
    if (`${url.origin}${url.pathname}` !== runtimeEnv.MCP_SERVER_URL) {
      return new Response("Not found", { status: 404 });
    }
    const subject = await verifiedAccessSubject(ctx.access, {
      aud: runtimeEnv.ACCESS_AUD,
      allowedEmail: runtimeEnv.ACCESS_ALLOWED_EMAIL,
      issuer: runtimeEnv.ACCESS_ISSUER_URL,
      resource: runtimeEnv.MCP_SERVER_URL,
    });
    if (!subject) {
      return new Response("Access identity required", { status: 403 });
    }
    // Request-local factory: no mutable global identity or second OAuth
    // server. Native pure execution does not issue SQL grants or authorize effects.
    // Both MCP wire generations pass through the Access check above on every
    // request. The older transport also uses the same request-local factory.
    const mcp = createMcpHandler(() => createServer(subject, runtimeEnv), { legacy: "stateless" });
    return mcp(request, runtimeEnv, ctx);
  },
};
