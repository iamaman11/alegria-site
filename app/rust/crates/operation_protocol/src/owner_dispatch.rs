//! Provider-neutral, immutable boundary between a checked operation DAG and
//! independently deployed Temporal effect owners.
//!
//! No provider-specific input, SDK, SQL statement, URL, Task Queue or enum
//! lives in this module. The trusted runner registers owner routes; the
//! untrusted plan can only *select* those registered operation contracts.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{
    checked_execution_key, ArtifactBinding, ArtifactId, ArtifactSchema, CheckedDispatch,
    ContractCatalog, ContractHash, ExecutionPlan, OperationContract, OperationInstanceId,
    OperationOwnerId, OperationRef, PlanError, PortId, RunScope, TemporalExecutionIdentityV4,
};

pub const OPERATION_DAG_RUN_SCHEMA_REVISION_V6: u16 = 6;
pub const OPERATION_DAG_PARENT_TYPE: &str = "AlegriaOperationDagV1Workflow";
pub const OPERATION_DAG_PARENT_QUEUE: &str = "alegria-operation-dag-v1";
/// Parallel ready-wave scheduling changes Temporal's history-visible command
/// order, so the V1 parent is frozen and V2 has a different Workflow identity.
pub const OPERATION_DAG_PARENT_TYPE_V2: &str = "AlegriaOperationDagV2Workflow";
pub const OPERATION_DAG_PARENT_QUEUE_V2: &str = "alegria-operation-dag-v2";
pub const OPERATION_DAG_PARENT_WORKFLOW_ID_PREFIX_V2: &str = "alegria-operation-dag-v2-";
/// The domain/business RunScope is NOT the Temporal parent Workflow ID or
/// the server-generated Temporal Workflow Run ID. In particular it must not
/// collide with a still-active `seo_site_build` Workflow for the same Truth
/// run. This deterministic namespace applies only to the new generic parent.
pub const OPERATION_DAG_PARENT_WORKFLOW_ID_PREFIX: &str = "alegria-operation-dag-v1-";

pub fn operation_dag_parent_workflow_id(business_run_id: &str) -> String {
    format!("{OPERATION_DAG_PARENT_WORKFLOW_ID_PREFIX}{business_run_id}")
}
pub fn operation_dag_parent_workflow_id_v2(business_run_id: &str) -> String {
    format!("{OPERATION_DAG_PARENT_WORKFLOW_ID_PREFIX_V2}{business_run_id}")
}
/// All owners implement the same typed Temporal child ABI on separate queues.
/// A client can never select an arbitrary Workflow type from plan data.
pub const OWNER_OPERATION_CHILD_TYPE_V1: &str = "AlegriaOwnerOperationV1Workflow";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "mcp-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct AdmittedArtifactV1 {
    pub schema: ArtifactSchema,
    pub scope: RunScope,
    pub provenance: String,
    pub payload: Vec<u8>,
}

/// Command bytes are decoded as a concrete Rust Input ONLY by their owner.
/// The generic runner verifies the operation/owner/contract and binds bytes
/// to the exact declared artifact ports before scheduling external effects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnerCommandWireV1 {
    pub operation: OperationRef,
    pub owner: OperationOwnerId,
    pub contract_hash: ContractHash,
    pub command_bytes: Vec<u8>,
}

/// Retains the exact producer-to-consumer edge as well as the byte payload.
/// The owner verifies its admitted parent History plan before any effect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoundArtifactV1 {
    pub artifact_id: ArtifactId,
    pub source: ArtifactBinding,
    pub artifact: AdmittedArtifactV1,
    /// External artifacts must have no producer proof. Produced artifacts
    /// must bind the exact earlier owner child result and receipt bytes.
    /// This deterministic claim is NOT itself independent History attestation:
    /// the receiving owner operator checks server parent/child Histories.
    pub produced_evidence: Option<ProducedArtifactEvidenceV1>,
}

/// Deterministic digest of a *completed* upstream typed Temporal child result.
/// No arbitrary plan can manufacture this in the generic DAG machine. A
/// receiving owner must corroborate the hashes against the parent's actual
/// ChildWorkflowExecutionCompleted event and the owner's durable receipt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "mcp-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ProducedArtifactEvidenceV1 {
    pub producer: OperationInstanceId,
    pub port: PortId,
    pub artifact_id: ArtifactId,
    pub dispatch_execution_key: String,
    pub child_workflow_id: String,
    /// Blake3 hash of canonical `serde_json::to_vec(OwnerResultV1)` bytes.
    pub result_hash: String,
    pub receipt_hash: String,
    pub payload_hash: String,
}

/// Exact child Workflow ID used by the generic parent and independently
/// checked by owner operators against server-observed Temporal History.
pub fn owner_child_workflow_id(dispatch_execution_key: &str) -> String {
    format!("alegria-owner-operation-v1-{dispatch_execution_key}")
}

/// Parallel V2 runs MUST never address the same Temporal Child ID as V1:
/// checked dispatch keys are deliberately independent of parent version.
pub(crate) const OWNER_CHILD_WORKFLOW_ID_PREFIX_V2: &str = "alegria-owner-operation-v2-";

