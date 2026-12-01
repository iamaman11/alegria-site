//! Reusable, provider-free compilation of an individually selected pure step.
//!
//! The caller supplies an operation reference and its input, not a route,
//! command, SQL grant or DAG. The *installed owner catalog* supplies those
//! contracts. This is authoring only: owner ValidateOnly, SQL admission and
//! the native Temporal Start remain independent mandatory boundaries.

use std::collections::{BTreeMap, BTreeSet};

use thiserror::Error;

use crate::{
    owner_content_hash, preflight_unadmitted_single_operation_v2_start, AdmittedArtifactV1,
    ArtifactBinding, ExecutionPlan, ExternalArtifact, IdempotencyPolicy, OperationDagRunV6,
    OperationInstanceId, OperationNode, OperationRef, OwnerCommandWireV1, PlanHash, RunScope,
    SiteArchitectExpectedStartV1, TrustedRouteCatalog, OPERATION_DAG_RUN_SCHEMA_REVISION_V6,
    PLAN_SCHEMA_REVISION, SITE_ARCHITECT_START_PREFLIGHT_SCHEMA_REVISION_V1,
};

const MAX_INLINE_INPUT_BYTES: usize = 64 * 1024;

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
    if tenant_id.is_empty()
        || tenant_id.len() > 128
        || tenant_id.trim() != tenant_id
        || !tenant_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        || uuid::Uuid::parse_str(run_id)
            .ok()
            .is_none_or(|id| id.is_nil() || id.to_string() != run_id)
    {
        return Err(InlinePureStepV1Error::InvalidScope);
    }
    // The provider-neutral protocol may check only size and envelope shape.
    // Parsing the concrete JSON DTO belongs to the native owner's typed
    // ValidateOnly adapter, not to an unrestricted protocol JSON boundary.
    if input_bytes.is_empty()
        || input_bytes.len() > MAX_INLINE_INPUT_BYTES
        || input_bytes.first() != Some(&b'{')
        || input_bytes.last() != Some(&b'}')
        || !crate::owner_schema_json::is_unique_json_object(input_bytes)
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
    if contract.idempotency != IdempotencyPolicy::Pure
        || !contract.effects.is_empty()
        || contract.inputs.len() != 1
        || contract.outputs.len() != 1
    {
        return Err(InlinePureStepV1Error::OperationNotEligible);
    }
    let (input_port, schema) = contract
        .inputs
        .iter()
        .next()
        .ok_or(InlinePureStepV1Error::OperationNotEligible)?;
    let output_port = contract
        .outputs
        .keys()
        .next()
        .ok_or(InlinePureStepV1Error::OperationNotEligible)?;
    let scope = RunScope {
        tenant_id: tenant_id.into(),
        run_id: run_id.into(),
    };
    let provenance = "inline-user-input-unverified".to_owned();
    let schema = schema.clone();
    let plan = ExecutionPlan {
        schema_revision: PLAN_SCHEMA_REVISION,
        scope: scope.clone(),
        allowed_effects: BTreeSet::new(),
        external_artifacts: BTreeMap::from([(
            "source".into(),
            ExternalArtifact {
                schema: schema.clone(),
                scope: scope.clone(),
                provenance: provenance.clone(),
            },
        )]),
        pinned_contracts: Vec::new(),
        nodes: vec![OperationNode {
            instance: "one_step".into(),
            operation: operation.clone(),
            inputs: BTreeMap::from([(
                input_port.clone(),
                ArtifactBinding::External {
                    artifact: "source".into(),
                },
            )]),
            outputs: BTreeMap::from([(output_port.clone(), "result".into())]),
            after: BTreeSet::new(),
            permitted_effects: BTreeSet::new(),
        }],
        hash: PlanHash(String::new()),
    }
    .seal(installed.catalog())
    .map_err(|_| InlinePureStepV1Error::ContractMismatch)?;
    let routes = installed
        .trusted_snapshot_for([operation])
        .map_err(|_| InlinePureStepV1Error::ContractMismatch)?;
    let run = OperationDagRunV6 {
        schema_revision: OPERATION_DAG_RUN_SCHEMA_REVISION_V6,
        admitted: BTreeMap::from([(
            "source".into(),
            AdmittedArtifactV1 {
                schema,
                scope,
                provenance,
                payload: input_bytes.to_vec(),
            },
        )]),
        owner_commands: BTreeMap::from([(
            "one_step".into(),
            OwnerCommandWireV1 {
                operation: operation.clone(),
                owner: contract.owner.clone(),
                contract_hash: contract
                    .fingerprint()
                    .map_err(|_| InlinePureStepV1Error::ContractMismatch)?,
                command_bytes: b"{}".to_vec(),
            },
        )]),
        pinned_routes: routes,
        plan,
    };
    let expected = SiteArchitectExpectedStartV1 {
        schema_revision: SITE_ARCHITECT_START_PREFLIGHT_SCHEMA_REVISION_V1,
        plan_hash: run.plan.hash.clone(),
        command_hashes: run
            .owner_commands
            .iter()
            .map(|(id, command)| (id.clone(), owner_content_hash(&command.command_bytes)))
            .collect::<BTreeMap<OperationInstanceId, String>>(),
        source_payload_hashes: run
            .admitted
            .iter()
            .map(|(id, artifact)| (id.clone(), owner_content_hash(&artifact.payload)))
            .collect(),
    };
    preflight_unadmitted_single_operation_v2_start(&run, installed, &expected)
        .map_err(|_| InlinePureStepV1Error::ContractMismatch)?;
    Ok((run, expected))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ArtifactSchema, OperationContract, OperationId, OperationOwnerId, PinnedOwnerRouteV1,
        PortId, OWNER_OPERATION_CHILD_TYPE_V1,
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
    fn source_cannot_select_effects_routes_or_unbounded_input() {
        let (installed, operation) = catalog(false);
        let run = "8bccca4f-a6e5-46f4-bcc1-3d5983d8d10a";
        for payload in [
            b"[]".as_slice(),
            b"null",
            b"{",
            b"\"text\"",
            br#"{"raw_text":}"#,
            br#"{"raw_text":"one","raw_text":"two"}"#,
            br#"{"nested":{"a":1,"a":2}}"#,
            br#"{"raw_text":"one"}{"raw_text":"two"}"#,
        ] {
            assert_eq!(
                compile_inline_pure_step_v1(&installed, "pilot", run, &operation, payload)
                    .unwrap_err(),
                InlinePureStepV1Error::InvalidInput
            );
        }
        assert_eq!(
            compile_inline_pure_step_v1(&installed, "pilot", run, &operation, &vec![b'a'; 65537])
                .unwrap_err(),
            InlinePureStepV1Error::InvalidInput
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
