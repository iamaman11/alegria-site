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

export const admissionReplyV1Schema = z.discriminatedUnion("status", [
  z.strictObject({ schema_revision: z.literal(1), request_id: z.string(), status: z.literal("launch_blocked"), code: z.literal("signed_remote_admission_not_verified") }),
  z.strictObject({ schema_revision: z.literal(1), request_id: z.string(), status: z.literal("request_reserved"), code: z.literal("one_use_reserved_execution_unverified") }),
  z.strictObject({ schema_revision: z.literal(1), request_id: z.string(), status: z.literal("start_outcome_unknown"), code: z.literal("operator_start_outcome_unconfirmed") }),
]);

const launchBlockedCodeSchema = z.enum([
  "invalid_request_id", "verified_identity_unavailable", "private_admission_not_configured",
  "private_admission_signing_key_not_configured", "admission_signature_unavailable",
  "signed_remote_admission_not_verified",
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
