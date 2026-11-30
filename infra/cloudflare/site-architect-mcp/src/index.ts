// Single-boundary MCP behind Cloudflare Access Managed OAuth. Access handles human
// sign-in; this Worker independently pins app audience and verified user.
import { McpServer } from "@modelcontextprotocol/server";
import { createMcpHandler } from "agents/mcp/server";
import { z } from "zod";
import packageInfo from "../package.json" with { type: "json" };
import { admitOneStep, executeInlinePureStep, previewInlinePureStep, readInstalledPureCatalog, readOneStepStatus, type VerifiedSubject } from "./admission.js";
import { verifiedAccessSubject } from "./access.js";
import { inlinePurePreviewToolOutputV1Schema, pureCatalogToolOutputV1Schema, startToolOutputV1Schema, statusToolOutputV1Schema } from "./wire.js";

// These opt-in bindings are intentionally omitted from the default (offline,
// non-public) config. The release gate must provision them before deployment;
// generated Env is inferred from cloudflare.config.ts by `cf workers types`.
function createServer(subject: VerifiedSubject, releaseEnv: Env) {
  const server = new McpServer({ name: "siteArchitect", version: packageInfo.version });

  server.registerTool(
    "site_architect_list_operations",
    {
      description: "Discover installed, pure, zero-effect Rust operations and their versioned input/output artifact schemas, from the native trusted owner catalog. Discovery is read-only, not Start authority.",
      inputSchema: z.object({}).strict(),
      outputSchema: pureCatalogToolOutputV1Schema,
    },
    async () => {
      const result = await readInstalledPureCatalog(
        releaseEnv.ONE_STEP_ADMISSION, subject, releaseEnv.ADMISSION_SIGNING_KEY_HEX,
      );
      return {
        content: [{ type: "text" as const, text: JSON.stringify(result) }],
        structuredContent: { schema_revision: 1, result },
        isError: result.status !== "available",
      };
    },
  );

  server.registerTool(
    "site_architect_prepare_one",
    {
      description: "Prepare an installed pure operation from a user-supplied JSON object. Binds exact operation and input bytes to the authenticated Access identity, and returns a candidate plan fingerprint. This is read-only authoring: owner ValidateOnly, SQL grant, Temporal Start and typed result are NOT performed.",
      inputSchema: z.strictObject({
        operation: z.strictObject({
          id: z.string().regex(/^[A-Za-z0-9._-]{1,128}$/),
          revision: z.number().int().min(1).max(4_294_967_295),
        }),
        input: z.record(z.string(), z.json()),
      }),
      outputSchema: inlinePurePreviewToolOutputV1Schema,
    },
    async ({ operation, input }) => {
      const result = await previewInlinePureStep(
        releaseEnv.ONE_STEP_ADMISSION, subject, operation, input,
        releaseEnv.ADMISSION_SIGNING_KEY_HEX,
      );
      return {
        content: [{ type: "text" as const, text: JSON.stringify(result) }],
        structuredContent: { schema_revision: 1, result },
        isError: result.status !== "candidate_only",
      };
    },
  );

  server.registerTool(
    "site_architect_run_one",
    {
      description: "Ask the private native operator to consume an already approved one-use SQL request. Never authorizes a new tenant, grant, source, budget or arbitrary group.",
      inputSchema: z.object({ request_id: z.uuid() }).strict(),
      outputSchema: startToolOutputV1Schema,
    },
    async ({ request_id }) => {
      const result = await admitOneStep(
        releaseEnv.ONE_STEP_ADMISSION,
        subject,
        request_id,
        releaseEnv.ADMISSION_SIGNING_KEY_HEX,
      );
      return {
        content: [{ type: "text" as const, text: JSON.stringify(result) }],
        structuredContent: { schema_revision: 1, result },
        isError: result.status !== "request_reserved",
      };
    },
  );

  server.registerTool(
    "site_architect_execute_one",
    {
      description: "Execute one exact Access-identity-bound, installed pure operation and JSON input under an independently issued one-use SQL grant for this request_id. No SQL approval, grant or business root is issued here. Only a reservation acknowledgement is returned; read exact Temporal History with site_architect_request_status. Requires explicit native opt-in.",
      inputSchema: z.strictObject({
        request_id: z.uuid(),
        operation: z.strictObject({
          id: z.string().regex(/^[A-Za-z0-9._-]{1,128}$/),
          revision: z.number().int().min(1).max(4_294_967_295),
        }),
        input: z.record(z.string(), z.json()),
      }),
      outputSchema: startToolOutputV1Schema,
    },
    async ({ request_id, operation, input }) => {
      const result = await executeInlinePureStep(
        releaseEnv.ONE_STEP_ADMISSION, subject, request_id, operation, input,
        releaseEnv.ADMISSION_SIGNING_KEY_HEX,
      );
      return {
        content: [{ type: "text" as const, text: JSON.stringify(result) }],
        structuredContent: { schema_revision: 1, result },
        isError: result.status !== "request_reserved",
      };
    },
  );

  server.registerTool(
    "site_architect_request_status",
    {
      description: "Read independent SQL grant and exact Temporal History status for one approved request_id, including a typed step observation when independently available. Read-only: never starts, retries, confirms, authorizes or attests provider effects.",
      inputSchema: z.object({ request_id: z.uuid() }).strict(),
      outputSchema: statusToolOutputV1Schema,
    },
    async ({ request_id }) => {
      const result = await readOneStepStatus(
        releaseEnv.ONE_STEP_ADMISSION,
        subject,
        request_id,
        releaseEnv.ADMISSION_SIGNING_KEY_HEX,
      );
      return {
        content: [{ type: "text" as const, text: JSON.stringify(result) }],
        structuredContent: { schema_revision: 1, result },
        isError: result.status !== "observed",
      };
    },
  );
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
    // Request-local factory: no mutable global identity and no second OAuth
    // server. Both Start scopes consume preexisting one-use SQL grants; neither
    // grants new authority or selects an uninstalled provider operation.
    // Both MCP wire generations pass through the Access check above on every
    // request. The older transport also uses the same request-local factory.
    const mcp = createMcpHandler(() => createServer(subject, runtimeEnv), { legacy: "stateless" });
    return mcp(request, runtimeEnv, ctx);
  },
};
