//! ED-02 source contracts for two independent effectful editorial actions.
//! Neither parameter validation nor a declared contract grants execution.
//! The native owner must attest the tenant, History and effect admission,
//! enforce the actual provider budget, and persist the execution outcome.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt;

use operation_protocol::{
    ArtifactSchema, EffectId, IdempotencyPolicy, Operation, OperationContract, OperationId,
    OperationOwnerId, OperationRef, PortId, RunScope,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::owner_pure_operations::{
    AssembleEditorialDraft, EditorialAssemblyInputV1, EditorialAssemblyOutputV1,
    EditorialAssemblyStatusV1, EditorialDraftInputV1, OwnerPureOperation,
};

/// Explicit provider selection only; no automatic fallback or fixture client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditorialProviderV1 {
    Openai,
    Anthropic,
    VertexGemini,
    Gemini,
    LocalCompatible,
}

impl EditorialProviderV1 {
    pub fn provider_key(self) -> &'static str {
        match self {
            Self::Openai => "openai",
            Self::Anthropic => "anthropic",
            Self::VertexGemini => "vertex_gemini",
            Self::Gemini => "gemini",
            Self::LocalCompatible => "local_compatible",
        }
    }
}

/// A locator, not an authenticated principal or admission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialEffectScopeV1 {
    pub tenant_id: String,
    pub run_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GenerateEditorialDraftInputV1 {
    pub scope: EditorialEffectScopeV1,
    pub request_id: String,
    /// Explicit reference; only independent admission may establish provenance.
    pub truth_snapshot_ref: String,
    pub assembly: EditorialAssemblyOutputV1,
    pub provider: EditorialProviderV1,
    pub model: String,
    #[schemars(range(min = 1, max = MAX_OUTPUT_TOKENS))]
    pub max_output_tokens: u32,
    #[schemars(range(min = 1, max = MAX_DRAFT_COST_USD_MICROS))]
    pub max_cost_usd_micros: u64,
}

/// A candidate claim identifies an existing support record. There is no
/// caller-controlled verified/approved flag, provider identity or URL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ManualEditorialClaimV1 {
    pub support_ref: String,
    pub text: String,
    pub question: String,
    pub evidence_spans: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ManualEditorialResponseV1 {
    pub title: String,
    pub description: String,
    pub claims: BTreeMap<String, Vec<ManualEditorialClaimV1>>,
}

/// Task ID and hash must match a pending task in the owner's database.
/// The model identity here describes the response, not an authenticated actor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SubmitManualEditorialDraftInputV1 {
    pub scope: EditorialEffectScopeV1,
    pub task_id: String,
    pub input_sha256: String,
    pub model: String,
    pub response: ManualEditorialResponseV1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditorialEffectFailureV1 {
    InvalidScope,
    InvalidRequest,
    InvalidAssembly,
    InvalidBudget,
    InvalidSubmission,
    InvalidDraft,
    AdmissionRequired,
    ProviderUnavailable,
    OutcomeUnknown,
    TaskConflict,
    PersistenceUnavailable,
}

impl operation_protocol::OwnerFailureSchema for EditorialEffectFailureV1 {
    const SCHEMA_ID: &'static str = "editorial.effect_failure";
    const SCHEMA_REVISION: u32 = 1;
}

impl operation_protocol::owner_failure_diagnostic::PublicOwnerFailure for EditorialEffectFailureV1 {
    fn public_code(&self) -> &'static str {
        match self {
            Self::InvalidScope => "editorial.effect.invalid_scope",
            Self::InvalidRequest => "editorial.effect.invalid_request",
            Self::InvalidAssembly => "editorial.effect.invalid_assembly",
            Self::InvalidBudget => "editorial.effect.invalid_budget",
            Self::InvalidSubmission => "editorial.effect.invalid_submission",
            Self::InvalidDraft => "editorial.effect.invalid_draft",
            Self::AdmissionRequired => "editorial.effect.admission_required",
            Self::ProviderUnavailable => "editorial.effect.provider_unavailable",
            Self::OutcomeUnknown => "editorial.effect.outcome_unknown",
            Self::TaskConflict => "editorial.effect.task_conflict",
            Self::PersistenceUnavailable => "editorial.effect.persistence_unavailable",
        }
    }
}

impl fmt::Display for EditorialEffectFailureV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "editorial effect rejected: {self:?}")
    }
}

impl Error for EditorialEffectFailureV1 {}

pub(crate) fn effect_contract(
    id: &str,
    owner: &str,
    input_schema: &str,
    effect: &str,
    idempotency: IdempotencyPolicy,
) -> OperationContract {
    OperationContract {
        reference: OperationRef {
            id: OperationId::from(id),
            revision: 1,
        },
        owner: OperationOwnerId::from(owner),
        inputs: BTreeMap::from([(
            PortId::from("input"),
            ArtifactSchema {
                id: input_schema.into(),
                revision: 1,
            },
        )]),
        outputs: BTreeMap::from([(
            PortId::from("output"),
            ArtifactSchema {
                id: "editorial.draft".into(),
                revision: 1,
            },
        )]),
        invalidates: BTreeSet::new(),
        effects: BTreeSet::from([EffectId::from(effect)]),
        idempotency,
    }
}

