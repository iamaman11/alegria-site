//! Typed, side-effect-free owner preflight for the V2 Temporal DAG parent.
//!
//! The coordinator validates the complete sealed plan before scheduling any
//! owner effect Child. Every owner then independently parses its own command
//! and any already available External payload into concrete Rust DTOs. Future
//! Produced payload bytes do not yet exist: only their pinned schema is
//! validated here, and the receiving effect owner must validate actual bytes
//! again after the producer completed and before its own external effect.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{
    operation_dag_parent_workflow_id_v2, owner_content_hash, AdmittedArtifactV1, ArtifactBinding,
    ArtifactSchema, ContractHash, OperationContract, OperationDagRunV6, OperationInstanceId,
    OperationOwnerId, OperationRef, PlanHash, PortId, RunScope, TemporalExecutionIdentityV4,
    OPERATION_DAG_RUN_SCHEMA_REVISION_V6, OWNER_OPERATION_CHILD_TYPE_V1,
};

pub const OWNER_VALIDATION_CHILD_TYPE_V1: &str = "AlegriaOwnerValidateV1Workflow";
pub const OWNER_VALIDATION_SCHEMA_REVISION_V1: u16 = 1;
/// Separate history-visible completion type on the existing V2 parent queue.
/// Never reinterpret an executable V2 parent as a validation-only run.
pub const OWNER_VALIDATION_PARENT_TYPE_V1: &str = "AlegriaOwnerValidationParentV1Workflow";

/// One pure validation Child per DAG operation, pinned to the same owner
/// Task Queue as the eventual effect Child. There is no generic SQL/RPC
/// parser and no cross-provider command in this versioned wire.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnerValidationRequestV1 {
    pub schema_revision: u16,
    pub parent: TemporalExecutionIdentityV4,
    pub plan_hash: PlanHash,
    pub scope: RunScope,
    pub instance: OperationInstanceId,
    pub operation: OperationRef,
    pub owner: OperationOwnerId,
    pub contract_hash: ContractHash,
    pub command_bytes: Vec<u8>,
    pub input_schemas: BTreeMap<PortId, ArtifactSchema>,
    /// Actual immutable, previously admitted bytes available before effects.
    pub external_inputs: BTreeMap<PortId, AdmittedArtifactV1>,
    /// The upstream bytes do not exist yet. Owners validate the exact static
    /// schema here and validate real Produced payloads before their effect.
    pub produced_input_ports: BTreeSet<PortId>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnerValidationResultV1 {
    pub schema_revision: u16,
    pub request_hash: String,
    pub operation: OperationRef,
    pub owner: OperationOwnerId,
    pub contract_hash: ContractHash,
    pub accepted: bool,
}

#[derive(Debug, Error)]
pub enum OwnerValidationError {
    #[error("invalid owner validation preflight request")]
    InvalidRequest,
    #[error("owner validation result does not attest the exact request")]
    InvalidResult,
    #[error("owner validation JSON serialization failed: {0}")]
    Serialization(#[from] serde_json::Error),
}

/// A parent/run/plan-scoped Child ID, never aliasing an effect Child ID.
pub fn owner_validation_child_workflow_id_v1(
    parent: &TemporalExecutionIdentityV4,
    plan_hash: &PlanHash,
    instance: &OperationInstanceId,
) -> String {
    // The server-issued parent Run ID distinguishes a new execution of the
    // same sealed plan from a previous terminated/continued execution.
    let run_hash = blake3::hash(parent.run_id.as_bytes());
    let instance_hash = blake3::hash(instance.as_str().as_bytes());
    format!(
        "alegria-owner-validate-v1-{}-{}-{}",
        &run_hash.to_hex().as_str()[..16],
        plan_hash.as_str(),
        &instance_hash.to_hex().as_str()[..16]
    )
}

impl OwnerValidationRequestV1 {
    pub fn request_hash(&self) -> Result<String, serde_json::Error> {
        Ok(owner_content_hash(&serde_json::to_vec(self)?))
    }

