import { previewRun } from "./site_plan_view.ts";
import { browse, diagnose, diagnosis, discovery } from "./operation_views.ts";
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
  const readOrDispatch = <A extends NativeAction>(action: A, requestId: string, args: NativePayload<A>) =>
    invokeNativeCommand(env.NATIVE_COMMAND, subject, env.NATIVE_MCP_SIGNING_KEY_HEX, action, requestId, args);
  const invoke = <A extends NativeAction>(action: A, requestId: string, args: NativePayload<A>) =>
    readOrDispatch(action, requestId, args).then(output);
  const newReadId = () => crypto.randomUUID();
  const resultOutput = z.strictObject({ schema_revision: z.literal(1), result: nativeResponseSchema });

  server.registerTool("site_architect_list_operations", {
    description: "Discover installed operations. Search by words or exact ID@revision, e.g. planning.site_plan.author@1. Filter by owner, idempotency, accepts, produces or start_mode. pure needs no external effects, installed_policy requires a configured policy, unavailable has no native start. These modes describe the contract and do not verify runtime access. Use next_after as after with unchanged filters. Inspect a match with get_operation. Empty {} returns the full legacy view. Structural declarations grant no execution.",
    inputSchema: discovery, outputSchema: resultOutput,
    annotations: { readOnlyHint: true },
  }, async options => output(browse(await readOrDispatch("list_operations", newReadId(), {}), options)));

  server.registerTool("site_architect_get_operation", {
    description: "Inspect one operation to learn its purpose, exact installed input/output ports, typed schemas and limits. Use the returned business types, not provider IDs or database commands. Inspection is read-only and does not attest execution readiness.",
    inputSchema: nativePayloadSchemas.get_operation, outputSchema: resultOutput,
    annotations: { readOnlyHint: true },
  }, async ({ operation }) => invoke("get_operation", newReadId(), { operation }));

  server.registerTool("site_architect_validate", {
    description: "Validate installed plan structure and declared effects (default), or start pure owner-only validation with mode=owners and a caller-generated request UUID. Saved inputs read completed History and check the exact output schema. Owner validation runs only ValidateOnly Children; Produced inputs remain deferred. Read the report with get_run. Optional schedule supplies caller-selected once, interval, or calendar timing for structural validation only; no schedule is created and calendar matching is not yet attested. Never executes business operations.",
    inputSchema: nativePayloadSchemas.validate.extend({ request_id: nativeRequestIdSchema.optional() })
      .refine(args => args.mode !== "owners" || args.request_id !== undefined,
        "owner validation requires a stable request UUID")
      .refine(args => args.mode !== "owners" || args.schedule === undefined,
        "schedule timing is only supported with structural validation"),
    outputSchema: resultOutput,
    annotations: { readOnlyHint: false },
  }, async ({ steps, mode, schedule, request_id }) => invoke("validate", request_id ?? newReadId(),
    { steps, ...(mode === undefined ? {} : { mode }), ...(schedule === undefined ? {} : { schedule }) }));

  server.registerTool("site_architect_execute", {
    description: "Start one independent installed operation through Temporal with valid typed input (including previously obtained exact artifacts). Use get_operation for the input shape and limits; multiple inputs are keyed by port name. Effects require an installed policy. Check start_mode before execution. Keep the request UUID and inspect get_run for the outcome; do not retry an uncertain Start blindly.",
    inputSchema: nativePayloadSchemas.execute.extend({ request_id: nativeRequestIdSchema }), outputSchema: resultOutput,
    annotations: { readOnlyHint: false },
  }, async ({ request_id, operation, input }) => invoke("execute", request_id, { operation, input }));

  server.registerTool("site_architect_execute_dag", {
    description: "Compose 1-64 independent operations through Temporal. Use {kind:'produced',step,port} within this run. Reuse an exact completed output with {kind:'saved',request_id,step,port} from a previous run (one_step for independent execute). It becomes an external input under the new run's policy. Do not copy intermediate artifacts into the chat or implement owner-to-owner calls. For graph analysis, prepare the required site/topic/knowledge/page inventory, materialize it, and bind its revision to the chosen analysis in one DAG when needed; reuse an exact existing revision for independent analysis. This is an example, not a mandatory recipe. Effects require an installed policy. Check start_mode before execution. Optional schedule creates a native Temporal Schedule with caller-defined timing; every firing is a fresh ordinary policy-bound run. Inspect with get_run target=schedule using the same stable request UUID. Resume an existing paused schedule using only request_id, target=schedule and control=resume; this does not replace timing or recipe. To change only the timing of a paused, idle schedule, use the same request_id, target=schedule, control=update and the new schedule timing. The schedule remains paused; resume explicitly. Historical occurrences remain readable.",
    inputSchema: nativePayloadSchemas.execute_dag.safeExtend({ request_id: nativeRequestIdSchema }), outputSchema: resultOutput,
    annotations: { readOnlyHint: false },
  }, async ({ request_id, steps, schedule, target, control }) => invoke("execute_dag", request_id,
    target === "schedule" ? { target, control, ...(schedule === undefined ? {} : { schedule }) }
      : { steps, ...(schedule === undefined ? {} : { schedule }) }));

  server.registerTool("site_architect_get_run", {
    description: "Use site_plan_step with an exact step ID (one_step for independent execute) to display page and link changes from a completed planning.site_changes@1 result. For a preview, first run only planning.site_plan.read and planning.site_plan.author without commit. With view=diagnostics read only a compact plan trace, observed time span and failures. Otherwise read the exact Temporal parent History and observed status by request UUID, including progress, observed failed operation/phase and safe owner diagnostic code/location when available, and observed receipt. Owner receipt is not independently verified. With target=schedule, inspect the saved schedule, paused state, next times and recent occurrence request IDs. Read each occurrence as an ordinary run. With archive_page={step,offset,limit}, read a verified page from an existing completed keyword-demand or competitor result (one_step for independent execute; exact step ID for a recipe). Limit 1–250 for demand and 1–100 for competitors; offset is relative to already returned paid rows. Checks exact History and immutable paid receipt, never starts or pays again. Never starts or retries.",
    inputSchema: nativePayloadSchemas.get_run.safeExtend({
      request_id: nativeRequestIdSchema,
      site_plan_step: z.string().regex(/^[A-Za-z0-9_-]{1,64}$/).optional(),
    }).refine(args => !args.site_plan_step || !(args.view || args.target || args.archive_page),
      "Choose one run view"), outputSchema: resultOutput,
    annotations: { readOnlyHint: true },
  }, async ({ request_id, target, archive_page, view, site_plan_step }) => {
    const reply = await readOrDispatch("get_run", request_id, view ? { view } : {
      ...(target === undefined ? {} : { target }), ...(archive_page === undefined ? {} : { archive_page }),
    });
    return output(site_plan_step ? previewRun(reply, site_plan_step) : reply);
  });

  server.registerTool("site_architect_cancel_run", {
    description: "Request cooperative cancellation of the exact native Temporal run. With target=schedule, pause future firings while preserving schedule history; already started runs are not canceled. No arbitrary termination or OS command; independently inspect get_run after any uncertain result.",
    inputSchema: nativePayloadSchemas.cancel_run.extend({ request_id: nativeRequestIdSchema }), outputSchema: resultOutput,
    annotations: { readOnlyHint: false, destructiveHint: true },
  }, async ({ request_id, target }) => invoke("cancel_run", request_id,
    target === undefined ? {} : { target }));

  server.registerTool("site_architect_diagnostics", {
    description: "Use {} to check the catalog, Temporal and effect policy configuration before execution. A configured policy still evaluates each request. Inspect an exact operation with {operation} or trace a run with {request_id}. Run failure_context includes input producers, dependent steps from the plan and known edit paths. For planning.page_route.read or commit, check the published route prerequisite even if the shared owner reports knowledge.schema.admission_denied. One read only. The reply names the underlying diagnostics, get_operation or get_run action. Read time is not execution duration. No Start, retry or effect verification.",
    inputSchema: diagnosis, outputSchema: resultOutput,
    annotations: { readOnlyHint: true },
  }, async ({ operation, request_id }) => {
    const started = Date.now();
    const reply = operation ? await readOrDispatch("get_operation", newReadId(), { operation })
      : request_id ? await readOrDispatch("get_run", request_id, { view: "diagnostics" })
      : await readOrDispatch("diagnostics", newReadId(), {});
    return output(diagnose(reply, Date.now() - started));
  });

  server.registerTool("site_architect_compare_runs", {
    description: "Compare independently read completed parent Histories by exact plan hash and observed output bytes/schemas, not run-specific owner receipts. No owner attestation.",
    inputSchema: nativePayloadSchemas.compare_runs, outputSchema: resultOutput,
    annotations: { readOnlyHint: true },
  }, async ({ first_request_id, second_request_id }) => invoke("compare_runs", newReadId(), { first_request_id, second_request_id }));
}