pub fn owner_child_workflow_id_v2(dispatch_execution_key: &str) -> String {
    format!("{OWNER_CHILD_WORKFLOW_ID_PREFIX_V2}{dispatch_execution_key}")
}

fn expected_owner_child_id_for_parent(
    dispatch_execution_key: &str,
    parent_workflow_id: &str,
) -> String {
    if parent_workflow_id.starts_with(OPERATION_DAG_PARENT_WORKFLOW_ID_PREFIX_V2) {
        owner_child_workflow_id_v2(dispatch_execution_key)
    } else {
        owner_child_workflow_id(dispatch_execution_key)
    }
}

pub(crate) fn is_canonical_blake3_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Snapshot from a trusted route catalog, recorded in Temporal start History
/// so replay cannot silently dispatch old effects to a different deployment.
/// The caller-supplied copy has NO authority unless it equals that catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinnedOwnerRouteV1 {
    pub operation: OperationRef,
    pub owner: OperationOwnerId,
    pub contract_hash: ContractHash,
    pub workflow_type: String,
    pub task_queue: String,
    pub build_id: String,
}

/// Versioned owner-neutral DAG start input. The user-provided plan contains
/// no arbitrary SQL, URL, provider SDK or Dynamic Workflow route.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperationDagRunV6 {
    pub schema_revision: u16,
    pub plan: ExecutionPlan,
    pub admitted: BTreeMap<ArtifactId, AdmittedArtifactV1>,
    pub owner_commands: BTreeMap<OperationInstanceId, OwnerCommandWireV1>,
    pub pinned_routes: Vec<PinnedOwnerRouteV1>,
}

pub const OWNER_INVOCATION_SCHEMA_REVISION: u16 = 1;

/// A stable Temporal child input independent of any provider's command type.
/// The effect owner decodes command_bytes as its concrete Rust Input type and
/// independently validates server-issued parent/child History and admission.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnerInvocationV1 {
    pub schema_revision: u16,
    pub parent: TemporalExecutionIdentityV4,
    pub checked_dispatch: CheckedDispatch,
    pub command_bytes: Vec<u8>,
    pub bound_inputs: BTreeMap<PortId, BoundArtifactV1>,
}

/// One effect result can materialize zero or more versioned output ports.
/// Each payload is checked against the declared contract before becoming an
/// input of another owner. This result alone is NOT an authorization: the
/// effect owner must independently attest its Temporal History and receipt.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "mcp-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct OwnerResultV1 {
    pub dispatch_execution_key: String,
    pub outputs: BTreeMap<PortId, AdmittedArtifactV1>,
    pub receipt_bytes: Vec<u8>,
}

/// Stable canonical digest input shared by the generic parent and independent
/// owner. Ports are sorted by BTreeMap, and the complete artifact envelope
/// (including actual payload) contributes to checked_dispatch.input_hash.
pub fn canonical_owner_dispatch_input_bytes(
    bound_inputs: &BTreeMap<PortId, BoundArtifactV1>,
    command_bytes: &[u8],
) -> Result<Vec<u8>, serde_json::Error> {
    serde_json::to_vec(&(
        OWNER_INVOCATION_SCHEMA_REVISION,
        bound_inputs,
        command_bytes,
    ))
}

/// An independent owner can recompute this from the previous child's
/// server-observed completed result; a provenance string is not proof.
pub fn canonical_owner_result_hash(result: &OwnerResultV1) -> Result<String, serde_json::Error> {
    Ok(owner_content_hash(&serde_json::to_vec(result)?))
}