    pub fn validate_shape(&self) -> Result<(), OwnerValidationError> {
        if self.schema_revision != OWNER_VALIDATION_SCHEMA_REVISION_V1
            || self.parent.workflow_id != operation_dag_parent_workflow_id_v2(&self.scope.run_id)
            || self.parent.run_id.trim().is_empty()
            || self.scope.run_id.trim().is_empty()
            || self.scope.tenant_id.trim().is_empty()
            || self.plan_hash.as_str().is_empty()
            || self.instance.as_str().is_empty()
            || self.operation.id.as_str().is_empty()
            || self.owner.as_str().is_empty()
            || self.contract_hash.as_str().is_empty()
            || self.command_bytes.is_empty()
            || self
                .external_inputs
                .keys()
                .any(|key| self.produced_input_ports.contains(key))
            || self.input_schemas.len()
                != self.external_inputs.len() + self.produced_input_ports.len()
            || self.external_inputs.iter().any(|(port, value)| {
                self.input_schemas.get(port) != Some(&value.schema)
                    || value.scope != self.scope
                    || value.provenance.trim().is_empty()
            })
            || self
                .produced_input_ports
                .iter()
                .any(|port| !self.input_schemas.contains_key(port))
        {
            return Err(OwnerValidationError::InvalidRequest);
        }
        Ok(())
    }

    /// Common owner-side preflight: exact contract and command envelope.
    /// Produced ports are structurally checked here and decoded only after
    /// the actual producer completes. This method conveys no effect authority.
    pub fn verify_contract(
        &self,
        contract: &OperationContract,
        expected_command: &[u8],
    ) -> Result<(), OwnerValidationError> {
        self.validate_shape()?;
        if self.operation != contract.reference
            || self.owner != contract.owner
            || contract.fingerprint().ok().as_ref() != Some(&self.contract_hash)
            || self.input_schemas != contract.inputs
            || self.command_bytes != expected_command
        {
            return Err(OwnerValidationError::InvalidRequest);
        }
        Ok(())
    }

    /// Validate one registered input before execution. External bytes can
    /// be decoded now; None means the actual Produced bytes are deferred.
    /// An owner must explicitly support deferred provenance before accepting.
    pub fn single_input_payload(
        &self,
        contract: &OperationContract,
        expected_command: &[u8],
    ) -> Result<Option<&[u8]>, OwnerValidationError> {
        self.verify_contract(contract, expected_command)?;
        if contract.inputs.len() != 1 {
            return Err(OwnerValidationError::InvalidRequest);
        }
        Ok(self
            .external_inputs
            .values()
            .next()
            .map(|input| input.payload.as_slice()))
    }

    /// The restricted external-only adapter retains its existing guarantees.
    pub fn single_external_payload(
        &self,
        contract: &OperationContract,
        expected_command: &[u8],
    ) -> Result<&[u8], OwnerValidationError> {
        self.single_input_payload(contract, expected_command)?
            .ok_or(OwnerValidationError::InvalidRequest)
    }

