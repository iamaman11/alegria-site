import { inventorySelection } from "./site_inventory_view.ts";
import { previewRun } from "./site_plan_view.ts";
import { browse, diagnose, diagnosis, discovery, inspect, inspection } from "./operation_views.ts";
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
    description: "Discover installed operations. For the canonical task guide use {guide:'tasks'}, then {guide:'U02'}, then {guide:'S04'}. The guide distinguishes target design, exact catalog presence, route pin and declared start mode; it is not runtime or authorization evidence. Use get_operation and diagnostics for the exact observed revision. Guide cannot be mixed with filters. Search by words, common tasks in English or Russian (create site, изменить заголовок), or exact ID@revision such as planning.site_plan.author@1. Filter by owner, idempotency, accepts, produces or start_mode. pure needs no external effects, installed_policy requires a configured policy, unavailable has no native start. These modes describe the contract and do not verify runtime access. Use next_after as after with unchanged filters. Inspect a match with get_operation. Empty {} opens tasks. Use {full:true} only for the entire catalog. Check target_present before selecting a revision. Structural declarations grant no execution.",
    inputSchema: discovery, outputSchema: resultOutput,
    annotations: { readOnlyHint: true },
  }, async options => output(browse(await readOrDispatch("list_operations", newReadId(), {}), Object.keys(options).length ? options : {guide:"tasks"})));

  server.registerTool("site_architect_get_operation", {
    description: "Inspect an exact installed operation. Start with view=brief for task, example, required fields, rights and results. Omit view for the full contract and limits. For smaller replies choose view=inputs, outputs or failure. With inputs or outputs add port for just one schema, e.g. inputs and edits for planning.site_plan.author. Check effects and native_command_scope_path on inputs. Compatible ports match types only. Inspection grants no execution.",
    inputSchema: inspection, outputSchema: resultOutput,
    annotations: { readOnlyHint: true },
  }, async ({ operation, ...options }) =>
    output(inspect(await readOrDispatch("get_operation", newReadId(), { operation }), options)));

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
    description: "Start one independent installed operation through Temporal with valid typed input (including previously obtained exact artifacts). Use get_operation for the input shape and limits; owner_dto takes the input object directly, port_objects requires keys by port name. Monitoring projections with selection and observation require execute_dag with a produced observation in the same run. Effects require an installed policy. Check start_mode before execution. Keep the request UUID and inspect get_run for the outcome; do not retry an uncertain Start blindly.",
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
    description: "Read a run by request_id. Use view=diagnostics for progress and failures. After completion use view=outputs for typed output references, then output={step,port} for one original JSON text. Reuse its source directly as a saved input in another DAG. Independent execute uses step one_step. Use site_plan_step for page/link changes from planning.site_changes@1. For a planning preview omit commit. Add site_inventory={request_id,step,additional_pages?,links?} from planning.site_inventory.read to check URL conflicts and candidate cross-topic links ({from_page_key,to_page_key}) in observed inventory rows. Pass up to 15 additional_pages [{request_id,step}] in cursor order. Reads may be filtered or stale. No link writes. With no selector, read the full observed Temporal receipt. Owner effects remain independently unverified. target=schedule returns status, next times and recent occurrence IDs. archive_page={step,offset,limit} reads confirmed paid demand (1–250) or competitor (1–100) rows from History and the immutable receipt. No new Start, retry or charge.",
    inputSchema: nativePayloadSchemas.get_run.safeExtend({
      request_id: nativeRequestIdSchema,
      site_inventory: inventorySelection.optional(),
      site_plan_step: z.string().regex(/^[A-Za-z0-9_-]{1,64}$/).optional(),
    }).refine(args => !args.site_inventory || !!args.site_plan_step, "Inventory requires a plan view")
    .refine(args => !args.site_plan_step || !(args.view || args.target || args.archive_page || args.output),
      "Choose one run view"), outputSchema: resultOutput,
    annotations: { readOnlyHint: true },
  }, async ({ request_id, site_plan_step, site_inventory, ...selection }) => {
    const reply = await readOrDispatch("get_run", request_id,
      site_plan_step ? {output:{step:site_plan_step, port:"changes"}} : selection);
    if (!site_plan_step) return output(reply);
    if (!site_inventory || reply.status !== "observed" || reply.result.view !== "outputs")
      return output(previewRun(reply, site_plan_step));
    const readPage = ({request_id,step}:{request_id:string,step:string}) =>
      readOrDispatch("get_run", request_id, {output:{step,port:"output"}});
    const first = await readPage(site_inventory);
    const additional: NativeResponse[] = [];
    const refs = site_inventory.additional_pages ?? [];
    for (let i=0; i<refs.length; i+=4) {
      additional.push(...await Promise.all(refs.slice(i,i+4).map(readPage)));
    }
    return output(previewRun(reply, site_plan_step, {selection:site_inventory,reply:first,additional}));
  });

  server.registerTool("site_architect_cancel_run", {
    description: "Request cooperative cancellation of the exact native Temporal run. With target=schedule, pause future firings while preserving schedule history; already started runs are not canceled. No arbitrary termination or OS command; independently inspect get_run after any uncertain result.",
    inputSchema: nativePayloadSchemas.cancel_run.extend({ request_id: nativeRequestIdSchema }), outputSchema: resultOutput,
    annotations: { readOnlyHint: false, destructiveHint: true },
  }, async ({ request_id, target }) => invoke("cancel_run", request_id,
    target === undefined ? {} : { target }));

  server.registerTool("site_architect_diagnostics", {
    description: "Use {} to check the catalog, Temporal and effect policy configuration before execution. A configured policy still evaluates each request. Use {operation} for input shape, compatible producers and consumers, start mode and missing evidence. Use {request_id} to trace a run. Run failure_context includes input producers, dependent steps from the plan and known edit paths. For planning.page_route.read or commit, check the published route prerequisite even if the shared owner reports knowledge.schema.admission_denied. One read only. The reply names the underlying diagnostics, get_operation or get_run action. Read time is not execution duration. No Start, retry or effect verification.",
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
