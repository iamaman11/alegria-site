import { z } from "zod";

// Strict private transport DTOs. Security checks on identity and signatures are
// performed separately; these schemas define the JSON shape at the boundary.
export const signedOneStepAdmissionV1Schema = z.strictObject({
  schema_revision: z.literal(1), request_id: z.string(), issuer: z.string(),
  audience: z.string(), subject: z.string(), scope: z.literal("site_architect.run_one"),
  issued_at_unix_seconds: z.number().int().safe(), expires_at_unix_seconds: z.number().int().safe(),
  nonce: z.string(), signature_hex: z.string(),
});
export type SignedOneStepAdmissionV1 = z.infer<typeof signedOneStepAdmissionV1Schema>;

// A status signature shares the bounded wire shape and HMAC key, but its
// distinct scope is checked by a different native verifier. A status read
// proof cannot be replayed against the one-use Start route.
export const signedOneStepStatusV1Schema = signedOneStepAdmissionV1Schema.extend({
  scope: z.literal("site_architect.status_one"),
});
export type SignedOneStepStatusV1 = z.infer<typeof signedOneStepStatusV1Schema>;
export const signedPureCatalogV1Schema = signedOneStepAdmissionV1Schema.extend({
  scope: z.literal("site_architect.catalog"),
});
export type SignedPureCatalogV1 = z.infer<typeof signedPureCatalogV1Schema>;

export const admissionReplyV1Schema = z.discriminatedUnion("status", [
  z.strictObject({ schema_revision: z.literal(1), request_id: z.string(), status: z.literal("launch_blocked"), code: z.literal("signed_remote_admission_not_verified") }),
  z.strictObject({ schema_revision: z.literal(1), request_id: z.string(), status: z.literal("request_reserved"), code: z.literal("one_use_reserved_execution_unverified") }),
  z.strictObject({ schema_revision: z.literal(1), request_id: z.string(), status: z.literal("start_outcome_unknown"), code: z.literal("operator_start_outcome_unconfirmed") }),
]);

const launchBlockedCodeSchema = z.enum([
  "invalid_request_id", "verified_identity_unavailable", "private_admission_not_configured",
  "private_admission_signing_key_not_configured", "admission_signature_unavailable",
  "signed_remote_admission_not_verified", "invalid_operation_input",
]);

export const startReplyV1Schema = z.discriminatedUnion("status", [
  z.strictObject({ request_id: z.string(), status: z.literal("launch_blocked"), code: launchBlockedCodeSchema }),
  z.strictObject({ request_id: z.string(), status: z.literal("request_reserved"), code: z.literal("one_use_reserved_execution_unverified") }),
  z.strictObject({
    request_id: z.string(), status: z.literal("start_outcome_unknown"),
    code: z.enum(["unattested_admission_reply", "admission_outcome_unconfirmed", "operator_start_outcome_unconfirmed"]),
  }),
]);

export const startToolOutputV1Schema = z.strictObject({
  schema_revision: z.literal(1),
  result: startReplyV1Schema,
});

// Same public observation vocabulary as operation_protocol::ObservedStepOutcome.
// It is an exact Temporal History projection, never proof of a provider effect.
const observedStepStateSchema = z.enum([
  "waiting_for_validation", "validating", "validation_failed", "waiting_for_execution",
  "executing", "execution_failed", "execution_completed_receipt_not_observed",
  "completed_owner_unverified",
]);
const observedFailureKindSchema = z.enum([
  "start_failed", "failed", "canceled", "timed_out", "terminated", "validation_rejected", "invalid_result",
]);

export const observedStepOutcomeSchema = z.strictObject({
  operation: z.strictObject({
    id: z.string().regex(/^[A-Za-z0-9._-]{1,256}$/),
    revision: z.number().int().min(1).max(4_294_967_295),
  }),
  instance: z.string().regex(/^[A-Za-z0-9._-]{1,256}$/).optional(),
  state: observedStepStateSchema,
  failure_kind: observedFailureKindSchema.optional(),
  observed_event_id: z.number().int().positive().safe().optional(),
  receipt_blake3: z.string().regex(/^[0-9a-f]{64}$/).optional(),
  // This explanation belongs to the native protocol owner. The Worker only
  // bounds and redacts control characters; it does not maintain a second
  // language-dependent catalog of diagnostic sentences.
  next_action: z.string().min(1).max(256).regex(/^[\x20-\x7e]+$/),
}).superRefine((value, ctx) => {
  const completed = value.state === "completed_owner_unverified";
  const failed = value.state === "validation_failed" || value.state === "execution_failed";
  const waiting = value.state === "waiting_for_validation";
  if (Boolean(value.receipt_blake3) !== completed || Boolean(value.instance) === completed) {
    ctx.addIssue({ code: "custom", path: ["receipt_blake3"], message: "inconsistent receipt or step identity" });
  }
  if (Boolean(value.failure_kind) !== failed ||
      (value.failure_kind === "validation_rejected" && value.state !== "validation_failed")) {
    ctx.addIssue({ code: "custom", path: ["failure_kind"], message: "inconsistent failure state" });
  }
  if (Boolean(value.observed_event_id) !== (!waiting && !completed)) {
    ctx.addIssue({ code: "custom", path: ["observed_event_id"], message: "inconsistent Temporal event" });
  }
});

