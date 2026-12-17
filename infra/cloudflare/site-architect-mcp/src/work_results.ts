import { z } from "zod";
import { nativeRequestIdSchema, operationRefSchema } from "./native.ts";
import { key } from "./work_contracts.ts";

// Only the fields consumed by the Worker are pinned here. Rust owns the full
// operation DTO and validates any continuation before the owner can execute.
const windowOperations = new Set(["knowledge.verified.search@2", "evidence.sources.read@2", "knowledge.research_questions.query@2"]);
export const usesWindow = (operation: string) => windowOperations.has(operation);

export const digest=z.string().regex(/^[a-f0-9]{64}$/);
const progress=z.object({queued_pages:z.number().int().nonnegative()}).passthrough();
export const crawl=z.object({progress,stop:z.enum(["frontier_exhausted","page_limit","time_limit","byte_limit"]),inventory:z.object({pending_order:z.array(z.unknown()),skipped_links:z.json()}),
  pages:z.array(z.unknown()),non_pages:z.array(z.unknown())});
export const capture=z.object({source_url:z.string().min(1),content_hash:digest});
export const snapshot=z.object({scope:z.object({tenant_id:z.string(),site_key:key,topic_key:key}),
  snapshot_id:z.string().uuid(),count:z.number().int().nonnegative().safe(),sha256:digest,
  expires_at:z.number().int().positive().safe()});
const offset = z.number().int().positive().safe();
const review = z.object({
  snapshot, edition:z.json(), schema_key:key, schema_revision:z.number().int().safe().positive(),
  conflicts:z.object({next_offset:offset.nullish()}).catchall(z.json()),
});
const windowResult = z.object({
  expired:z.boolean(), snapshot, next_offset:offset.nullish(), review:review.nullish(),
});

// Both selection and presentation must refer to the same frozen set. Zod
// parses both references with the same keys, independent of wire key order.
function matchesWindow(page: z.infer<typeof windowResult>) {
  return !page.review || JSON.stringify(page.snapshot) === JSON.stringify(page.review.snapshot);
}

export const knowledge = windowResult.extend({expired:z.literal(false)}).refine(matchesWindow);
export const summaryWindow = windowResult.extend({
  rows:z.array(z.json()),
  review:review.extend({
    examples:z.array(z.json()).optional(), stale_count:z.number().int().nonnegative(),
    coverage:z.json().nullish(),
  }).nullish(),
}).refine(matchesWindow);
export const overviewPage=z.object({
  request:z.object({site_key:key,topic_key:key,operation:z.string().nullish(),
    object:z.string().nullish(),since:z.number().nullish(),before:z.number().nullish()}),
  attempts:z.array(z.object({request_id:nativeRequestIdSchema,object:z.string().nullable(),
    operations:z.array(operationRefSchema),issued_at:z.string(),revoked:z.boolean(),expired:z.boolean()})).max(50),
  history_required:z.literal(true),historical_coverage_complete:z.literal(false),
  next_after:nativeRequestIdSchema.nullable(),
}).passthrough();
