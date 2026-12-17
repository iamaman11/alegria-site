// Read-only product navigation over the canonical, reviewed Rust matrix.
// The Worker adds only authenticated catalog observations; a target is never a route.
import matrix from "../../../../app/rust/crates/seo_application/src/site_architect/site_architect_action_matrix_v1.json" with { type: "json" };

import { z } from "zod";
import { operationKey, type OperationRef } from "./native.ts";

const strings = z.array(z.string());
const taskSchema = z.strictObject({name: z.string(), outcome: z.string()});
const targetOperationSchema = z.strictObject({
  mode: z.string(), owner: z.string(), effect: z.string(), authority: z.string(),
  sources: strings, readback: strings,
  ports: z.strictObject({input: z.string(), output: z.string(), failure: z.string()}).optional(),
});
const resolutionSchema = z.strictObject({basis: z.string(), decision: z.string(), negative: z.string(), evidence: strings});
const targetSchema = z.strictObject({
  name: z.string(), tasks: strings, stage: z.number().int(), intent: z.string(), effect: z.string(),
  acceptance: z.string(), input_basis: z.strictObject({from_actions: strings, example: z.string()}),
  gap: z.boolean().optional(), operations: z.record(z.string(), targetOperationSchema),
  resolution: resolutionSchema.optional(),
});
const assessmentSchema = z.strictObject({
  number: z.number().int(), stage: z.number().int(), decision: z.string(), actions: strings,
  user: z.string(), check: z.string(), successors: strings.optional(),
});
const proposalSchema = z.strictObject({name: z.string(), actions: strings, change: z.string(), scope: z.string()});
const reviewSchema = z.object({
  final_count: z.number().int().nonnegative(), tasks: z.record(z.string(), taskSchema),
  actions: z.record(z.string(), targetSchema), contracts: z.record(z.string(), assessmentSchema),
  proposals: z.record(z.string(), proposalSchema),
});
const review = reviewSchema.parse(matrix.product_review);

type Task = z.infer<typeof taskSchema>;
type TargetOperation = z.infer<typeof targetOperationSchema>;
type Resolution = z.infer<typeof resolutionSchema>;
type Target = z.infer<typeof targetSchema>;
type Assessment = z.infer<typeof assessmentSchema>;
type Proposal = z.infer<typeof proposalSchema>;

export type CatalogObservation = {
  operation: OperationRef; owner: string; effects: string[];
  contract_hash: string; owner_schema_hash: string | null;
  route: "pinned_in_trusted_catalog" | "not_present" | "not_assessed";
  start_mode: "pure" | "installed_policy" | "unavailable" | "not_assessed";
  runtime: "not_assessed";
};

function targetSummary({operations: _operations, resolution: _resolution, ...target}: Target) {
  return {...target, gap: target.gap ?? false};
}

type Observation = {catalog_presence: "declared" | "not_in_catalog"; observed: CatalogObservation | null};
type ProductGuide = {
  view: "product_guide"; status: "product_review_only"; selection: string;
  final_count: number; execution: "not_started"; readiness: string;
  tasks: Record<string, Task>;
  targets: Record<string, ReturnType<typeof targetSummary>>;
  resolution: Resolution | null;
  final_operations: Record<string, {design: TargetOperation} & Observation>;
  related_contracts: Record<string, {assessment: Assessment} & Observation>;
  proposals: Record<string, Proposal>;
  next_action: string;
};
function guideBase(selection: string): ProductGuide {
  return {
    view: "product_guide", status: "product_review_only", selection,
    final_count: review.final_count, execution: "not_started",
    readiness: "declarations_only; live_temporal_owner_and_history_not_assessed",
    tasks: {}, targets: {}, resolution: null, final_operations: {}, related_contracts: {},
    proposals: {}, next_action: "",
  };
}

export function taskGuide(selection: string): ProductGuide | undefined {
  const base = guideBase(selection);
  if (selection === "tasks") {
    return {...base, tasks: review.tasks, next_action: "select_task_code_in_guide"};
  }
  if (Object.hasOwn(review.tasks, selection)) {
    const task = review.tasks[selection]!;
    return {...base, tasks: {[selection]: task},
      targets: Object.fromEntries(Object.entries(review.actions)
        .filter(([,target]) => target.tasks.includes(selection))
        .map(([id,target]) => [id, targetSummary(target)])),
      next_action: "select_target_code_in_guide"};
  }
}

export function productGuide(selection: string, catalog: ReadonlyMap<string, CatalogObservation>): ProductGuide | undefined {
  const local = taskGuide(selection);
  if (local) return local;
  if (!Object.hasOwn(review.actions, selection)) return undefined;
  const base = guideBase(selection);
  const target = review.actions[selection]!;
  // Exact ID@revision joins only. Missing target revisions stay missing even
  // when a predecessor is installed. No claim of live access or acceptance.
  const observe = (reference: string): Observation => {
    const observed = catalog.get(reference);
    return observed ? {catalog_presence: "declared", observed}
      : {catalog_presence: "not_in_catalog", observed: null};
  };
  return {...base, targets: {[selection]: targetSummary(target)},
    resolution: target.resolution ?? null,
    final_operations: Object.fromEntries(Object.entries(target.operations)
      .map(([reference, design]) => [reference, {design, ...observe(reference)}])),
    related_contracts: Object.fromEntries(Object.entries(review.contracts)
      .filter(([,assessment]) => assessment.actions.includes(selection))
      .map(([reference, assessment]) => [reference, {assessment, ...observe(reference)}])),
    proposals: Object.fromEntries(Object.entries(review.proposals)
      .filter(([,proposal]) => proposal.actions.includes(selection))),
    next_action: Object.keys(target.operations).some(reference => catalog.has(reference))
      ? "inspect_exact_declared_revision_with_get_operation_then_check_diagnostics"
      : "target_revision_not_in_catalog_do_not_substitute",
  };
}

// Derived once from the same user-task matrix as the guide. Never use the
// largest numeric revision as a proxy for the reviewed contract.
const targets = new Map(Object.entries(review.actions).flatMap(([code, action]) =>
  Object.entries(action.operations).map(([ref, operation]) =>
    [ref.split("@")[0]!, {code, ref, action, operation}] as const)));

export function intended(id: string) { return targets.get(id); }

export function taskCard(ref: OperationRef) {
  const target = intended(ref.id);
  if (!target || target.ref !== operationKey(ref)) return undefined;
  const {code, action, operation} = target;
  return { action:code, task:action.name, example:action.input_basis.example,
    outcome:action.acceptance, authority:operation.authority, readback:operation.readback,
    inputs_from:action.input_basis.from_actions };
}