/// Provider-neutral byte digest used for receipt and artifact evidence.
pub fn owner_content_hash(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

#[derive(Debug, Error)]
pub enum RouteCatalogError {
    #[error(transparent)]
    Plan(#[from] PlanError),
    #[error("route is not a complete, immutable owner contract")]
    InvalidRoute,
    #[error("owner route already registered for {0:?}")]
    Duplicate(OperationRef),
    #[error("unregistered owner route for {0:?}")]
    Unregistered(OperationRef),
    #[error("owner route does not match checked dispatch for {0:?}")]
    MismatchedDispatch(OperationRef),
    #[error("untrusted route snapshot differs from configured route catalog")]
    UntrustedRouteSnapshot,
    #[error("run schema revision {0} is unsupported")]
    UnsupportedRunSchema(u16),
    #[error("owner invocation has mismatched exact operation, scope or bytes")]
    InvalidInvocation,
    #[error("Produced input does not match the independently observed completed producer")]
    InvalidProducedCompletion,
    #[error("owner result has invalid dispatch, schema, scope or provenance")]
    InvalidOwnerResult,
    #[error("owner invocation or output JSON serialization failed: {0}")]
    Serialization(#[from] serde_json::Error),
}

impl OwnerInvocationV1 {
    /// One registered bound input, regardless of its delivery source.
    /// This is a structural check only. A Produced input additionally needs
    /// independent server History and any required durable effect admission.
    pub fn single_bound_input(
        &self,
        contract: &OperationContract,
        expected_command: &[u8],
    ) -> Result<&BoundArtifactV1, RouteCatalogError> {
        let checked = &self.checked_dispatch;
        if checked.operation != contract.reference
            || checked.owner != contract.owner
            || checked.effects != contract.effects
            || checked.idempotency != contract.idempotency
            || self.command_bytes != expected_command
            || contract.inputs.len() != 1
            || self.bound_inputs.len() != 1
        {
            return Err(RouteCatalogError::InvalidInvocation);
        }
        let (port, bound) = self
            .bound_inputs
            .iter()
            .next()
            .ok_or(RouteCatalogError::InvalidInvocation)?;
        self.verify_input_binding(contract, port, bound)?;
        Ok(bound)
    }

    /// Strict external-only adapter for owners whose admission still requires
    /// caller-authored input. This does not silently opt them into Produced.
    pub fn single_external_payload(
        &self,
        contract: &OperationContract,
        expected_command: &[u8],
    ) -> Result<&[u8], RouteCatalogError> {
        let bound = self.single_bound_input(contract, expected_command)?;
        if !matches!(&bound.source, ArtifactBinding::External { .. }) {
            return Err(RouteCatalogError::InvalidInvocation);
        }
        Ok(bound.artifact.payload.as_slice())
    }

    fn verify_input_binding(
        &self,
        contract: &OperationContract,
        port: &PortId,
        bound: &BoundArtifactV1,
    ) -> Result<(), RouteCatalogError> {
        let source_artifact = match (&bound.source, &bound.produced_evidence) {
            (ArtifactBinding::External { artifact }, None) => artifact,
            (
                ArtifactBinding::Produced {
                    producer,
                    port: producer_port,
                    artifact,
                },
                Some(proof),
            ) if proof.producer == *producer
                && proof.port == *producer_port
                && proof.artifact_id == *artifact
                && is_canonical_blake3_hash(&proof.dispatch_execution_key)
                && proof.child_workflow_id
                    == expected_owner_child_id_for_parent(
                        &proof.dispatch_execution_key,
                        &self.parent.workflow_id,
                    )
                && is_canonical_blake3_hash(&proof.result_hash)
                && is_canonical_blake3_hash(&proof.receipt_hash)
                && proof.payload_hash == owner_content_hash(&bound.artifact.payload) =>
            {
                artifact
            }
            _ => return Err(RouteCatalogError::InvalidInvocation),
        };
        if source_artifact != &bound.artifact_id
            || contract.inputs.get(port) != Some(&bound.artifact.schema)
            || bound.artifact.scope != self.checked_dispatch.scope
            || bound.artifact.provenance.trim().is_empty()
        {
            return Err(RouteCatalogError::InvalidInvocation);
        }
        Ok(())
    }

    pub fn verify_integrity(&self, catalog: &TrustedRouteCatalog) -> Result<(), RouteCatalogError> {
        if self.schema_revision != OWNER_INVOCATION_SCHEMA_REVISION
            || self.parent.workflow_id.trim().is_empty()
            || self.parent.run_id.trim().is_empty()
            || (self.parent.workflow_id
                != operation_dag_parent_workflow_id(&self.checked_dispatch.scope.run_id)
                && self.parent.workflow_id
                    != operation_dag_parent_workflow_id_v2(&self.checked_dispatch.scope.run_id))
            || self.command_bytes.is_empty()
        {
            return Err(RouteCatalogError::InvalidInvocation);
        }
        let contract = catalog
            .catalog()
            .contract(&self.checked_dispatch.operation)
            .ok_or_else(|| {
                RouteCatalogError::Unregistered(self.checked_dispatch.operation.clone())
            })?;
        catalog.route_for_dispatch(&self.checked_dispatch)?;
        if self.bound_inputs.len() != contract.inputs.len()
            || self.bound_inputs.keys().collect::<BTreeSet<_>>()
                != contract.inputs.keys().collect::<BTreeSet<_>>()
        {
            return Err(RouteCatalogError::InvalidInvocation);
        }
        for (port, bound) in &self.bound_inputs {
            self.verify_input_binding(contract, port, bound)?;
        }
        let bytes = canonical_owner_dispatch_input_bytes(&self.bound_inputs, &self.command_bytes)?;
        let digest = blake3::hash(&bytes).to_hex().to_string();
        if digest != self.checked_dispatch.input_hash
            || checked_execution_key(&self.checked_dispatch, &digest)
                .map_err(|_| RouteCatalogError::InvalidInvocation)?
                != self.checked_dispatch.execution_key
        {
            return Err(RouteCatalogError::InvalidInvocation);
        }
        Ok(())
    }

    /// Compare a consumed `Produced` port with the *actual* preceding child
    /// invocation and typed result observed in Temporal server History.
    ///
    /// IMPORTANT: the caller MUST obtain these arguments independently from
    /// server parent/child Histories and confirm the producer's durable receipt
    /// with its own authorized operator. Reading an invocation supplied by the
    /// DAG author, or merely checking self-consistent hashes, is not admission.
    /// This helper contains no provider-specific DTO, SDK or service access.
    pub fn verify_produced_input_from_observed_completion(
        &self,
        input_port: &PortId,
        producer_invocation: &OwnerInvocationV1,
        producer_result: &OwnerResultV1,
    ) -> Result<(), RouteCatalogError> {
        let invalid = || RouteCatalogError::InvalidProducedCompletion;
        let bound = self.bound_inputs.get(input_port).ok_or_else(invalid)?;
        let (producer, producer_port, artifact_id) = match &bound.source {
            ArtifactBinding::Produced {
                producer,
                port,
                artifact,
            } => (producer, port, artifact),
            ArtifactBinding::External { .. } => return Err(invalid()),
        };
        let proof = bound.produced_evidence.as_ref().ok_or_else(invalid)?;
        let upstream = &producer_invocation.checked_dispatch;
        if self.schema_revision != OWNER_INVOCATION_SCHEMA_REVISION
            || producer_invocation.schema_revision != OWNER_INVOCATION_SCHEMA_REVISION
            || (self.parent.workflow_id
                != operation_dag_parent_workflow_id(&self.checked_dispatch.scope.run_id)
                && self.parent.workflow_id
                    != operation_dag_parent_workflow_id_v2(&self.checked_dispatch.scope.run_id))
            || self.parent.run_id.trim().is_empty()
            || self.parent != producer_invocation.parent
            || producer_invocation.command_bytes.is_empty()
            || upstream.scope != self.checked_dispatch.scope
            || upstream.plan_hash != self.checked_dispatch.plan_hash
            || upstream.instance != *producer
            || upstream.instance == self.checked_dispatch.instance
            || producer_result.dispatch_execution_key != upstream.execution_key
            || producer_result.receipt_bytes.is_empty()
            || proof.producer != *producer
            || proof.port != *producer_port
            || proof.artifact_id != *artifact_id
            || bound.artifact_id != *artifact_id
            || proof.dispatch_execution_key != upstream.execution_key
            || proof.child_workflow_id
                != expected_owner_child_id_for_parent(
                    &upstream.execution_key,
                    &self.parent.workflow_id,
                )
        {
            return Err(invalid());
        }

        // A completed child start input must have the same checked dispatch
        // identity as the one recorded in parent History. Hash the real wire
        // bytes, not an upstream claim stored in Produced evidence.
        let upstream_input = canonical_owner_dispatch_input_bytes(
            &producer_invocation.bound_inputs,
            &producer_invocation.command_bytes,
        )?;
        let upstream_input_hash = owner_content_hash(&upstream_input);
        if upstream.input_hash != upstream_input_hash
            || checked_execution_key(upstream, &upstream_input_hash).map_err(|_| invalid())?
                != upstream.execution_key
        {
            return Err(invalid());
        }
        let actual_artifact = producer_result
            .outputs
            .get(producer_port)
            .ok_or_else(invalid)?;
        if actual_artifact != &bound.artifact
            || actual_artifact.scope != self.checked_dispatch.scope
            || actual_artifact.provenance.trim().is_empty()
            || proof.payload_hash != owner_content_hash(&actual_artifact.payload)
            || proof.receipt_hash != owner_content_hash(&producer_result.receipt_bytes)
            || proof.result_hash != canonical_owner_result_hash(producer_result)?
        {
            return Err(invalid());
        }
        Ok(())
    }
}

/// Failure to construct a transport envelope, not a business failure.
#[derive(Debug, Error)]
pub enum OwnerPayloadResultError {
    #[error("owner payload receipt serialization failed")]
    Wire(#[from] serde_json::Error),
    #[error(transparent)]
    Budget(#[from] crate::JsonBudgetError),
    #[error(transparent)]
    Integrity(#[from] RouteCatalogError),
}

/// Common payload receipt for owners that have already performed their
/// subject-specific work. This is not a durable transaction receipt and
/// does not replace independent readback or server History verification.
#[derive(Serialize)]
struct OwnerPayloadReceiptV1<'a> {
    schema_revision: u16,
    operation: &'a OperationRef,
    dispatch_execution_key: &'a str,
    plan_hash: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    observed_at: Option<&'a str>,
    payload_hash: String,
}

impl OwnerResultV1 {
    /// Materialize a single typed output with the common payload receipt.
    /// The caller serializes its concrete Output DTO, and retains ownership
    /// of all domain validation, durable evidence and effect semantics.
    pub fn from_single_payload(
        dispatch: &CheckedDispatch,
        catalog: &TrustedRouteCatalog,
        payload: Vec<u8>,
        provenance_namespace: &str,
        observed_at: Option<&str>,
    ) -> Result<Self, OwnerPayloadResultError> {
        let contract = catalog
            .catalog()
            .contract(&dispatch.operation)
            .ok_or_else(|| RouteCatalogError::Unregistered(dispatch.operation.clone()))?;
        if contract.outputs.len() != 1
            || provenance_namespace.trim().is_empty()
            || observed_at.is_some_and(|value| value.trim().is_empty())
        {
            return Err(RouteCatalogError::InvalidOwnerResult.into());
        }
        let (port, schema) = contract
            .outputs
            .iter()
            .next()
            .ok_or(RouteCatalogError::InvalidOwnerResult)?;
        let receipt_bytes = serde_json::to_vec(&OwnerPayloadReceiptV1 {
            schema_revision: 1,
            operation: &dispatch.operation,
            dispatch_execution_key: &dispatch.execution_key,
            plan_hash: dispatch.plan_hash.as_str(),
            observed_at,
            payload_hash: owner_content_hash(&payload),
        })?;
        let result = Self {
            dispatch_execution_key: dispatch.execution_key.clone(),
            outputs: BTreeMap::from([(
                port.clone(),
                AdmittedArtifactV1 {
                    schema: schema.clone(),
                    scope: dispatch.scope.clone(),
                    provenance: format!("{provenance_namespace}:{}", dispatch.execution_key),
                    payload,
                },
            )]),
            receipt_bytes,
        };
        crate::enforce_json_budget(&result, crate::DAG_MAX_RESULT_BYTES, "Owner result")?;
        result.verify_integrity(dispatch, catalog)?;
        Ok(result)
    }

    /// Actual owner state is confirmed by its own server History/receipt.
    /// This checks the *shape* before materializing outputs into the DAG.
    pub fn verify_integrity(
        &self,
        dispatch: &CheckedDispatch,
        catalog: &TrustedRouteCatalog,
    ) -> Result<(), RouteCatalogError> {
        let contract = catalog
            .catalog()
            .contract(&dispatch.operation)
            .ok_or_else(|| RouteCatalogError::Unregistered(dispatch.operation.clone()))?;
        catalog.route_for_dispatch(dispatch)?;
        if self.dispatch_execution_key != dispatch.execution_key
            || self.receipt_bytes.is_empty()
            || self.outputs.keys().collect::<BTreeSet<_>>()
                != contract.outputs.keys().collect::<BTreeSet<_>>()
        {
            return Err(RouteCatalogError::InvalidOwnerResult);
        }
        for (port, artifact) in &self.outputs {
            if contract.outputs.get(port) != Some(&artifact.schema)
                || artifact.scope != dispatch.scope
                || artifact.provenance.trim().is_empty()
            {
                return Err(RouteCatalogError::InvalidOwnerResult);
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default)]
pub struct TrustedRouteCatalog {
    contracts: ContractCatalog,
    routes: BTreeMap<OperationRef, PinnedOwnerRouteV1>,
    native_command_inputs: BTreeMap<OperationRef, PortId>,
    native_command_scope_paths: BTreeMap<OperationRef, Vec<String>>,
}

impl TrustedRouteCatalog {
    /// Trust must originate in runner configuration/deployed build, NEVER in
    /// a caller-controlled DAG manifest or its pinned_routes field.
    pub fn register(
        &mut self,
        contract: OperationContract,
        route: PinnedOwnerRouteV1,
    ) -> Result<(), RouteCatalogError> {
        if route.operation != contract.reference
            || route.owner != contract.owner
            || route.contract_hash != contract.fingerprint()?
            || route.workflow_type != OWNER_OPERATION_CHILD_TYPE_V1
            || route.task_queue.trim().is_empty()
            || route.build_id.trim().is_empty()
        {
            return Err(RouteCatalogError::InvalidRoute);
        }
        if self.routes.contains_key(&route.operation) {
            return Err(RouteCatalogError::Duplicate(route.operation));
        }
        self.contracts.register_contract(contract)?;
        self.routes.insert(route.operation.clone(), route);
        Ok(())
    }

    /// Some installed owners require their sole literal input to also be
    /// the exact command bytes. The owner declares that binding at export;
    /// the compiler never selects it by provider name or caller JSON.
    pub fn register_native_command_input(
        &mut self,
        operation: &OperationRef,
        port: PortId,
    ) -> Result<(), RouteCatalogError> {
        let contract = self
            .contracts
            .contract(operation)
            .ok_or_else(|| RouteCatalogError::Unregistered(operation.clone()))?;
        if contract.effects.is_empty()
            || contract.inputs.len() != 1
            || !contract.inputs.contains_key(&port)
            || self.native_command_inputs.contains_key(operation)
        {
            return Err(RouteCatalogError::InvalidRoute);
        }
        self.native_command_inputs.insert(operation.clone(), port);
        Ok(())
    }

    pub fn native_command_input(&self, operation: &OperationRef) -> Option<&PortId> {
        self.native_command_inputs.get(operation)
    }

    /// The owner declares the exact object path of a typed RunScope within
    /// its command input. Only the authenticated schedule adapter may rebind
    /// that scope when compiling a new occurrence.
    pub fn register_native_command_scope_path(
        &mut self,
        operation: &OperationRef,
        path: Vec<String>,
    ) -> Result<(), RouteCatalogError> {
        if self.native_command_input(operation).is_none()
            || !(1..=4).contains(&path.len())
            || path.iter().any(|key| {
                key.is_empty()
                    || key.len() > 64
                    || !key
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            })
            || self.native_command_scope_paths.contains_key(operation)
        {
            return Err(RouteCatalogError::InvalidRoute);
        }
        self.native_command_scope_paths
            .insert(operation.clone(), path);
        Ok(())
    }

    pub fn native_command_scope_path(&self, operation: &OperationRef) -> Option<&[String]> {
        self.native_command_scope_paths
            .get(operation)
            .map(Vec::as_slice)
    }

    pub fn catalog(&self) -> &ContractCatalog {
        &self.contracts
    }

    pub fn route_for_dispatch(
        &self,
        dispatch: &CheckedDispatch,
    ) -> Result<&PinnedOwnerRouteV1, RouteCatalogError> {
        let route = self
            .routes
            .get(&dispatch.operation)
            .ok_or_else(|| RouteCatalogError::Unregistered(dispatch.operation.clone()))?;
        let contract = self
            .contracts
            .contract(&dispatch.operation)
            .ok_or_else(|| RouteCatalogError::Unregistered(dispatch.operation.clone()))?;
        if route.owner != dispatch.owner
            || contract.owner != dispatch.owner
            || contract.effects != dispatch.effects
            || contract.idempotency != dispatch.idempotency
            || route.contract_hash != contract.fingerprint()?
        {
            return Err(RouteCatalogError::MismatchedDispatch(
                dispatch.operation.clone(),
            ));
        }
        Ok(route)
    }

    /// Require exact set equality, not merely a matching subset: a forged
    /// extra route could otherwise be recorded and reinterpreted on replay.
    pub fn validate_run_routes(&self, run: &OperationDagRunV6) -> Result<(), RouteCatalogError> {
        if run.schema_revision != OPERATION_DAG_RUN_SCHEMA_REVISION_V6 {
            return Err(RouteCatalogError::UnsupportedRunSchema(run.schema_revision));
        }
        let used: BTreeSet<_> = run
            .owner_commands
            .values()
            .map(|command| command.operation.clone())
            .collect();
        let expected: Vec<_> = self
            .routes
            .iter()
            .filter(|(operation, _)| used.contains(*operation))
            .map(|(_, route)| route.clone())
            .collect();
        if run.pinned_routes != expected {
            return Err(RouteCatalogError::UntrustedRouteSnapshot);
        }
        // Independently check the same installed command binding on a
        // supplied Start, not only on a recipe built by our compiler.
        for node in &run.plan.nodes {
            let Some(port) = self.native_command_input(&node.operation) else {
                continue;
            };
            let Some(ArtifactBinding::External { artifact }) = node.inputs.get(port) else {
                return Err(RouteCatalogError::InvalidInvocation);
            };
            let input = run
                .admitted
                .get(artifact)
                .ok_or(RouteCatalogError::InvalidInvocation)?;
            let command = run
                .owner_commands
                .get(&node.instance)
                .ok_or(RouteCatalogError::InvalidInvocation)?;
            if command.operation != node.operation || command.command_bytes != input.payload {
                return Err(RouteCatalogError::InvalidInvocation);
            }
        }
        Ok(())
    }

    pub fn trusted_snapshot_for<'a>(
        &self,
        operations: impl IntoIterator<Item = &'a OperationRef>,
    ) -> Result<Vec<PinnedOwnerRouteV1>, RouteCatalogError> {
        let used: BTreeSet<_> = operations.into_iter().cloned().collect();
        used.iter()
            .map(|operation| {
                self.routes
                    .get(operation)
                    .cloned()
                    .ok_or_else(|| RouteCatalogError::Unregistered(operation.clone()))
            })
            .collect()
    }
}

#[cfg(test)]
mod produced_completion_tests {
    use super::*;
    use crate::{ArtifactTypeId, EffectId, IdempotencyPolicy, OperationId, PlanHash};

    fn dispatch(instance: &str, owner: &str) -> CheckedDispatch {
        CheckedDispatch {
            plan_hash: PlanHash("immutable-plan-hash".into()),
            scope: RunScope {
                tenant_id: "tenant-1".into(),
                run_id: "business-run-1".into(),
            },
            instance: instance.into(),
            operation: OperationRef {
                id: OperationId(format!("{owner}.operation")),
                revision: 1,
            },
            owner: owner.into(),
            effects: BTreeSet::from([EffectId(format!("{owner}.write"))]),
            idempotency: IdempotencyPolicy::Idempotent,
            input_hash: String::new(),
            execution_key: String::new(),
        }
    }

    fn seal(invocation: &mut OwnerInvocationV1) {
        let input = canonical_owner_dispatch_input_bytes(
            &invocation.bound_inputs,
            &invocation.command_bytes,
        )
        .unwrap();
        let hash = owner_content_hash(&input);
        invocation.checked_dispatch.input_hash = hash.clone();
        invocation.checked_dispatch.execution_key =
            checked_execution_key(&invocation.checked_dispatch, &hash).unwrap();
    }

    fn fixture() -> (OwnerInvocationV1, OwnerResultV1, OwnerInvocationV1) {
        let parent = TemporalExecutionIdentityV4 {
            workflow_id: operation_dag_parent_workflow_id("business-run-1"),
            run_id: "actual-temporal-server-parent-run-id".into(),
        };
        let mut upstream = OwnerInvocationV1 {
            schema_revision: OWNER_INVOCATION_SCHEMA_REVISION,
            parent: parent.clone(),
            checked_dispatch: dispatch("pg-producer", "pg"),
            command_bytes: b"real-postgres-owner-input".to_vec(),
            bound_inputs: BTreeMap::new(),
        };
        seal(&mut upstream);
        let output = AdmittedArtifactV1 {
            schema: ArtifactSchema {
                id: ArtifactTypeId::from("projection.vector_projection"),
                revision: 1,
            },
            scope: upstream.checked_dispatch.scope.clone(),
            provenance: "verified-pg-revision/immutable-receipt".into(),
            payload: b"real-upstream-projection-bytes".to_vec(),
        };
        let upstream_result = OwnerResultV1 {
            dispatch_execution_key: upstream.checked_dispatch.execution_key.clone(),
            outputs: BTreeMap::from([(PortId::from("vector_projection"), output.clone())]),
            receipt_bytes: b"real-postgres-durable-receipt".to_vec(),
        };
        let proof = ProducedArtifactEvidenceV1 {
            producer: upstream.checked_dispatch.instance.clone(),
            port: PortId::from("vector_projection"),
            artifact_id: ArtifactId::from("pg-projection-1"),
            dispatch_execution_key: upstream.checked_dispatch.execution_key.clone(),
            child_workflow_id: owner_child_workflow_id(&upstream.checked_dispatch.execution_key),
            result_hash: canonical_owner_result_hash(&upstream_result).unwrap(),
            receipt_hash: owner_content_hash(&upstream_result.receipt_bytes),
            payload_hash: owner_content_hash(&output.payload),
        };
        let mut downstream = OwnerInvocationV1 {
            schema_revision: OWNER_INVOCATION_SCHEMA_REVISION,
            parent,
            checked_dispatch: dispatch("qdrant-consumer", "qdrant"),
            command_bytes: b"real-qdrant-owner-input".to_vec(),
            bound_inputs: BTreeMap::from([(
                PortId::from("vector_projection"),
                BoundArtifactV1 {
                    artifact_id: ArtifactId::from("pg-projection-1"),
                    source: ArtifactBinding::Produced {
                        producer: upstream.checked_dispatch.instance.clone(),
                        port: PortId::from("vector_projection"),
                        artifact: ArtifactId::from("pg-projection-1"),
                    },
                    artifact: output,
                    produced_evidence: Some(proof),
                },
            )]),
        };
        seal(&mut downstream);
        (upstream, upstream_result, downstream)
    }

    fn verify(
        upstream: &OwnerInvocationV1,
        result: &OwnerResultV1,
        downstream: &OwnerInvocationV1,
    ) -> Result<(), RouteCatalogError> {
        downstream.verify_produced_input_from_observed_completion(
            &PortId::from("vector_projection"),
            upstream,
            result,
        )
    }

    #[test]
    fn common_result_uses_registered_output_and_preserves_receipt_shape() {
        let (invocation, _, _) = fixture();
        let checked = &invocation.checked_dispatch;
        let port = PortId::from("new_output");
        let schema = ArtifactSchema {
            id: "fixture.output".into(),
            revision: 1,
        };
        let contract = OperationContract {
            reference: checked.operation.clone(),
            owner: checked.owner.clone(),
            inputs: BTreeMap::new(),
            outputs: BTreeMap::from([(port.clone(), schema.clone())]),
            invalidates: BTreeSet::new(),
            effects: checked.effects.clone(),
            idempotency: checked.idempotency,
        };
        let route = PinnedOwnerRouteV1 {
            operation: contract.reference.clone(),
            owner: contract.owner.clone(),
            contract_hash: contract.fingerprint().unwrap(),
            workflow_type: OWNER_OPERATION_CHILD_TYPE_V1.into(),
            task_queue: "fixture-owner".into(),
            build_id: "fixture-build".into(),
        };
        let mut catalog = TrustedRouteCatalog::default();
        catalog.register(contract, route).unwrap();
        let payload = br#"{"value":7}"#.to_vec();
        let result =
            OwnerResultV1::from_single_payload(checked, &catalog, payload.clone(), "fixture", None)
                .unwrap();
        assert_eq!(result.outputs[&port].schema, schema);
        assert_eq!(result.outputs[&port].payload, payload);
        assert_eq!(result.outputs[&port].scope, checked.scope);
        // Independently pin the former receipt field order and wire types.
        #[derive(Serialize)]
        struct ExpectedReceipt<'a> {
            schema_revision: u16,
            operation: &'a OperationRef,
            dispatch_execution_key: &'a str,
            plan_hash: &'a str,
            payload_hash: String,
        }
        let expected = ExpectedReceipt {
            schema_revision: 1,
            operation: &checked.operation,
            dispatch_execution_key: &checked.execution_key,
            plan_hash: checked.plan_hash.as_str(),
            payload_hash: owner_content_hash(&payload),
        };
        assert_eq!(result.receipt_bytes, serde_json::to_vec(&expected).unwrap());
        let observed = OwnerResultV1::from_single_payload(
            checked,
            &catalog,
            payload.clone(),
            "fixture",
            Some("2026-12-08T00:00:00Z"),
        )
        .unwrap();
        #[derive(Serialize)]
        struct ExpectedObservedReceipt<'a> {
            schema_revision: u16,
            operation: &'a OperationRef,
            dispatch_execution_key: &'a str,
            plan_hash: &'a str,
            observed_at: &'a str,
            payload_hash: String,
        }
        let expected = ExpectedObservedReceipt {
            schema_revision: 1,
            operation: &checked.operation,
            dispatch_execution_key: &checked.execution_key,
            plan_hash: checked.plan_hash.as_str(),
            observed_at: "2026-12-08T00:00:00Z",
            payload_hash: owner_content_hash(&payload),
        };
        assert_eq!(
            observed.receipt_bytes,
            serde_json::to_vec(&expected).unwrap()
        );
        let mut foreign = checked.clone();
        foreign.owner = "foreign".into();
        assert!(matches!(
            OwnerResultV1::from_single_payload(&foreign, &catalog, payload, "fixture", None),
            Err(OwnerPayloadResultError::Integrity(_))
        ));
        assert!(matches!(
            OwnerResultV1::from_single_payload(
                checked,
                &catalog,
                vec![0; crate::DAG_MAX_RESULT_BYTES],
                "fixture",
                None,
            ),
            Err(OwnerPayloadResultError::Budget(_))
        ));
    }

    #[test]
    fn common_single_input_checks_both_sources_without_conveying_admission() {
        let (_, _, mut invocation) = fixture();
        let checked = &invocation.checked_dispatch;
        let port = PortId::from("vector_projection");
        let contract = OperationContract {
            reference: checked.operation.clone(),
            owner: checked.owner.clone(),
            inputs: BTreeMap::from([(
                port.clone(),
                invocation.bound_inputs[&port].artifact.schema.clone(),
            )]),
            outputs: BTreeMap::new(),
            effects: checked.effects.clone(),
            invalidates: BTreeSet::new(),
            idempotency: checked.idempotency,
        };
        let command = invocation.command_bytes.clone();
        let bound = invocation.single_bound_input(&contract, &command).unwrap();
        assert_eq!(
            bound.artifact.payload.as_slice(),
            b"real-upstream-projection-bytes"
        );
        assert!(invocation
            .single_external_payload(&contract, &command)
            .is_err());
        let mut bad = invocation.clone();
        bad.bound_inputs
            .get_mut(&port)
            .unwrap()
            .artifact
            .payload
            .push(1);
        assert!(bad.single_bound_input(&contract, &command).is_err());
        let mut bad = invocation.clone();
        bad.bound_inputs
            .get_mut(&port)
            .unwrap()
            .artifact
            .scope
            .tenant_id = "foreign".into();
        assert!(bad.single_bound_input(&contract, &command).is_err());
        let mut bad = invocation.clone();
        bad.bound_inputs.get_mut(&port).unwrap().produced_evidence = None;
        assert!(bad.single_bound_input(&contract, &command).is_err());
        let bound = invocation.bound_inputs.get_mut(&port).unwrap();
        bound.source = ArtifactBinding::External {
            artifact: bound.artifact_id.clone(),
        };
        bound.produced_evidence = None;
        assert!(invocation.single_bound_input(&contract, &command).is_ok());
        assert_eq!(
            invocation
                .single_external_payload(&contract, &command)
                .unwrap(),
            b"real-upstream-projection-bytes"
        );
        assert!(invocation.single_bound_input(&contract, b"wrong").is_err());
    }

    #[test]
    fn produced_binding_matches_actual_server_observed_producer_bytes_and_receipt() {
        let (upstream, result, downstream) = fixture();
        verify(&upstream, &result, &downstream).unwrap();
    }

    #[test]
    fn produced_binding_rejects_self_consistent_forged_or_cross_scope_history() {
        let (upstream, result, downstream) = fixture();

        let mut forged_result = result.clone();
        forged_result.receipt_bytes = b"different-receipt".to_vec();
        assert!(verify(&upstream, &forged_result, &downstream).is_err());

        let mut forged_result = result.clone();
        forged_result
            .outputs
            .get_mut(&PortId::from("vector_projection"))
            .unwrap()
            .payload = b"different-upstream-payload".to_vec();
        assert!(verify(&upstream, &forged_result, &downstream).is_err());

        let mut forged_upstream = upstream.clone();
        forged_upstream.command_bytes = b"different-observed-start-input".to_vec();
        assert!(verify(&forged_upstream, &result, &downstream).is_err());

        let mut forged_upstream = upstream.clone();
        forged_upstream.parent.run_id = "other-temporal-parent-run-id".into();
        assert!(verify(&forged_upstream, &result, &downstream).is_err());

        let mut forged_upstream = upstream.clone();
        forged_upstream.checked_dispatch.scope.tenant_id = "other-tenant".into();
        assert!(verify(&forged_upstream, &result, &downstream).is_err());

        let mut forged_downstream = downstream.clone();
        forged_downstream
            .bound_inputs
            .get_mut(&PortId::from("vector_projection"))
            .unwrap()
            .source = ArtifactBinding::External {
            artifact: ArtifactId::from("pg-projection-1"),
        };
        assert!(verify(&upstream, &result, &forged_downstream).is_err());

        let mut forged_downstream = downstream;
        forged_downstream
            .bound_inputs
            .get_mut(&PortId::from("vector_projection"))
            .unwrap()
            .produced_evidence
            .as_mut()
            .unwrap()
            .child_workflow_id = "other-child-workflow".into();
        assert!(verify(&upstream, &result, &forged_downstream).is_err());
    }
}
