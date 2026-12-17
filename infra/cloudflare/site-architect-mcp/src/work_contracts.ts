import { z } from "zod";
import type { VerifiedSubject } from "./admission.ts";
import { nativePayloadSchemas, nativeRequestIdSchema, portName, stepName } from "./native.ts";

// Preserve the established wire shapes and identity derivation for saved work.
export const key = z.string().regex(/^[a-z0-9][a-z0-9_-]{0,63}$/);
const label = z.string().min(1).max(128).refine(s=>s.trim()===s && !/\p{Cc}/u.test(s) && new TextEncoder().encode(s).length<=128);
export const workSchema = z.strictObject({site_key:key, topic_key:key, object:label, attempt:label});
export const locator = z.union([nativeRequestIdSchema,workSchema,z.strictObject({lookup:label})]);
export type WorkName = z.infer<typeof workSchema>;
export type Locator = z.infer<typeof locator>;
// Position refers to one immutable overview output, never a live "latest" list.
export const resultLocator = z.union([locator,z.strictObject({
  overview:locator, number:z.number().int().min(1).max(50),
})]);
export const previous = z.strictObject({run:resultLocator, step:stepName.optional(), port:portName.optional()}).refine(value => !value.port || !!value.step, "A port requires a step");
export type ResultLocator = z.infer<typeof resultLocator>;

// The MCP wire keeps its established untagged shapes. Internal consumers use a
// tagged reference so no object shape doubles as a selection or authorization.
export function reference(ref: ResultLocator) {
  if (typeof ref === "string") return { kind: "uuid", id: ref } as const;
  if ("overview" in ref) return { kind: "position", ...ref } as const;
  if ("lookup" in ref) return { kind: "lookup", name: ref.lookup } as const;
  return { kind: "named", name: ref } as const;
}

export function workName(ref: Locator): WorkName | undefined {
  const locator = reference(ref);
  return locator.kind === "named" ? locator.name : undefined;
}

export async function identity(subject:VerifiedSubject, ref:Locator) {
  if (typeof ref === "string") return ref;
  const principal = [subject.issuer, subject.resource, subject.subject];
  const data = JSON.stringify("lookup" in ref
    ? ["discovery-v1", ...principal, ref.lookup]
    : ["work-v1", ...principal, ref.site_key, ref.topic_key, ref.object, ref.attempt]);
  const raw = new Uint8Array(await crypto.subtle.digest("SHA-256",new TextEncoder().encode(data)));
  const hex = [...raw.slice(0,16)].map(b=>b.toString(16).padStart(2,"0")).join("");
  return [hex.slice(0,8),hex.slice(8,12),"4"+hex.slice(13,16),
    ((raw[8]!&63)|128).toString(16)+hex.slice(18,20),hex.slice(20)].join("-");
}

export function workFields(ref:Locator) {
  const name = workName(ref);
  if (!name) return {};
  const {site_key,topic_key,object}=name;
  return {work:{site_key,topic_key,object}};
}

export const filters=z.strictObject({title:label.optional(),domain:label.optional(),
  status:z.string().regex(/^[a-z_]{1,64}$/).optional()});

export const executeWork = nativePayloadSchemas.execute.pick({operation:true,input:true}).extend({
  request_id: locator, short: z.literal(true).optional(), previous: previous.optional(),
});
export type ExecuteWork = z.infer<typeof executeWork>;
