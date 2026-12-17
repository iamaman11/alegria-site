import type { VerifiedSubject } from "./admission.ts";
import { operationKey, type NativePayload, type NativeResponse } from "./native.ts";
import { identity, workFields, workName, type ExecuteWork } from "./work_contracts.ts";
import { bindPrevious, shortForm, shortInput } from "./work_input.ts";
import { readOne, refusal, resolveRun, type RunReader } from "./work_selection.ts";

type Execution = { kind: "ready"; id: string; payload: NativePayload<"execute"> }
  | { kind: "refused"; reply: NativeResponse };

// Prepare once using only authorized reads. The caller dispatches the resulting
// command once. An unknown write outcome never re-enters this function.
export async function prepareExecution(read: RunReader, subject: VerifiedSubject,
  {request_id: work, operation, input, short, previous}: ExecuteWork, now: number): Promise<Execution> {
  const id = await identity(subject, work);
  const reject = (code: string): Execution => ({ kind: "refused", reply: refusal(id, code, "execute") });
  if (typeof work !== "string" && "lookup" in work && (!short ||
    shortForm(operation) !== "list")) return reject("lookup_only");
  let args = short ? shortInput(operation, input, work) : input;
  if (!args) return reject("unsupported_short_input");
  if (previous) {
    // Crawl bytes bind tenant and seed, but have no site/topic label. A bare
    // UUID cannot prove it belongs to a named destination's site and topic.
    if (operationKey(operation) === "web.site.crawl@2" && workName(work) && typeof previous.run === "string")
      return reject("select_crawl_by_work_name_or_overview");
    const prior = await resolveRun(read, subject, previous.run, work);
    if (prior.kind === "unavailable") {
      return reject("prior_output_not_confirmed");
    }
    if (prior.kind !== "selected") return reject(prior.kind);
    if (prior.id === id) return reject("incompatible_work_scope");
    const found = await readOne(read, prior.id, previous);
    switch (found.kind) {
      case "selected": args = bindPrevious(operation, args, found, work, now); break;
      case "unavailable": return reject("prior_output_not_confirmed");
      case "select_single_output":
      case "inconsistent_output": return reject(found.kind);
    }
    if (!args) return reject("invalid_or_exhausted_selection");
  }
  return { kind: "ready", id, payload: { operation, input: args, ...workFields(work), ...(short && {installed_scope: true}) } };
}
