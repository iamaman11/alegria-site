//! Reusable, provider-free compilation of an individually selected pure step.
//!
//! The caller supplies an operation reference and its input, not a route,
//! command, SQL grant or DAG. The *installed owner catalog* supplies those
//! contracts. The shared recipe compiler builds the plan; this adapter retains
//! the historical single-step artifact identities and byte budget. It does
//! not start Temporal or confer any authority for external effects.

use std::collections::{BTreeMap, BTreeSet};

use thiserror::Error;

use crate::{
    inline_pure_recipe::{
        compile_inline_pure_recipe_inner, valid_scope, AuthoringMode, InlinePureLayout,
        InlinePureRecipe, InlinePureRecipeError, InlinePureRecipeStep, InlinePureSource,
        MAX_TOTAL_LITERAL_BYTES,
    },
    IdempotencyPolicy, OperationDagRunV6, OperationRef, SiteArchitectExpectedStartV1,
    TrustedRouteCatalog,
};

#[derive(Debug, Error, PartialEq, Eq)]
pub enum InlinePureStepV1Error {
    #[error("operation is not a registered, pure, single-input/single-output owner step")]
    OperationNotEligible,
    #[error("inline operation input has no bounded JSON object envelope")]
    InvalidInput,
    #[error("invalid run scope")]
    InvalidScope,
    #[error("installed contract or route could not compile a valid one-step V2 plan")]
    ContractMismatch,
}

/// Pure, side-effect-free authoring: identical code serves any eligible
/// installed operation without a Rust modification per invocation.
/// `input_bytes` is NOT independently verified external evidence. A native
/// owner still has to deserialize its concrete DTO at ValidateOnly.
pub fn compile_inline_pure_step_v1(
    installed: &TrustedRouteCatalog,
    tenant_id: &str,
    run_id: &str,
    operation: &OperationRef,
    input_bytes: &[u8],
) -> Result<(OperationDagRunV6, SiteArchitectExpectedStartV1), InlinePureStepV1Error> {
    compile_inline_step_inner(
        installed,
        tenant_id,
        run_id,
        operation,
        input_bytes,
        AuthoringMode::PureOnly,
    )
}

/// Structural single-step authoring, including installed effects. This does
/// not confer execution authority and uses the same identities as Pure Start.
pub fn compile_unadmitted_inline_step_v1(
    installed: &TrustedRouteCatalog,
    tenant_id: &str,
    run_id: &str,
    operation: &OperationRef,
    input_bytes: &[u8],
) -> Result<(OperationDagRunV6, SiteArchitectExpectedStartV1), InlinePureStepV1Error> {
    compile_inline_step_inner(
        installed,
        tenant_id,
        run_id,
        operation,
        input_bytes,
        AuthoringMode::StructuralOnly,
    )
}

