// Cloudflare hosts the single authenticated MCP surface. Only the installed
// native siteArchitect operator compiles and executes Temporal operations.
import { McpServer } from "@modelcontextprotocol/server";
import { createMcpHandler } from "agents/mcp/server";
import packageInfo from "../package.json" with { type: "json" };
import { verifiedAccessSubject } from "./access.js";
import { registerNativeSiteArchitectTools } from "./native_tools.js";

export default {
  async fetch(request: Request, runtimeEnv: Env, ctx: ExecutionContext): Promise<Response> {
    const url = new URL(request.url);
    if (`${url.origin}${url.pathname}` !== runtimeEnv.MCP_SERVER_URL) {
      return new Response("Not found", { status: 404 });
    }
    // Transport authentication is independent of every individual pure
    // execution. No business approval, one-use SQL grant or user-selected
    // Task Queue is accepted from a model parameter.
    const subject = await verifiedAccessSubject(ctx.access, {
      aud: runtimeEnv.ACCESS_AUD,
      allowedEmail: runtimeEnv.ACCESS_ALLOWED_EMAIL,
      issuer: runtimeEnv.ACCESS_ISSUER_URL,
      resource: runtimeEnv.MCP_SERVER_URL,
    });
    if (!subject) return new Response("Authenticated MCP caller required", { status: 403 });
    const handler = createMcpHandler(() => {
      const server = new McpServer({ name: "siteArchitect", version: packageInfo.version });
      registerNativeSiteArchitectTools(server, subject, runtimeEnv);
      return server;
    }, { legacy: "stateless" });
    return handler(request, runtimeEnv, ctx);
  },
} satisfies ExportedHandler<Env>;
