import { z } from "zod";
import type { VerifiedSubject } from "./admission.ts";
import { operationKey, outputRow, outputView, sameOperation, type NativePayload, type NativeResponse } from "./native.ts";
import { identity, reference, type Locator, type ResultLocator } from "./work_contracts.ts";
import { overviewPage } from "./work_results.ts";

export type RunReader = (id: string, args: NativePayload<"get_run">) => Promise<NativeResponse>;
type RunReply = Extract<NativeResponse, { result: unknown }>;
type OutputRow = z.infer<typeof outputRow>;
type OutputChoice = { step?: string | undefined; port?: string | undefined };
const selectedRow = outputRow.required({ json_text: true, result_ref: true });
export type SelectedOutput = { row: z.infer<typeof selectedRow>; doc: unknown; selected: RunReply };

export function refusal(request_id: string, code: string, action: "get_run" | "execute"): NativeResponse {
  return { schema_revision: 1, action, request_id, status: "invalid", code: "invalid_payload",
    diagnostic: { stage: "work_selection", code, next_action: "inspect_authorized_result_and_choose_one_compatible_step" } };
}

// A projection may hide or filter rows. Positions are assigned by the stored
// output and remain stable across sessions and across projections of that page.
export function selectAttempt(doc: unknown, number: number, scope?: Locator) {
  const page = overviewPage.safeParse(doc);
  if (!page.success) return { kind: "invalid_overview" } as const;
  if (scope && !sameScope(scope, page.data.request)) return { kind: "incompatible_work_scope" } as const;
  const attempt = page.data.attempts[number - 1];
  if (!attempt) return { kind: "unavailable_attempt" } as const;
  if (scope && (attempt.revoked || attempt.expired)) return { kind: "stale_attempt" } as const;
  return { kind: "selected", id: attempt.request_id } as const;
}

function sameScope(target: Locator, other: Locator | { site_key: string; topic_key: string }) {
  return typeof target === "string" || typeof other === "string" || "lookup" in target || "lookup" in other
    || (target.site_key === other.site_key && target.topic_key === other.topic_key);
}

export function selectOutput(outputs: readonly OutputRow[], {step, port}: OutputChoice) {
  const candidates = outputs.filter(row => (!step || row.source.step === step) && (!port || row.source.port === port));
  const [row, second] = candidates;
  if (!row || second) return { kind: "select_single_output" } as const;
  return { kind: "selected", row } as const;
}

type OutputRead = ({ kind: "selected" } & SelectedOutput)
  | { kind: "unavailable"; reply: NativeResponse }
  | { kind: "select_single_output" | "inconsistent_output" };

export async function readOne(read: RunReader, id: string, choice: OutputChoice = {}): Promise<OutputRead> {
  const overview = await read(id, { view: "outputs" });
  if (overview.status !== "observed" || overview.result.view === "diagnostics") return { kind: "unavailable", reply: overview };
  const list = outputView.safeParse(overview.result);
  if (!list.success || overview.request_id !== id || list.data.request_id !== id)
    return { kind: "inconsistent_output" };
  const choiceResult = selectOutput(list.data.outputs, choice);
  if (choiceResult.kind !== "selected") return choiceResult;
  const item = choiceResult.row;
  const { step, port } = item.source;
  const selected = await read(id, { output: { step, port } });
  if (selected.status !== "observed" || selected.result.view === "diagnostics") return { kind: "unavailable", reply: selected };
  const page = outputView.safeParse(selected.result);
  if (!page.success || selected.request_id !== id || page.data.request_id !== id || page.data.outputs.length !== 1
    || page.data.parent_workflow_run_id !== list.data.parent_workflow_run_id)
    return { kind: "inconsistent_output" };
  const detail = selectedRow.safeParse(page.data.outputs[0]);
  if (!detail.success) return { kind: "inconsistent_output" };
  const row = detail.data;
  if (item.source.request_id !== id || row.source.request_id !== id || row.source.step !== step || row.source.port !== port
    || !sameOperation(row.operation, item.operation) || !sameOperation(row.schema, item.schema)
    || row.byte_length !== item.byte_length) return { kind: "inconsistent_output" };
  try {
    const doc: unknown = JSON.parse(row.json_text);
    return { kind: "selected", row, doc, selected };
  } catch {
    return { kind: "inconsistent_output" };
  }
}

export async function resolveRun(read: RunReader, subject: VerifiedSubject, ref: ResultLocator, target?: Locator) {
  const selected = reference(ref);
  switch (selected.kind) {
    case "uuid": return { kind: "selected", id: selected.id } as const;
    case "lookup": return { kind: "selected", id: await identity(subject, {lookup: selected.name}) } as const;
    case "named": return target && !sameScope(target, selected.name)
      ? { kind: "incompatible_work_scope" } as const
      : { kind: "selected", id: await identity(subject, selected.name) } as const;
    case "position": return resolvePosition(read, subject, selected, target);
  }
}

async function resolvePosition(read: RunReader, subject: VerifiedSubject,
  {overview, number}: {overview: Locator; number: number}, target?: Locator) {
  if (target && !sameScope(target, overview)) return { kind: "incompatible_work_scope" } as const;
  const found = await readOne(read, await identity(subject, overview));
  switch (found.kind) {
    case "selected":
      return operationKey(found.row.operation) === "site.state.read@2"
        ? selectAttempt(found.doc, number, target) : { kind: "invalid_overview" } as const;
    case "unavailable": return found;
    case "select_single_output":
    case "inconsistent_output": return found;
  }
}