fn compile_inline_step_inner(
    installed: &TrustedRouteCatalog,
    tenant_id: &str,
    run_id: &str,
    operation: &OperationRef,
    input_bytes: &[u8],
    mode: AuthoringMode,
) -> Result<(OperationDagRunV6, SiteArchitectExpectedStartV1), InlinePureStepV1Error> {
    if !valid_scope(tenant_id, run_id) {
        return Err(InlinePureStepV1Error::InvalidScope);
    }
    // The provider-neutral protocol may check only size and envelope shape.
    // Parsing the concrete JSON DTO belongs to the native owner's typed
    // ValidateOnly adapter, not to an unrestricted protocol JSON boundary.
    if input_bytes.is_empty()
        || input_bytes.len() > MAX_TOTAL_LITERAL_BYTES
        || input_bytes.first() != Some(&b'{')
        || input_bytes.last() != Some(&b'}')
    {
        return Err(InlinePureStepV1Error::InvalidInput);
    }
    let contract = installed
        .catalog()
        .contract(operation)
        .ok_or(InlinePureStepV1Error::OperationNotEligible)?;
    // This authoring capability is not a shortcut to a provider call or
    // Truth commit. The sole port names belong to the installed owner, not
    // to a hard-coded input/output convention in the generic runner.
    if (mode == AuthoringMode::PureOnly
        && (contract.idempotency != IdempotencyPolicy::Pure || !contract.effects.is_empty()))
        || contract.inputs.len() != 1
        || contract.outputs.len() != 1
    {
        return Err(InlinePureStepV1Error::OperationNotEligible);
    }
    let input_port = contract
        .inputs
        .keys()
        .next()
        .ok_or(InlinePureStepV1Error::OperationNotEligible)?;
    let recipe = InlinePureRecipe {
        steps: vec![InlinePureRecipeStep {
            id: "one_step".into(),
            operation: operation.clone(),
            inputs: BTreeMap::from([(
                input_port.clone(),
                InlinePureSource::Literal {
                    payload: input_bytes.to_vec(),
                },
            )]),
            after: BTreeSet::new(),
        }],
    };
    compile_inline_pure_recipe_inner(
        installed,
        tenant_id,
        run_id,
        &recipe,
        InlinePureLayout::SingleV1,
        mode,
    )
    .map_err(|error| match error {
        InlinePureRecipeError::InvalidScope => InlinePureStepV1Error::InvalidScope,
        InlinePureRecipeError::InvalidLiteral => InlinePureStepV1Error::InvalidInput,
        InlinePureRecipeError::OperationNotEligible => InlinePureStepV1Error::OperationNotEligible,
        _ => InlinePureStepV1Error::ContractMismatch,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        owner_content_hash, ArtifactSchema, OperationContract, OperationId, OperationOwnerId,
        PinnedOwnerRouteV1, PortId, OWNER_OPERATION_CHILD_TYPE_V1,
    };

    fn catalog(effects: bool) -> (TrustedRouteCatalog, OperationRef) {
        let reference = OperationRef {
            id: OperationId("semantic.entity_spans".into()),
            revision: 1,
        };
        let contract = OperationContract {
            reference: reference.clone(),
            owner: OperationOwnerId("semantic_extraction".into()),
            inputs: BTreeMap::from([(
                PortId("input".into()),
                ArtifactSchema {
                    id: "semantic.entity_span_input".into(),
                    revision: 1,
                },
            )]),
            outputs: BTreeMap::from([(
                PortId("output".into()),
                ArtifactSchema {
                    id: "semantic.entity_span_output".into(),
                    revision: 1,
                },
            )]),
            invalidates: BTreeSet::new(),
            effects: if effects {
                BTreeSet::from(["provider.read".into()])
            } else {
                BTreeSet::new()
            },
            idempotency: if effects {
                IdempotencyPolicy::AtMostOnce
            } else {
                IdempotencyPolicy::Pure
            },
        };
        let mut catalog = TrustedRouteCatalog::default();
        catalog
            .register(
                contract.clone(),
                PinnedOwnerRouteV1 {
                    operation: reference.clone(),
                    owner: contract.owner.clone(),
                    contract_hash: contract.fingerprint().unwrap(),
                    workflow_type: OWNER_OPERATION_CHILD_TYPE_V1.into(),
                    task_queue: "alegria-semantic-pure-owner-v1".into(),
                    build_id: "a".repeat(40),
                },
            )
            .unwrap();
        (catalog, reference)
    }

    #[test]
    fn one_impl_compiles_user_text_into_exact_one_step_without_provider_permissions() {
        let (catalog, operation) = catalog(false);
        let id = "8bccca4f-a6e5-46f4-bcc1-3d5983d8d10a";
        let input = br#"{"section_id":"s1","raw_text":"80 EUR"}"#;
        let (run, expected) =
            compile_inline_pure_step_v1(&catalog, "pilot", id, &operation, input).unwrap();
        assert_eq!(run.plan.nodes.len(), 1);
        assert!(run.plan.allowed_effects.is_empty());
        assert_eq!(run.admitted[&"source".into()].payload, input);
        assert_eq!(run.plan.nodes[0].instance.as_str(), "one_step");
        assert_eq!(
            run.plan.nodes[0].outputs[&"output".into()].as_str(),
            "result"
        );
        assert_eq!(expected.plan_hash, run.plan.hash);
        assert_eq!(
            expected.source_payload_hashes[&"source".into()],
            owner_content_hash(input)
        );
        assert_eq!(
            run.pinned_routes[0].task_queue,
            "alegria-semantic-pure-owner-v1"
        );
        let (again, _) =
            compile_inline_pure_step_v1(&catalog, "pilot", id, &operation, input).unwrap();
        assert_eq!(run.plan.hash, again.plan.hash);
    }

    #[test]
    fn single_and_recipe_share_semantics_without_changing_legacy_artifact_names() {
        let (installed, operation) = catalog(false);
        let id = "8bccca4f-a6e5-46f4-bcc1-3d5983d8d10a";
        let input = br#"{"raw_text":"one EUR"}"#;
        let (single, _) =
            compile_inline_pure_step_v1(&installed, "pilot", id, &operation, input).unwrap();
        let recipe = InlinePureRecipe {
            steps: vec![InlinePureRecipeStep {
                id: "one_step".into(),
                operation,
                inputs: BTreeMap::from([(
                    "input".into(),
                    InlinePureSource::Literal {
                        payload: input.to_vec(),
                    },
                )]),
                after: BTreeSet::new(),
            }],
        };
        let (dag, _) = crate::compile_inline_pure_recipe(&installed, "pilot", id, &recipe).unwrap();
        assert_eq!(single.plan.nodes[0].operation, dag.plan.nodes[0].operation);
        assert_eq!(single.plan.allowed_effects, dag.plan.allowed_effects);
        assert_eq!(
            single.admitted[&"source".into()].payload,
            dag.admitted[&"source:one_step:input".into()].payload
        );
        assert_eq!(
            dag.plan.nodes[0].outputs[&"output".into()].as_str(),
            "produced:one_step:output"
        );
        assert_eq!(
            single.owner_commands[&"one_step".into()].command_bytes,
            dag.owner_commands[&"one_step".into()].command_bytes
        );
    }

    #[test]
    fn source_cannot_select_effects_routes_or_unbounded_input() {
        let (installed, operation) = catalog(false);
        let run = "8bccca4f-a6e5-46f4-bcc1-3d5983d8d10a";
        for payload in [b"[]".as_slice(), b"null", b"{", b"\"text\""] {
            assert_eq!(
                compile_inline_pure_step_v1(&installed, "pilot", run, &operation, payload)
                    .unwrap_err(),
                InlinePureStepV1Error::InvalidInput
            );
        }
        let oversized = format!("{{\"text\":\"{}\"}}", "x".repeat(MAX_TOTAL_LITERAL_BYTES));
        assert_eq!(
            compile_inline_pure_step_v1(&installed, "pilot", run, &operation, oversized.as_bytes())
                .unwrap_err(),
            InlinePureStepV1Error::InvalidInput
        );
        let valid = format!("{{\"text\":\"{}\"}}", "Ж".repeat(128 * 1024));
        let (compiled, _) =
            compile_inline_pure_step_v1(&installed, "pilot", run, &operation, valid.as_bytes())
                .unwrap();
        assert_eq!(
            compiled.admitted[&"source".into()].payload,
            valid.as_bytes()
        );
        let (effectful, _) = catalog(true);
        assert_eq!(
            compile_inline_pure_step_v1(&effectful, "pilot", run, &operation, b"{}").unwrap_err(),
            InlinePureStepV1Error::OperationNotEligible
        );
        let wrong = OperationRef {
            id: OperationId("provider.arbitrary".into()),
            revision: 1,
        };
        assert_eq!(
            compile_inline_pure_step_v1(&installed, "pilot", run, &wrong, b"{}").unwrap_err(),
            InlinePureStepV1Error::OperationNotEligible
        );
    }

    #[test]
    fn structural_single_accepts_installed_effect_without_enabling_pure_start() {
        let (installed, operation) = catalog(true);
        let id = "8bccca4f-a6e5-46f4-bcc1-3d5983d8d10a";
        let (run, expected) =
            compile_unadmitted_inline_step_v1(&installed, "pilot", id, &operation, b"{}").unwrap();
        assert_eq!(run.plan.nodes.len(), 1);
        assert_eq!(
            run.plan.allowed_effects,
            BTreeSet::from(["provider.read".into()])
        );
        assert_eq!(
            run.plan.nodes[0].permitted_effects,
            run.plan.allowed_effects
        );
        assert_eq!(run.plan.hash, expected.plan_hash);
        assert_eq!(
            compile_inline_pure_step_v1(&installed, "pilot", id, &operation, b"{}").unwrap_err(),
            InlinePureStepV1Error::OperationNotEligible
        );
    }

    #[test]
    fn installed_nondefault_ports_are_not_rewritten_to_input_output() {
        let reference = OperationRef {
            id: OperationId("acquisition.html.section".into()),
            revision: 1,
        };
        let contract = OperationContract {
            reference: reference.clone(),
            owner: OperationOwnerId("acquisition".into()),
            inputs: BTreeMap::from([(
                PortId("source".into()),
                ArtifactSchema {
                    id: "evidence.html_snapshot".into(),
                    revision: 1,
                },
            )]),
            outputs: BTreeMap::from([(
                PortId("sections".into()),
                ArtifactSchema {
                    id: "acquisition.document_sections".into(),
                    revision: 1,
                },
            )]),
            invalidates: BTreeSet::new(),
            effects: BTreeSet::new(),
            idempotency: IdempotencyPolicy::Pure,
        };
        let mut installed = TrustedRouteCatalog::default();
        installed
            .register(
                contract.clone(),
                PinnedOwnerRouteV1 {
                    operation: reference.clone(),
                    owner: contract.owner.clone(),
                    contract_hash: contract.fingerprint().unwrap(),
                    workflow_type: OWNER_OPERATION_CHILD_TYPE_V1.into(),
                    task_queue: "alegria-acquisition-pure-owner-v1".into(),
                    build_id: "a".repeat(40),
                },
            )
            .unwrap();
        let (run, _) = compile_inline_pure_step_v1(
            &installed,
            "pilot",
            "8bccca4f-a6e5-46f4-bcc1-3d5983d8d10a",
            &reference,
            br#"{"html":"<h1>Hi</h1>","url":"https://example.test/"}"#,
        )
        .unwrap();
        assert!(run.plan.nodes[0]
            .inputs
            .contains_key(&PortId("source".into())));
        assert!(run.plan.nodes[0]
            .outputs
            .contains_key(&PortId("sections".into())));
    }
}
