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