    /// Independently check a server-observed ValidateOnly request against the
    /// immutable DAG parent start input. This is a *structural* check shared
    /// by every owner operator, not approval of another owner's business DTO
    /// or authority to issue an effect admission.
    pub fn verify_against_run(&self, run: &OperationDagRunV6) -> Result<(), OwnerValidationError> {
        self.validate_shape()?;
        if run.schema_revision != OPERATION_DAG_RUN_SCHEMA_REVISION_V6
            || run.plan.canonical_hash().ok() != Some(run.plan.hash.clone())
            || self.scope != run.plan.scope
            || self.plan_hash != run.plan.hash
        {
            return Err(OwnerValidationError::InvalidRequest);
        }
        let node = run
            .plan
            .nodes
            .iter()
            .filter(|node| node.instance == self.instance)
            .collect::<Vec<_>>();
        if node.len() != 1 {
            return Err(OwnerValidationError::InvalidRequest);
        }
        let node = node[0];
        let command = run.owner_commands.get(&node.instance);
        let matching_contracts = run
            .plan
            .pinned_contracts
            .iter()
            .filter(|pinned| pinned.reference == node.operation)
            .collect::<Vec<_>>();
        let matching_routes = run
            .pinned_routes
            .iter()
            .filter(|route| route.operation == node.operation)
            .collect::<Vec<_>>();
        if self.operation != node.operation
            || command.is_none_or(|command| {
                command.operation != self.operation
                    || command.owner != self.owner
                    || command.contract_hash != self.contract_hash
                    || command.command_bytes != self.command_bytes
            })
            || matching_contracts.len() != 1
            || matching_contracts[0].fingerprint != self.contract_hash
            || matching_routes.len() != 1
            || matching_routes[0].owner != self.owner
            || matching_routes[0].contract_hash != self.contract_hash
            || matching_routes[0].workflow_type != OWNER_OPERATION_CHILD_TYPE_V1
            || matching_routes[0].task_queue.trim().is_empty()
            || matching_routes[0].build_id.trim().is_empty()
            || node.inputs.len() != self.input_schemas.len()
            || node.inputs.iter().any(|(port, source)| {
                if !self.input_schemas.contains_key(port) {
                    return true;
                }
                match source {
                    ArtifactBinding::External { artifact } => {
                        let admitted = run.admitted.get(artifact);
                        let declared = run.plan.external_artifacts.get(artifact);
                        self.external_inputs.get(port) != admitted
                            || admitted.is_none_or(|value| {
                                self.input_schemas.get(port) != Some(&value.schema)
                            })
                            || declared.is_none_or(|value| {
                                admitted.is_none_or(|actual| {
                                    actual.schema != value.schema
                                        || actual.scope != value.scope
                                        || actual.provenance != value.provenance
                                })
                            })
                            || self.produced_input_ports.contains(port)
                    }
                    ArtifactBinding::Produced {
                        producer,
                        port: producer_port,
                        artifact,
                    } => {
                        // A Produced port is not merely a promise that some
                        // bytes will arrive later. Independently bind it to
                        // exactly one producer's declared output in the
                        // immutable parent History, before any owner effect.
                        // The actual bytes/schema/receipt are still checked
                        // by the receiving owner after that Child completes.
                        let mut producers = run
                            .plan
                            .nodes
                            .iter()
                            .filter(|source| &source.instance == producer);
                        let valid_producer = match (producers.next(), producers.next()) {
                            (Some(source), None) => {
                                source.outputs.get(producer_port) == Some(artifact)
                            }
                            _ => false,
                        };
                        !self.produced_input_ports.contains(port)
                            || self.external_inputs.contains_key(port)
                            || run.plan.external_artifacts.contains_key(artifact)
                            || !valid_producer
                    }
                }
            })
        {
            return Err(OwnerValidationError::InvalidRequest);
        }
        Ok(())
    }
}

impl OwnerValidationResultV1 {
    pub fn accepted(request: &OwnerValidationRequestV1) -> Result<Self, OwnerValidationError> {
        request.validate_shape()?;
        Ok(Self {
            schema_revision: OWNER_VALIDATION_SCHEMA_REVISION_V1,
            request_hash: request.request_hash()?,
            operation: request.operation.clone(),
            owner: request.owner.clone(),
            contract_hash: request.contract_hash.clone(),
            accepted: true,
        })
    }

    /// Verify the response belongs to this exact request, regardless of its
    /// decision. A negative decision remains a refusal, never admission.
    pub fn verify_binding(
        &self,
        request: &OwnerValidationRequestV1,
    ) -> Result<(), OwnerValidationError> {
        request.validate_shape()?;
        if self.schema_revision != OWNER_VALIDATION_SCHEMA_REVISION_V1
            || self.request_hash != request.request_hash()?
            || self.operation != request.operation
            || self.owner != request.owner
            || self.contract_hash != request.contract_hash
        {
            return Err(OwnerValidationError::InvalidResult);
        }
        Ok(())
    }

