//! Fresh paid-result projection; the immutable PostgreSQL receipt remains
//! the measurement authority. Never performs a provider request.
use std::collections::BTreeMap;

use anyhow::{ensure, Context, Result};
use dataforseo_contracts::{
    demand::{
        DiscoverKeywordIdeasV1, KeywordIdeasResultV1, KeywordMetricsResultV1, QueryKeywordMetricsV1,
    },
    DataForSeoGoogleOrganicSearchOutputV2, DataForSeoGoogleOrganicSearchV2,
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
    reference: OperationRef,
    producer: OperationContract,
    producer_port: &str,
) -> OperationContract {
    let mut contract = ProjectDataForSeoReceiptV1::contract();
    contract.reference = reference;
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
pub struct FreshRankInputV2 {
    pub selection: FreshSelectionV1,
    pub observation: DataForSeoGoogleOrganicSearchOutputV2,
}

pub struct ProjectFreshRankV2;

impl Operation for ProjectFreshRankV2 {
    type Input = FreshRankInputV2;
    type Output = MonitoringPersistRequestV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        contract(
            OperationRef {
                id: "monitoring.projection.dataforseo_rank".into(),
                revision: 2,
            },
            DataForSeoGoogleOrganicSearchV2::contract(),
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
            OperationRef {
                id: "monitoring.projection.dataforseo_ideas".into(),
                revision: 1,
            },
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
            OperationRef {
                id: "monitoring.projection.dataforseo_metrics".into(),
                revision: 1,
            },
            QueryKeywordMetricsV1::contract(),
            "output",
        )
    }
}