/// Source declaration only. Do not register in the pure worker.
pub struct GenerateEditorialDraft;

impl Operation for GenerateEditorialDraft {
    type Input = GenerateEditorialDraftInputV1;
    type Output = EditorialDraftInputV1;
    type Failure = EditorialEffectFailureV1;

    fn contract() -> OperationContract {
        effect_contract(
            "editorial.draft.generate",
            "editorial_provider",
            "editorial.generation_request",
            "editorial.provider.generate",
            IdempotencyPolicy::AtMostOnce,
        )
    }
}

/// Source declaration only. Execution belongs to the existing manual inbox.
pub struct SubmitManualEditorialDraft;

impl Operation for SubmitManualEditorialDraft {
    type Input = SubmitManualEditorialDraftInputV1;
    type Output = EditorialDraftInputV1;
    type Failure = EditorialEffectFailureV1;

    fn contract() -> OperationContract {
        effect_contract(
            "editorial.draft.submit_manual",
            "postgres_store",
            "editorial.manual_submission",
            "pg.editorial.manual_submission",
            IdempotencyPolicy::Idempotent,
        )
    }
}

fn bounded_text(value: &str, max_bytes: usize) -> bool {
    !value.is_empty()
        && value.len() <= max_bytes
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

fn valid_scope(scope: &EditorialEffectScopeV1, expected: &RunScope) -> bool {
    bounded_text(&scope.tenant_id, 256)
        && bounded_text(&scope.run_id, 256)
        && scope.tenant_id == expected.tenant_id
        && scope.run_id == expected.run_id
}

fn hex_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

const MAX_OUTPUT_TOKENS: u32 = 16_384;
const MAX_DRAFT_COST_USD_MICROS: u64 = 10_000_000;

/// This validates internal consistency only. The expected scope must be
/// obtained independently by the eventual owner, not inferred from input.
pub fn validate_generation_parameters(
    input: &GenerateEditorialDraftInputV1,
    expected: &RunScope,
) -> Result<(), EditorialEffectFailureV1> {
    if !valid_scope(&input.scope, expected) {
        return Err(EditorialEffectFailureV1::InvalidScope);
    }
    if !bounded_text(&input.request_id, 256)
        || !bounded_text(&input.model, 128)
        || !bounded_text(&input.truth_snapshot_ref, 256)
    {
        return Err(EditorialEffectFailureV1::InvalidRequest);
    }
    // Static input bounds, not a quotation or actual budget admission.
    if !(1..=MAX_OUTPUT_TOKENS).contains(&input.max_output_tokens)
        || !(1..=MAX_DRAFT_COST_USD_MICROS).contains(&input.max_cost_usd_micros)
    {
        return Err(EditorialEffectFailureV1::InvalidBudget);
    }
    let assembly = &input.assembly;
    let rebuilt = AssembleEditorialDraft::evaluate(&EditorialAssemblyInputV1 {
        policy: assembly.policy,
        brief: assembly.brief.clone(),
        support: assembly.candidate_support.clone(),
    })
    .map_err(|_| EditorialEffectFailureV1::InvalidAssembly)?;
    if assembly.status != EditorialAssemblyStatusV1::PlanPrepared
        || rebuilt.status != EditorialAssemblyStatusV1::PlanPrepared
        || !assembly.missing_required_roles.is_empty()
        || !rebuilt.excluded_support_refs.is_empty()
        || assembly.blocks != rebuilt.blocks
        || assembly.candidate_support != rebuilt.candidate_support
    {
        return Err(EditorialEffectFailureV1::InvalidAssembly);
    }
    Ok(())
}

/// Shape check only: the owner must still verify the task fingerprint,
/// authenticated tenant, pending state, exact response and durable receipt.
pub fn validate_manual_parameters(
    input: &SubmitManualEditorialDraftInputV1,
    expected: &RunScope,
) -> Result<(), EditorialEffectFailureV1> {
    if !valid_scope(&input.scope, expected) {
        return Err(EditorialEffectFailureV1::InvalidScope);
    }
    let response = &input.response;
    if !hex_sha256(&input.task_id)
        || !hex_sha256(&input.input_sha256)
        || !bounded_text(&input.model, 128)
        || !bounded_text(&response.title, 440)
        || !bounded_text(&response.description, 760)
        || response.claims.is_empty()
        || response.claims.len() > 64
    {
        return Err(EditorialEffectFailureV1::InvalidSubmission);
    }
    let mut total = 0usize;
    for (role, claims) in &response.claims {
        total += claims.len();
        if !bounded_text(role, 80) || claims.is_empty() || total > 256 {
            return Err(EditorialEffectFailureV1::InvalidSubmission);
        }
        let mut refs = BTreeSet::new();
        for claim in claims {
            if !bounded_text(&claim.support_ref, 256)
                || !refs.insert(claim.support_ref.as_str())
                || !bounded_text(&claim.text, 8000)
                || (!claim.question.is_empty() && !bounded_text(&claim.question, 8000))
                || claim.evidence_spans.len() > 8
                || claim
                    .evidence_spans
                    .iter()
                    .any(|span| span.trim().is_empty() || span.len() > 8192)
            {
                return Err(EditorialEffectFailureV1::InvalidSubmission);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::owner_pure_operations::{
        EditorialAssemblyBriefV1, EditorialAssemblySectionV1, EditorialQualityPolicyV1,
    };
    use editorial_domain::draft_quality::operations::VerifiedSupportInput;

    fn scope() -> RunScope {
        RunScope {
            tenant_id: "tenant-1".into(),
            run_id: "run-1".into(),
        }
    }

    fn locator() -> EditorialEffectScopeV1 {
        EditorialEffectScopeV1 {
            tenant_id: "tenant-1".into(),
            run_id: "run-1".into(),
        }
    }

    #[test]
    fn generation_is_at_most_once_and_manual_submission_is_idempotent() {
        let generation = GenerateEditorialDraft::contract();
        let submission = SubmitManualEditorialDraft::contract();
        assert_eq!(generation.idempotency, IdempotencyPolicy::AtMostOnce);
        assert_eq!(submission.idempotency, IdempotencyPolicy::Idempotent);
        assert_eq!(generation.outputs, submission.outputs);
        assert_eq!(generation.effects.len(), 1);
        assert_eq!(submission.effects.len(), 1);
        let mut catalog = operation_protocol::ContractCatalog::default();
        catalog.register::<GenerateEditorialDraft>().unwrap();
        catalog.register::<SubmitManualEditorialDraft>().unwrap();
    }

    #[test]
    fn generation_checks_assembly_budget_and_scope_without_provider_calls() {
        let assembly = AssembleEditorialDraft::evaluate(&EditorialAssemblyInputV1 {
            policy: EditorialQualityPolicyV1::ExistingTypedEditorial,
            brief: EditorialAssemblyBriefV1 {
                page_node_key: "kitchen".into(),
                title: "Kitchen warranty".into(),
                locale: "en".into(),
                target_audience: "Homeowners".into(),
                expertise_goal: "Explain coverage".into(),
                sections: vec![EditorialAssemblySectionV1 {
                    role: "overview".into(),
                    heading: "Coverage".into(),
                    required: true,
                }],
                required_link_targets: Vec::new(),
            },
            support: vec![VerifiedSupportInput {
                support_ref: "source-1".into(),
                fragment_text: "Five years".into(),
                role_type: "warranty".into(),
                freshness_class: "fresh".into(),
                source_url: "https://example.test/warranty".into(),
            }],
        })
        .unwrap();
        let mut input = GenerateEditorialDraftInputV1 {
            scope: locator(),
            request_id: "request-1".into(),
            truth_snapshot_ref: "snapshot-1".into(),
            assembly,
            provider: EditorialProviderV1::Openai,
            model: "configured-model".into(),
            max_output_tokens: 1000,
            max_cost_usd_micros: 10_000,
        };
        assert_eq!(validate_generation_parameters(&input, &scope()), Ok(()));
        let saved = input.truth_snapshot_ref.clone();
        input.truth_snapshot_ref.clear();
        assert_eq!(
            validate_generation_parameters(&input, &scope()),
            Err(EditorialEffectFailureV1::InvalidRequest)
        );
        input.truth_snapshot_ref = saved;
        input.assembly.blocks[0].candidate_support_refs.clear();
        assert_eq!(
            validate_generation_parameters(&input, &scope()),
            Err(EditorialEffectFailureV1::InvalidAssembly)
        );
        input.max_cost_usd_micros = 0;
        assert_eq!(
            validate_generation_parameters(&input, &scope()),
            Err(EditorialEffectFailureV1::InvalidBudget)
        );
        input.scope.tenant_id = "other-tenant".into();
        assert_eq!(
            validate_generation_parameters(&input, &scope()),
            Err(EditorialEffectFailureV1::InvalidScope)
        );
    }

    #[test]
    fn manual_submission_checks_exact_locator_and_bounded_claims() {
        let mut input = SubmitManualEditorialDraftInputV1 {
            scope: locator(),
            task_id: "a".repeat(64),
            input_sha256: "b".repeat(64),
            model: "manual-model".into(),
            response: ManualEditorialResponseV1 {
                title: "Kitchen warranty".into(),
                description: "Coverage".into(),
                claims: BTreeMap::from([(
                    "overview".into(),
                    vec![ManualEditorialClaimV1 {
                        support_ref: "source-1".into(),
                        text: "Five years".into(),
                        question: String::new(),
                        evidence_spans: Vec::new(),
                    }],
                )]),
            },
        };
        assert_eq!(validate_manual_parameters(&input, &scope()), Ok(()));
        let claims = input.response.claims.get_mut("overview").unwrap();
        claims.push(claims[0].clone());
        assert_eq!(
            validate_manual_parameters(&input, &scope()),
            Err(EditorialEffectFailureV1::InvalidSubmission)
        );
        input.input_sha256 = "wrong".into();
        assert_eq!(
            validate_manual_parameters(&input, &scope()),
            Err(EditorialEffectFailureV1::InvalidSubmission)
        );
    }
}
