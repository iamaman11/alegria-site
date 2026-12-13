//! Fresh paid-result projection; the immutable PostgreSQL receipt remains
//! the measurement authority. Never performs a provider request.
use std::collections::BTreeMap;

use anyhow::{ensure, Context, Result};
use dataforseo_contracts::{
    demand::{
        DiscoverKeywordIdeasV1, KeywordIdeasResultV1, KeywordMetricsResultV1,
        QueryKeywordMetricsV1,
    },
    DataForSeoGoogleOrganicSearchOutputV1, DataForSeoGoogleOrganicSearchV1,
};
use editorial_core::operation_owner_schema_json::{descriptor, WireRole};
use operation_protocol::{
    decode_unique_schema_json, ArtifactBinding, Operation, OperationContract, OperationRef,
    OwnerDtoDescriptorV3, OwnerInvocationV1, OwnerOperationSchemaV3, OwnerSchemaErrorV3,
    OwnerValidationRequestV1, PinnedOwnerOperationSchemaV3, PortId, DAG_MAX_INPUT_BYTES,
    OWNER_SCHEMA_ATTESTATION_REVISION_V3,
};
use planning_contracts::monitoring::{
    DataForSeoProjectionRequestV1, DataForSeoProjectionSelectionV1, MonitoringFailureV1 as Failure,
    MonitoringPersistRequestV1, ObservationScopeV1, ProjectDataForSeoReceiptV1,
};
use schemars::JsonSchema;
use serde::{de::DeserializeOwned, Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FreshSelectionV1 {
    pub scope: ObservationScopeV1,
    pub selection: DataForSeoProjectionSelectionV1,
}

fn contract(
    id: &str,
    producer: OperationContract,
    producer_port: &str,
) -> OperationContract {
    let mut contract = ProjectDataForSeoReceiptV1::contract();
    contract.reference.id = id.into();
    let mut selection = contract.inputs.remove(&PortId::from("input")).unwrap();
    selection.id = "monitoring.projection.dataforseo_selection".into();
    contract.inputs = BTreeMap::from([
        ("selection".into(), selection),
        (
            "observation".into(),
            producer.outputs[&PortId::from(producer_port)].clone(),
        ),
    ]);
    contract
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FreshRankInputV1 {
    pub selection: FreshSelectionV1,
    pub observation: DataForSeoGoogleOrganicSearchOutputV1,
}

pub struct ProjectFreshRankV1;

impl Operation for ProjectFreshRankV1 {
    type Input = FreshRankInputV1;
    type Output = MonitoringPersistRequestV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        contract(
            "monitoring.projection.dataforseo_rank",
            DataForSeoGoogleOrganicSearchV1::contract(),
            "organic_serp",
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FreshIdeasInputV1 {
    pub selection: FreshSelectionV1,
    pub observation: KeywordIdeasResultV1,
}

pub struct ProjectFreshIdeasV1;

impl Operation for ProjectFreshIdeasV1 {
    type Input = FreshIdeasInputV1;
    type Output = MonitoringPersistRequestV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        contract(
            "monitoring.projection.dataforseo_ideas",
            DiscoverKeywordIdeasV1::contract(),
            "output",
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FreshMetricsInputV1 {
    pub selection: FreshSelectionV1,
    pub observation: KeywordMetricsResultV1,
}

pub struct ProjectFreshMetricsV1;

impl Operation for ProjectFreshMetricsV1 {
    type Input = FreshMetricsInputV1;
    type Output = MonitoringPersistRequestV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        contract(
            "monitoring.projection.dataforseo_metrics",
            QueryKeywordMetricsV1::contract(),
            "output",
        )
    }
}

pub(super) fn contracts() -> [OperationContract; 3] {
    [
        ProjectFreshRankV1::contract(),
        ProjectFreshIdeasV1::contract(),
        ProjectFreshMetricsV1::contract(),
    ]
}

fn kind(operation: &OperationRef) -> Option<usize> {
    contracts()
        .iter()
        .position(|contract| &contract.reference == operation)
}

pub(super) fn supports(operation: &OperationRef) -> bool {
    kind(operation).is_some()
}

pub(super) fn contract_for(operation: &OperationRef) -> Option<OperationContract> {
    contracts()
        .into_iter()
        .find(|contract| &contract.reference == operation)
}

fn schema_for<O: Operation, T: JsonSchema>(
    failure: OwnerDtoDescriptorV3,
) -> Result<PinnedOwnerOperationSchemaV3, OwnerSchemaErrorV3> {
    let contract = O::contract();
    OwnerOperationSchemaV3 {
        schema_revision: OWNER_SCHEMA_ATTESTATION_REVISION_V3,
        operation: contract.reference.clone(),
        owner: contract.owner.clone(),
        v2_contract_fingerprint: contract.fingerprint()?,
        inputs: BTreeMap::from([
            (
                "selection".into(),
                descriptor::<FreshSelectionV1>(
                    &contract.inputs[&PortId::from("selection")],
                    WireRole::DeserializeInput,
                )?,
            ),
            (
                "observation".into(),
                descriptor::<T>(
                    &contract.inputs[&PortId::from("observation")],
                    WireRole::DeserializeInput,
                )?,
            ),
        ]),
        outputs: BTreeMap::from([(
            "output".into(),
            descriptor::<MonitoringPersistRequestV1>(
                &contract.outputs[&PortId::from("output")],
                WireRole::SerializeOutput,
            )?,
        )]),
        failure,
    }
    .seal(&contract)
}

pub(super) fn schema(
    operation: &OperationRef,
    failure: OwnerDtoDescriptorV3,
) -> Result<PinnedOwnerOperationSchemaV3> {
    Ok(match kind(operation) {
        Some(0) => schema_for::<ProjectFreshRankV1, DataForSeoGoogleOrganicSearchOutputV1>(failure)?,
        Some(1) => schema_for::<ProjectFreshIdeasV1, KeywordIdeasResultV1>(failure)?,
        Some(2) => schema_for::<ProjectFreshMetricsV1, KeywordMetricsResultV1>(failure)?,
        _ => anyhow::bail!("Unknown fresh paid projection"),
    })
}

fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, Failure> {
    if bytes.len() > DAG_MAX_INPUT_BYTES {
        return Err(Failure::WireInvalid);
    }
    let value = decode_unique_schema_json(bytes).map_err(|_| Failure::WireInvalid)?;
    T::deserialize(value).map_err(|_| Failure::WireInvalid)
}

fn selection(
    operation: &OperationRef,
    bytes: &[u8],
    tenant: &str,
) -> Result<FreshSelectionV1, Failure> {
    let selection: FreshSelectionV1 = decode(bytes)?;
    if !selection.scope.valid_for(tenant) {
        return Err(Failure::AdmissionDenied);
    }
    let rank = matches!(
        &selection.selection,
        DataForSeoProjectionSelectionV1::OrganicRank { .. }
    );
    if !selection.selection.valid()
        || kind(operation).is_none()
        || rank != (kind(operation) == Some(0))
    {
        return Err(Failure::InvalidInput);
    }
    Ok(selection)
}

pub(super) fn preflight(
    request: &OwnerValidationRequestV1,
    contract: &OperationContract,
) -> Result<()> {
    request.verify_contract(contract, b"{}")?;
    ensure!(
        request.produced_input_ports.len() == 1
            && request.produced_input_ports.contains(&PortId::from("observation"))
            && request.external_inputs.len() == 1,
        "Paid projection requires external selection and Produced observation"
    );
    let input = request
        .external_inputs
        .get(&PortId::from("selection"))
        .context("Missing paid projection selection")?;
    selection(&request.operation, &input.payload, &request.scope.tenant_id)?;
    Ok(())
}

pub(super) fn prepare<'a>(
    invocation: &'a OwnerInvocationV1,
    contract: &OperationContract,
) -> Result<(&'a [u8], DataForSeoProjectionRequestV1), Failure> {
    let checked = &invocation.checked_dispatch;
    if checked.operation != contract.reference
        || checked.owner != contract.owner
        || checked.effects != contract.effects
        || checked.idempotency != contract.idempotency
        || invocation.command_bytes != b"{}"
        || invocation.bound_inputs.len() != 2
    {
        return Err(Failure::AdmissionDenied);
    }
    let selected = invocation
        .bound_inputs
        .get(&PortId::from("selection"))
        .ok_or(Failure::AdmissionDenied)?;
    let observation = invocation
        .bound_inputs
        .get(&PortId::from("observation"))
        .ok_or(Failure::AdmissionDenied)?;
    if !matches!(&selected.source, ArtifactBinding::External { .. })
        || selected.produced_evidence.is_some()
        || !matches!(&observation.source, ArtifactBinding::Produced { .. })
        || selected.artifact.scope != checked.scope
        || observation.artifact.scope != checked.scope
        || selected.artifact.schema != contract.inputs[&PortId::from("selection")]
        || observation.artifact.schema != contract.inputs[&PortId::from("observation")]
    {
        return Err(Failure::AdmissionDenied);
    }
    let proof = observation
        .produced_evidence
        .as_ref()
        .ok_or(Failure::AdmissionDenied)?;
    let bytes = selected.artifact.payload.as_slice();
    let selected = selection(&checked.operation, bytes, &checked.scope.tenant_id)?;
    match kind(&checked.operation) {
        Some(0) => {
            let _: DataForSeoGoogleOrganicSearchOutputV1 = decode(&observation.artifact.payload)?;
        }
        Some(1) => {
            let _: KeywordIdeasResultV1 = decode(&observation.artifact.payload)?;
        }
        Some(2) => {
            let _: KeywordMetricsResultV1 = decode(&observation.artifact.payload)?;
        }
        _ => return Err(Failure::InvalidInput),
    }
    let request = DataForSeoProjectionRequestV1 {
        scope: selected.scope,
        source_run_id: checked.scope.run_id.clone(),
        source_dispatch_key: proof.dispatch_execution_key.clone(),
        selection: selected.selection,
    };
    request.validate(&checked.scope.tenant_id)?;
    Ok((bytes, request))
}
