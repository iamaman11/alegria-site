import type { McpServer } from "@modelcontextprotocol/server";
import { z } from "zod";
import type { VerifiedSubject, AdmissionService } from "./admission.js";
import {
  invokeNativeCommand, nativeResponseSchema, operationRefSchema, pureRecipeSchema,
  type NativeAction, type NativeResponse,
} from "./native.js";

export type NativeMcpEnv = {
  NATIVE_COMMAND?: AdmissionService;
  NATIVE_MCP_SIGNING_KEY_HEX?: string;
};

function output(result: NativeResponse) {
  return {
    content: [{ type: "text" as const, text: JSON.stringify(result) }],
    structuredContent: { schema_revision: 1, result },
    isError: ["invalid", "failed", "not_ready", "start_outcome_unknown", "unavailable"].includes(result.status),
  };
}

/** ChatGPT sees a fixed small tool surface, never one tool per owner route. */
export function registerNativeSiteArchitectTools(server: McpServer, subject: VerifiedSubject, env: NativeMcpEnv): void {
  const invoke = (action: NativeAction, requestId: string, args: Record<string, unknown>) =>
    invokeNativeCommand(env.NATIVE_COMMAND, subject, env.NATIVE_MCP_SIGNING_KEY_HEX, action, requestId, args).then(output);
  const newReadId = () => crypto.randomUUID();
  const resultOutput = z.strictObject({ schema_revision: z.literal(1), result: nativeResponseSchema });

  server.registerTool("site_architect_list_operations", {
    description: "List installed and unavailable versioned siteArchitect owner operations; actual installed readiness is authoritative. No execution.",
    inputSchema: z.strictObject({}), outputSchema: resultOutput,
    annotations: { readOnlyHint: true },
  }, async () => invoke("list_operations", newReadId(), {}));

  server.registerTool("site_architect_get_operation", {
    description: "Read the exact installed operation contract, input/output port schemas, owner and effects. No execution.",
    inputSchema: z.strictObject({ operation: operationRefSchema }), outputSchema: resultOutput,
    annotations: { readOnlyHint: true },
  }, async ({ operation }) => invoke("get_operation", newReadId(), { operation }));

  server.registerTool("site_architect_validate", {
    description: "Validate typed nodes, required ports, produced bindings, dependencies and installed capability without starting Temporal.",
    inputSchema: pureRecipeSchema, outputSchema: resultOutput,
    annotations: { readOnlyHint: true },
  }, async ({ steps }) => invoke("validate", newReadId(), { steps }));

  server.registerTool("site_architect_execute", {
    description: "Asynchronously start one installed pure operation through Temporal; returns a stable request UUID and Start outcome, never waits for the owner result. Reconcile uncertain outcomes with get_run; do not retry Start blindly.",
    inputSchema: z.strictObject({
      request_id: z.uuid(), operation: operationRefSchema,
      input: z.record(z.string(), z.json()),
    }), outputSchema: resultOutput,
    annotations: { readOnlyHint: false },
  }, async ({ request_id, operation, input }) => invoke("execute", request_id, { operation, input }));

  server.registerTool("site_architect_execute_dag", {
    description: "Asynchronously start a strict 1-64-node pure Temporal DAG with typed Produced port links, returning an immutable request UUID. Requires installed zero-effect owners; no SQL approval or grant.",
    inputSchema: pureRecipeSchema.extend({ request_id: z.uuid() }), outputSchema: resultOutput,
    annotations: { readOnlyHint: false },
  }, async ({ request_id, steps }) => invoke("execute_dag", request_id, { steps }));

  server.registerTool("site_architect_get_run", {
    description: "Read an exact Temporal parent run by request UUID, with verified server History, progress, typed receipt and failure distinctions. Never starts or retries a workflow.",
    inputSchema: z.strictObject({ request_id: z.uuid() }), outputSchema: resultOutput,
    annotations: { readOnlyHint: true },
  }, async ({ request_id }) => invoke("get_run", request_id, {}));

  server.registerTool("site_architect_cancel_run", {
    description: "Request cooperative cancellation of the exact native Temporal run. No arbitrary termination or OS command; independently inspect get_run after any uncertain result.",
    inputSchema: z.strictObject({ request_id: z.uuid() }), outputSchema: resultOutput,
    annotations: { readOnlyHint: false, destructiveHint: true },
  }, async ({ request_id }) => invoke("cancel_run", request_id, {}));

  server.registerTool("site_architect_diagnostics", {
    description: "Read native operator/Temporal/catalog readiness and bounded correlation diagnostics; never disclose credentials or infrastructure commands.",
    inputSchema: z.strictObject({}), outputSchema: resultOutput,
    annotations: { readOnlyHint: true },
  }, async () => invoke("diagnostics", newReadId(), {}));

  server.registerTool("site_architect_compare_runs", {
    description: "Compare two independently read completed Temporal run receipts by stable request UUID; no made-up owner attestation.",
    inputSchema: z.strictObject({ first_request_id: z.uuid(), second_request_id: z.uuid() }), outputSchema: resultOutput,
    annotations: { readOnlyHint: true },
  }, async ({ first_request_id, second_request_id }) => invoke("compare_runs", newReadId(), { first_request_id, second_request_id }));
}