export const nativeRequestStatusV1Schema = z.strictObject({
  schema_revision: z.literal(1),
  operation: z.literal("site_architect_read_granted_single_v1"),
  status: z.enum([
    "grant_unclaimed", "grant_reserved_outcome_unverified", "start_outcome_unknown",
    "temporal_start_history_verified_grant_pending_confirmation",
    "sql_grant_confirmed_history_unverified", "temporal_start_history_verified_grant_confirmed",
  ]),
  request_id: z.uuid(), canonical_run_id: z.uuid(), parent_workflow_id: z.string(),
  grant_state: z.enum(["unclaimed", "reserved", "start_outcome_unknown", "start_confirmed"]),
  authorization_currently_active: z.boolean(),
  temporal_start_history_attestation: z.enum([
    "exact_server_history_matches_independent_sql_governance", "unavailable_or_unverified",
  ]),
  parent_workflow_run_id: z.string().min(1).max(256).optional(),
  execution: z.literal("not_confirmed"),
  owner_admission: z.literal("not_issued_by_status"),
  step_outcome: observedStepOutcomeSchema.optional(),
  next_action: z.string().min(1).max(1024),
}).superRefine((value, ctx) => {
  // Rust derives this ID from the immutable run UUID. Do not treat an
  // arbitrary string from the private connector as an attested workflow.
  if (value.parent_workflow_id !== `alegria-operation-dag-v2-${value.canonical_run_id}`) {
    ctx.addIssue({ code: "custom", path: ["parent_workflow_id"], message: "inconsistent workflow identity" });
  }
  const historyVerified = value.temporal_start_history_attestation
    === "exact_server_history_matches_independent_sql_governance";
  const expectedStatus = value.grant_state === "unclaimed" ? "grant_unclaimed"
    : value.grant_state === "reserved" ? "grant_reserved_outcome_unverified"
      : value.grant_state === "start_outcome_unknown"
        ? historyVerified ? "temporal_start_history_verified_grant_pending_confirmation" : "start_outcome_unknown"
        : historyVerified ? "temporal_start_history_verified_grant_confirmed" : "sql_grant_confirmed_history_unverified";
  if (value.status !== expectedStatus) {
    ctx.addIssue({ code: "custom", path: ["status"], message: "inconsistent grant status" });
  }
  // Exact independent Temporal Start-history attestation always supplies a
  // server run ID, and missing/unverified attestation must not supply one.
  if (Boolean(value.parent_workflow_run_id) !== historyVerified
    || (historyVerified && !["start_outcome_unknown", "start_confirmed"].includes(value.grant_state))) {
    ctx.addIssue({ code: "custom", path: ["parent_workflow_run_id"], message: "inconsistent Temporal attestation" });
  }
  // The native operator obtains this projection only by reading an exact
  // independently governed V2 run. A SQL-only or Start-only status cannot
  // assert any Child phase, receipt or next action.
  if (value.step_outcome && !historyVerified) {
    ctx.addIssue({ code: "custom", path: ["step_outcome"], message: "step evidence without verified History" });
  }
});

export const statusReplyV1Schema = z.discriminatedUnion("status", [
  z.strictObject({
    request_id: z.uuid(), status: z.literal("observed"),
    observation: nativeRequestStatusV1Schema,
  }),
  z.strictObject({
    request_id: z.string(), status: z.literal("status_unavailable"),
    code: z.enum([
      "invalid_request_id", "verified_identity_unavailable", "private_admission_not_configured",
      "private_admission_signing_key_not_configured", "status_signature_unavailable",
      "status_outcome_unconfirmed", "unattested_status_reply",
    ]),
  }),
]);