pub(super) fn contracts() -> [OperationContract; 3] {
    [
        ProjectFreshRankV2::contract(),
        ProjectFreshIdeasV1::contract(),
        ProjectFreshMetricsV1::contract(),
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProjectionKind {
    Rank,
    Ideas,
    Metrics,
}

fn kind(operation: &OperationRef) -> Option<ProjectionKind> {
    if operation == &ProjectFreshRankV2::contract().reference {
        Some(ProjectionKind::Rank)
    } else if operation == &ProjectFreshIdeasV1::contract().reference {
        Some(ProjectionKind::Ideas)
    } else if operation == &ProjectFreshMetricsV1::contract().reference {
        Some(ProjectionKind::Metrics)
    } else {
        None
    }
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
        Some(ProjectionKind::Rank) => {
            schema_for::<ProjectFreshRankV2, DataForSeoGoogleOrganicSearchOutputV2>(failure)?
        }
        Some(ProjectionKind::Ideas) => {
            schema_for::<ProjectFreshIdeasV1, KeywordIdeasResultV1>(failure)?
        }
        Some(ProjectionKind::Metrics) => {
            schema_for::<ProjectFreshMetricsV1, KeywordMetricsResultV1>(failure)?
        }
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
        || rank != (kind(operation) == Some(ProjectionKind::Rank))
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
            && request
                .produced_input_ports
                .contains(&PortId::from("observation"))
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
        Some(ProjectionKind::Rank) => {
            let _: DataForSeoGoogleOrganicSearchOutputV2 = decode(&observation.artifact.payload)?;
        }
        Some(ProjectionKind::Ideas) => {
            let _: KeywordIdeasResultV1 = decode(&observation.artifact.payload)?;
        }
        Some(ProjectionKind::Metrics) => {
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

#[cfg(test)]
mod tests {
    use super::*;
    use operation_protocol::{
        operation_dag_parent_workflow_id_v2, AdmittedArtifactV1, PlanHash, RunScope,
        TemporalExecutionIdentityV4, OWNER_VALIDATION_SCHEMA_REVISION_V1,
    };

    #[test]
    fn exact_provider_ports_and_preflight_refuse_external_observation() {
        let cases = [
            (
                ProjectFreshRankV2::contract(),
                DataForSeoGoogleOrganicSearchV2::contract(),
                "organic_serp",
                DataForSeoProjectionSelectionV1::OrganicRank {
                    url: "https://example.org/".into(),
                },
            ),
            (
                ProjectFreshIdeasV1::contract(),
                DiscoverKeywordIdeasV1::contract(),
                "output",
                DataForSeoProjectionSelectionV1::MonthlyDemand {
                    keyword: "kitchen".into(),
                    year: 2026,
                    month: 10,
                },
            ),
            (
                ProjectFreshMetricsV1::contract(),
                QueryKeywordMetricsV1::contract(),
                "output",
                DataForSeoProjectionSelectionV1::MonthlyDemand {
                    keyword: "kitchen".into(),
                    year: 2026,
                    month: 10,
                },
            ),
        ];
        for (contract, producer, producer_port, metric) in cases {
            let select = PortId::from("selection");
            let observation = PortId::from("observation");
            assert_eq!(
                contract.inputs[&observation],
                producer.outputs[&PortId::from(producer_port)]
            );
            assert_eq!(
                contract.outputs[&PortId::from("output")],
                ProjectDataForSeoReceiptV1::contract().outputs[&PortId::from("output")]
            );
            let scope = RunScope {
                tenant_id: "tenant".into(),
                run_id: "00000000-0000-0000-0000-000000000001".into(),
            };
            let selection = FreshSelectionV1 {
                scope: ObservationScopeV1 {
                    tenant_id: scope.tenant_id.clone(),
                    context_key: "site".into(),
                },
                selection: metric.clone(),
            };
            let mut request = OwnerValidationRequestV1 {
                schema_revision: OWNER_VALIDATION_SCHEMA_REVISION_V1,
                parent: TemporalExecutionIdentityV4 {
                    workflow_id: operation_dag_parent_workflow_id_v2(&scope.run_id),
                    run_id: "fixture-parent".into(),
                },
                plan_hash: PlanHash("fixture-plan".into()),
                scope: scope.clone(),
                instance: "projection".into(),
                operation: contract.reference.clone(),
                owner: contract.owner.clone(),
                contract_hash: contract.fingerprint().unwrap(),
                command_bytes: b"{}".to_vec(),
                input_schemas: contract.inputs.clone(),
                external_inputs: BTreeMap::from([(
                    select.clone(),
                    AdmittedArtifactV1 {
                        schema: contract.inputs[&select].clone(),
                        scope: scope.clone(),
                        provenance: "fixture-selection".into(),
                        payload: serde_json::to_vec(&selection).unwrap(),
                    },
                )]),
                produced_input_ports: [observation.clone()].into_iter().collect(),
            };
            assert!(preflight(&request, &contract).is_ok());
            let mut wrong = selection.clone();
            wrong.scope.tenant_id = "foreign".into();
            request.external_inputs.get_mut(&select).unwrap().payload =
                serde_json::to_vec(&wrong).unwrap();
            assert!(preflight(&request, &contract).is_err());
            wrong = selection.clone();
            wrong.selection = match metric {
                DataForSeoProjectionSelectionV1::OrganicRank { .. } => {
                    DataForSeoProjectionSelectionV1::MonthlyDemand {
                        keyword: "kitchen".into(),
                        year: 2026,
                        month: 10,
                    }
                }
                DataForSeoProjectionSelectionV1::MonthlyDemand { .. } => {
                    DataForSeoProjectionSelectionV1::OrganicRank {
                        url: "https://example.org/".into(),
                    }
                }
            };
            request.external_inputs.get_mut(&select).unwrap().payload =
                serde_json::to_vec(&wrong).unwrap();
            assert!(preflight(&request, &contract).is_err());
            request.external_inputs.get_mut(&select).unwrap().payload =
                serde_json::to_vec(&selection).unwrap();
            request.produced_input_ports.clear();
            request.external_inputs.insert(
                observation.clone(),
                AdmittedArtifactV1 {
                    schema: contract.inputs[&observation].clone(),
                    scope,
                    provenance: "external-spoof".into(),
                    payload: b"{}".to_vec(),
                },
            );
            assert!(preflight(&request, &contract).is_err());
        }
    }
}
