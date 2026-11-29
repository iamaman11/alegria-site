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