export const statusToolOutputV1Schema = z.strictObject({
  schema_revision: z.literal(1), result: statusReplyV1Schema,
});

// Inventory comes from the operator-installed, fingerprinted Rust catalog.
// A Worker never hardcodes a second list of supposedly executable owners.
const artifactRefSchema = z.strictObject({
  id: z.string().regex(/^[A-Za-z0-9._-]{1,256}$/),
  revision: z.number().int().min(1).max(4_294_967_295),
});
export const installedPureCatalogV1Schema = z.strictObject({
  schema_revision: z.literal(1),
  status: z.literal("available"),
  operations: z.array(z.strictObject({
    operation: artifactRefSchema,
    input_schema: artifactRefSchema,
    output_schema: artifactRefSchema,
    owner: z.string().regex(/^[A-Za-z0-9._-]{1,256}$/),
    effect_policy: z.literal("zero_effect"),
  })).max(64),
});
export const pureCatalogReplyV1Schema = z.discriminatedUnion("status", [
  installedPureCatalogV1Schema,
  z.strictObject({
    schema_revision: z.literal(1), status: z.literal("catalog_unavailable"),
    code: z.enum([
      "private_admission_not_configured", "verified_identity_unavailable",
      "private_admission_signing_key_not_configured", "catalog_signature_unavailable",
      "catalog_outcome_unconfirmed", "unattested_catalog_reply",
    ]),
  }),
]);
export const pureCatalogToolOutputV1Schema = z.strictObject({
  schema_revision: z.literal(1), result: pureCatalogReplyV1Schema,
});

// Non-executable preview is a separate HMAC domain. The native owner is the
// only authority for interpreting the concrete input DTO; this envelope only
// binds the exact UTF-8 bytes and installed operation to an Access subject.
export const signedInlinePurePreviewV1Schema = z.strictObject({
  schema_revision: z.literal(1), request_id: z.uuid(), issuer: z.string(),
  audience: z.string(), subject: z.string(), scope: z.literal("site_architect.preview_pure"),
  issued_at_unix_seconds: z.number().int().safe(), expires_at_unix_seconds: z.number().int().safe(),
  nonce: z.uuid(), operation: artifactRefSchema,
  input_json: z.string().min(2).max(8192),
  input_sha256_hex: z.string().regex(/^[0-9a-f]{64}$/),
  signature_hex: z.string().regex(/^[0-9a-f]{64}$/),
});
export type SignedInlinePurePreviewV1 = z.infer<typeof signedInlinePurePreviewV1Schema>;

// Approval may be presented only to the independently credentialed SQL
// approver. It cannot authenticate preview, grant issuance, or Temporal Start.
export const signedInlinePureApprovalV1Schema = signedInlinePurePreviewV1Schema.extend({
  scope: z.literal("site_architect.approve_pure"),
});
export type SignedInlinePureApprovalV1 = z.infer<typeof signedInlinePureApprovalV1Schema>;

// Execution is a third, domain-separated HMAC. The exact bytes can only be
// consumed against an independently issued one-use SQL grant.
export const signedInlinePureExecutionV1Schema = signedInlinePurePreviewV1Schema.extend({
  scope: z.literal("site_architect.execute_pure"),
});
export type SignedInlinePureExecutionV1 = z.infer<typeof signedInlinePureExecutionV1Schema>;

export const nativeInlinePurePreviewV1Schema = z.strictObject({
  schema_revision: z.literal(1), status: z.literal("candidate_only"),
  request_id: z.uuid(), operation: artifactRefSchema, input_schema: artifactRefSchema,
  input_sha256_hex: z.string().regex(/^[0-9a-f]{64}$/),
  plan_hash: z.string().regex(/^[0-9a-f]{64}$/),
  owner_validation: z.literal("not_performed"),
  sql_grant: z.literal("not_issued"), execution: z.literal("not_started"),
});
export const inlinePurePreviewReplyV1Schema = z.discriminatedUnion("status", [
  nativeInlinePurePreviewV1Schema,
  z.strictObject({
    schema_revision: z.literal(1), status: z.literal("preview_unavailable"),
    code: z.enum([
      "verified_identity_unavailable", "private_admission_not_configured",
      "private_admission_signing_key_not_configured", "invalid_operation_or_input",
      "preview_signature_unavailable", "preview_outcome_unconfirmed", "unattested_preview_reply",
    ]),
  }),
]);
export const inlinePurePreviewToolOutputV1Schema = z.strictObject({
  schema_revision: z.literal(1), result: inlinePurePreviewReplyV1Schema,
});