    pub fn verify_success(
        &self,
        request: &OwnerValidationRequestV1,
    ) -> Result<(), OwnerValidationError> {
        self.verify_binding(request)?;
        if !self.accepted {
            return Err(OwnerValidationError::InvalidResult);
        }
        Ok(())
    }
}

/// A report contains only exact accepted validation decisions. Produced
/// ports remain deferred until an actual upstream payload exists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnerValidationStepV1 {
    pub operation: OperationRef,
    pub owner: OperationOwnerId,
    pub contract_hash: ContractHash,
    pub request_hash: String,
    pub deferred_input_ports: BTreeSet<PortId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnerValidationReportV1 {
    pub schema_revision: u16,
    pub plan_hash: PlanHash,
    pub steps: BTreeMap<OperationInstanceId, OwnerValidationStepV1>,
}

impl OwnerValidationReportV1 {
    /// Reconstruct the report from exact requests and successful typed
    /// decisions. It is not effect admission and contains no business output.
    pub fn from_observed(
        run: &OperationDagRunV6,
        parent: &TemporalExecutionIdentityV4,
        observations: &[(OwnerValidationRequestV1, OwnerValidationResultV1)],
    ) -> Result<Self, OwnerValidationError> {
        if observations.len() != run.plan.nodes.len()
            || observations.is_empty()
            || !run.plan.allowed_effects.is_empty()
            || run
                .plan
                .nodes
                .iter()
                .any(|node| !node.permitted_effects.is_empty())
        {
            return Err(OwnerValidationError::InvalidRequest);
        }
        let mut steps = BTreeMap::new();
        for (request, result) in observations {
            request.verify_against_run(run)?;
            if &request.parent != parent {
                return Err(OwnerValidationError::InvalidRequest);
            }
            result.verify_success(request)?;
            let previous = steps.insert(
                request.instance.clone(),
                OwnerValidationStepV1 {
                    operation: request.operation.clone(),
                    owner: request.owner.clone(),
                    contract_hash: request.contract_hash.clone(),
                    request_hash: result.request_hash.clone(),
                    deferred_input_ports: request.produced_input_ports.clone(),
                },
            );
            if previous.is_some() {
                return Err(OwnerValidationError::InvalidResult);
            }
        }
        Ok(Self {
            schema_revision: OWNER_VALIDATION_SCHEMA_REVISION_V1,
            plan_hash: run.plan.hash.clone(),
            steps,
        })
    }
}

#[cfg(test)]
mod contract_tests {
    use super::*;
    use crate::{IdempotencyPolicy, OperationContract};

    #[test]
    fn common_preflight_accepts_registered_contract_and_rejects_changed_envelope() {
        let mut contract = OperationContract::pure_single_port(
            OperationRef {
                id: "fixture.new_operation".into(),
                revision: 1,
            },
            "fixture_owner".into(),
            ArtifactSchema {
                id: "fixture.request".into(),
                revision: 1,
            },
            ArtifactSchema {
                id: "fixture.result".into(),
                revision: 1,
            },
        );
        contract.effects.insert("fixture.new_effect".into());
        contract.idempotency = IdempotencyPolicy::Idempotent;
        let scope = RunScope {
            tenant_id: "fixture".into(),
            run_id: "fixture-run".into(),
        };
        let port = PortId::from("input");
        let mut request = OwnerValidationRequestV1 {
            schema_revision: OWNER_VALIDATION_SCHEMA_REVISION_V1,
            parent: TemporalExecutionIdentityV4 {
                workflow_id: operation_dag_parent_workflow_id_v2(&scope.run_id),
                run_id: "fixture-parent".into(),
            },
            plan_hash: PlanHash("fixture-plan".into()),
            scope: scope.clone(),
            instance: "fixture-node".into(),
            operation: contract.reference.clone(),
            owner: contract.owner.clone(),
            contract_hash: contract.fingerprint().unwrap(),
            command_bytes: b"{}".to_vec(),
            input_schemas: contract.inputs.clone(),
            external_inputs: BTreeMap::from([(
                port.clone(),
                AdmittedArtifactV1 {
                    schema: contract.inputs[&port].clone(),
                    scope,
                    provenance: "fixture-input".into(),
                    payload: b"{}".to_vec(),
                },
            )]),
            produced_input_ports: BTreeSet::new(),
        };
        assert_eq!(
            request.single_external_payload(&contract, b"{}").unwrap(),
            b"{}"
        );
        assert_eq!(
            request.single_input_payload(&contract, b"{}").unwrap(),
            Some(b"{}".as_slice())
        );
        assert!(request.verify_contract(&contract, b"[]").is_err());
        let mut changed = contract.clone();
        changed.reference.revision += 1;
        assert!(request.verify_contract(&changed, b"{}").is_err());
        let mut changed = request.clone();
        changed
            .external_inputs
            .get_mut(&port)
            .unwrap()
            .scope
            .tenant_id = "foreign".into();
        assert!(changed.verify_contract(&contract, b"{}").is_err());

        // Produced input is structurally compatible, but the external-only
        // owner must refuse it until its own provenance policy is implemented.
        request.external_inputs.clear();
        request.produced_input_ports.insert(port);
        assert!(request.verify_contract(&contract, b"{}").is_ok());
        assert_eq!(
            request.single_input_payload(&contract, b"{}").unwrap(),
            None
        );
        assert!(request.single_external_payload(&contract, b"{}").is_err());
        request.produced_input_ports.clear();
        assert!(request.single_input_payload(&contract, b"{}").is_err());
    }
}
