import type { McpServer } from "@modelcontextprotocol/server";
import { z } from "zod";
import type { VerifiedSubject, AdmissionService } from "./admission.js";
import {
  invokeNativeCommand, nativePayloadSchemas, nativeRequestIdSchema, nativeResponseSchema,
  type NativeAction, type NativePayload, type NativeResponse,
} from "./native.js";

export type NativeMcpEnv = {
  NATIVE_COMMAND: AdmissionService | undefined;
  NATIVE_MCP_SIGNING_KEY_HEX: string | undefined;
};

function output(result: NativeResponse) {
  return {
    content: [{ type: "text" as const, text: JSON.stringify(result) }],
    structuredContent: { schema_revision: 1, result },
    isError: ["invalid", "not_ready", "start_outcome_unknown", "unavailable"].includes(result.status),
  };
}

/** ChatGPT sees a fixed small tool surface, never one tool per owner route. */
export function registerNativeSiteArchitectTools(server: McpServer, subject: VerifiedSubject, env: NativeMcpEnv): void {
  const invoke = <A extends NativeAction>(action: A, requestId: string, args: NativePayload<A>) =>
    invokeNativeCommand(env.NATIVE_COMMAND, subject, env.NATIVE_MCP_SIGNING_KEY_HEX, action, requestId, args).then(output);
  const newReadId = () => crypto.randomUUID();
  const resultOutput = z.strictObject({ schema_revision: z.literal(1), result: nativeResponseSchema });

  server.registerTool("site_architect_list_operations", {
    description: "List versioned operations from the installed catalog, with structural contract/readiness evidence only. Execution uses installed contracts and, for migrated effects, the installed policy; catalog discovery itself grants nothing.",
    inputSchema: nativePayloadSchemas.list_operations, outputSchema: resultOutput,
    annotations: { readOnlyHint: true },
  }, async () => invoke("list_operations", newReadId(), {}));

  server.registerTool("site_architect_get_operation", {
    description: "Read the exact installed operation contract, pinned Input/Output/Failure descriptors, native input shape, byte budgets and structural port compatibility. No execution or owner runtime attestation.",
    inputSchema: nativePayloadSchemas.get_operation, outputSchema: resultOutput,
    annotations: { readOnlyHint: true },
  }, async ({ operation }) => invoke("get_operation", newReadId(), { operation }));

  server.registerTool("site_architect_validate", {
    description: "Validate installed plan structure and declared effects (default), or start pure owner-only validation with mode=owners and a caller-generated request UUID. Owner validation runs only ValidateOnly Children; Produced inputs remain deferred. Read the report with get_run. Never executes business operations.",
    inputSchema: nativePayloadSchemas.validate.extend({ request_id: nativeRequestIdSchema.optional() })
      .refine(args => args.mode !== "owners" || args.request_id !== undefined,
        "owner validation requires a stable request UUID"),
    outputSchema: resultOutput,
    annotations: { readOnlyHint: false },
  }, async ({ steps, mode, request_id }) => invoke("validate", request_id ?? newReadId(),
    mode === undefined ? { steps } : { steps, mode }));

  server.registerTool("site_architect_execute", {
    description: "Asynchronously start one installed operation through Temporal. Use get_operation for the native input shape and byte budgets; multiple inputs are keyed by port name. Pure operations need no policy call; migrated effects use installed policy. Returns a stable request UUID and Start outcome. Reconcile uncertain outcomes with get_run; do not retry Start blindly.",
    inputSchema: nativePayloadSchemas.execute.extend({ request_id: nativeRequestIdSchema }), outputSchema: resultOutput,
    annotations: { readOnlyHint: false },
  }, async ({ request_id, operation, input }) => invoke("execute", request_id, { operation, input }));

  server.registerTool("site_architect_execute_dag", {
    description: "Asynchronously start a strict 1-64-node Temporal DAG with typed Produced port links, returning an immutable request UUID. Installed policy is applied automatically for supported effects; no manual approval or grant. Owner-specific port availability is described by the installed contracts.",
    inputSchema: nativePayloadSchemas.execute_dag.extend({ request_id: nativeRequestIdSchema }), outputSchema: resultOutput,
    annotations: { readOnlyHint: false },
  }, async ({ request_id, steps }) => invoke("execute_dag", request_id, { steps }));

  server.registerTool("site_architect_get_run", {
    description: "Read the exact Temporal parent History and observed status by request UUID, including progress and observed receipt. Owner receipt is not independently verified. Never starts or retries.",
    inputSchema: nativePayloadSchemas.get_run.extend({ request_id: nativeRequestIdSchema }), outputSchema: resultOutput,
    annotations: { readOnlyHint: true },
  }, async ({ request_id }) => invoke("get_run", request_id, {}));

  server.registerTool("site_architect_cancel_run", {
    description: "Request cooperative cancellation of the exact native Temporal run. No arbitrary termination or OS command; independently inspect get_run after any uncertain result.",
    inputSchema: nativePayloadSchemas.cancel_run.extend({ request_id: nativeRequestIdSchema }), outputSchema: resultOutput,
    annotations: { readOnlyHint: false, destructiveHint: true },
  }, async ({ request_id }) => invoke("cancel_run", request_id, {}));

  server.registerTool("site_architect_diagnostics", {
    description: "Read native operator/Temporal/catalog readiness and bounded correlation diagnostics; never disclose credentials or infrastructure commands.",
    inputSchema: nativePayloadSchemas.diagnostics, outputSchema: resultOutput,
    annotations: { readOnlyHint: true },
  }, async () => invoke("diagnostics", newReadId(), {}));

  server.registerTool("site_architect_compare_runs", {
    description: "Compare independently read completed parent Histories by exact plan hash and observed output bytes/schemas, not run-specific owner receipts. No owner attestation.",
    inputSchema: nativePayloadSchemas.compare_runs, outputSchema: resultOutput,
    annotations: { readOnlyHint: true },
  }, async ({ first_request_id, second_request_id }) => invoke("compare_runs", newReadId(), { first_request_id, second_request_id }));
}
