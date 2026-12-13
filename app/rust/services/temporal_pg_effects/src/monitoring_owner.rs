//! Independent monitoring persistence and history on the existing PG owner queues.
mod paid_projection;

use std::path::Path;

use anyhow::{ensure, Context, Result};
use editorial_core::operation_owner_schema_json::{descriptor, owner_schema, WireRole};
use operation_protocol::{
    decode_unique_schema_json, ArtifactSchema, Operation, OperationContract, OperationRef,
    OwnerInvocationV1, OwnerPayloadResultError, OwnerResultV1, OwnerValidationRequestV1,
    OwnerValidationResultV1, PinnedOwnerOperationSchemaV3, PinnedOwnerRouteV1, TrustedRouteCatalog,
    DAG_MAX_INPUT_BYTES, OWNER_OPERATION_CHILD_TYPE_V1,
};
use planning_contracts::monitoring::{
    DataForSeoProjectionRequestV1, MonitoringFailureV1 as Failure, MonitoringPersistRequestV1,
    MonitoringQueryRequestV1, MonitoringRevisionRequestV1, PersistMonitoringObservationsV1,
    ProjectDataForSeoReceiptV1, QueryMonitoringObservationsV1, ResolveMonitoringRevisionV1,
};
use postgres_store::{
    monitoring_observations::{
        persist, project_dataforseo, project_dataforseo_fresh, query, resolve_revision,
        MonitoringRun,
    },
    truth_review_effect_v3::PG_OWNER_TASK_QUEUE_V1,
};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use temporalio_client::Client;
use temporalio_sdk::{
    activities::{ActivityContext, ActivityError},
    ApplicationFailure,
};
use uuid::Uuid;

const PERSIST_ID: &str = "monitoring.observations.persist";
const QUERY_ID: &str = "monitoring.observations.query";
const PROJECT_ID: &str = "monitoring.projection.dataforseo_receipt";
const REVISION_ID: &str = "monitoring.revision.resolve";

pub(crate) fn supports(operation: &OperationRef) -> bool {
    (operation.revision == 1
        && matches!(
            operation.id.as_str(),
            PERSIST_ID | QUERY_ID | PROJECT_ID | REVISION_ID
        ))
        || paid_projection::supports(operation)
}

fn contract_for(operation: &OperationRef) -> Result<OperationContract, Failure> {
    if let Some(contract) = paid_projection::contract_for(operation) {
        return Ok(contract);
    }
    if !supports(operation) {
        return Err(Failure::InvalidInput);
    }
    Ok(if operation.id.as_str() == PERSIST_ID {
        PersistMonitoringObservationsV1::contract()
    } else if operation.id.as_str() == PROJECT_ID {
        ProjectDataForSeoReceiptV1::contract()
    } else if operation.id.as_str() == REVISION_ID {
        ResolveMonitoringRevisionV1::contract()
    } else {
        QueryMonitoringObservationsV1::contract()
    })
}

fn route(contract: &OperationContract, build: &str) -> Result<PinnedOwnerRouteV1> {
    ensure!(
        build.len() == 40
            && build.bytes().all(|byte| byte.is_ascii_hexdigit())
            && build.bytes().any(|byte| byte != b'0'),
        "Observation requires immutable build SHA"
    );
    Ok(PinnedOwnerRouteV1 {
        operation: contract.reference.clone(),
        owner: contract.owner.clone(),
        contract_hash: contract.fingerprint()?,
        workflow_type: OWNER_OPERATION_CHILD_TYPE_V1.into(),
        task_queue: PG_OWNER_TASK_QUEUE_V1.into(),
        build_id: build.into(),
    })
}

fn schema(operation: &OperationRef) -> Result<PinnedOwnerOperationSchemaV3> {
    ensure!(supports(operation), "Unknown observation operation");
    let failure = descriptor::<Failure>(
        &ArtifactSchema {
            id: "monitoring.failure".into(),
            revision: 1,
        },
        WireRole::SerializeFailure,
    )?;
    if paid_projection::supports(operation) {
        return paid_projection::schema(operation, failure);
    }
    Ok(if operation.id.as_str() == PERSIST_ID {
        owner_schema::<PersistMonitoringObservationsV1>(failure)?
    } else if operation.id.as_str() == PROJECT_ID {
        owner_schema::<ProjectDataForSeoReceiptV1>(failure)?
    } else if operation.id.as_str() == REVISION_ID {
        owner_schema::<ResolveMonitoringRevisionV1>(failure)?
    } else {
        owner_schema::<QueryMonitoringObservationsV1>(failure)?
    })
}

#[derive(Serialize)]
struct ParameterSchema {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(rename = "additionalProperties")]
    additional_properties: bool,
}

#[derive(Serialize)]
struct CatalogEntry {
    contract: OperationContract,
    route: PinnedOwnerRouteV1,
    parameter_schema: ParameterSchema,
    owner_schema: PinnedOwnerOperationSchemaV3,
    native_effect_admission: trusted_owner_catalog::NativeEffectAdmissionV1,
}

#[derive(Serialize)]
struct Catalog {
    schema_revision: u16,
    entries: Vec<CatalogEntry>,
}

fn contracts() -> Vec<OperationContract> {
    [
        PersistMonitoringObservationsV1::contract(),
        QueryMonitoringObservationsV1::contract(),
        ProjectDataForSeoReceiptV1::contract(),
        ResolveMonitoringRevisionV1::contract(),
    ]
    .into_iter()
    .chain(paid_projection::contracts())
    .collect()
}

pub(crate) fn catalog_document(build: &str) -> Result<String> {
    let entries = contracts()
        .into_iter()
        .map(|contract| {
            Ok(CatalogEntry {
                route: route(&contract, build)?,
                owner_schema: schema(&contract.reference)?,
                native_effect_admission:
                    trusted_owner_catalog::NativeEffectAdmissionV1::LocalPolicyV1,
                contract,
                parameter_schema: ParameterSchema {
                    kind: "object",
                    additional_properties: false,
                },
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(serde_json::to_string(&Catalog {
        schema_revision: 3,
        entries,
    })?)
}

pub(crate) enum Request {
    Persist(MonitoringPersistRequestV1),
    Query(MonitoringQueryRequestV1),
    Project(DataForSeoProjectionRequestV1),
    FreshProject(DataForSeoProjectionRequestV1),
    ResolveRevision(MonitoringRevisionRequestV1),
}

fn decode(operation: &OperationRef, bytes: &[u8], tenant: &str) -> Result<Request, Failure> {
    if !supports(operation) || bytes.len() > DAG_MAX_INPUT_BYTES {
        return Err(Failure::WireInvalid);
    }
    let value = decode_unique_schema_json(bytes).map_err(|_| Failure::WireInvalid)?;
    if operation.id.as_str() == PERSIST_ID {
        let request =
            MonitoringPersistRequestV1::deserialize(value).map_err(|_| Failure::WireInvalid)?;
        request.validate(tenant)?;
        Ok(Request::Persist(request))
    } else if operation.id.as_str() == PROJECT_ID {
        let request =
            DataForSeoProjectionRequestV1::deserialize(value).map_err(|_| Failure::WireInvalid)?;
        request.validate(tenant)?;
        Ok(Request::Project(request))
    } else if operation.id.as_str() == REVISION_ID {
        let request =
            MonitoringRevisionRequestV1::deserialize(value).map_err(|_| Failure::WireInvalid)?;
        request.validate(tenant)?;
        Ok(Request::ResolveRevision(request))
    } else {
        let request =
            MonitoringQueryRequestV1::deserialize(value).map_err(|_| Failure::WireInvalid)?;
        request.validate(tenant)?;
        Ok(Request::Query(request))
    }
}

pub(crate) fn validate_preflight(
    request: &OwnerValidationRequestV1,
) -> Result<OwnerValidationResultV1> {
    let contract = contract_for(&request.operation)?;
    if paid_projection::supports(&request.operation) {
        paid_projection::preflight(request, &contract)?;
    } else if let Some(bytes) = request.single_input_payload(&contract, b"{}")? {
        decode(&request.operation, bytes, &request.scope.tenant_id)?;
    }
    Ok(OwnerValidationResultV1::accepted(request)?)
}

pub(crate) fn prepare_invocation(
    invocation: &OwnerInvocationV1,
) -> Result<(&[u8], Request), Failure> {
    let checked = &invocation.checked_dispatch;
    let contract = contract_for(&checked.operation)?;
    if paid_projection::supports(&checked.operation) {
        let (bytes, request) = paid_projection::prepare(invocation, &contract)?;
        return Ok((bytes, Request::FreshProject(request)));
    }
    let bound = invocation
        .single_bound_input(&contract, b"{}")
        .map_err(|_| Failure::AdmissionDenied)?;
    let bytes = bound.artifact.payload.as_slice();
    Ok((
        bytes,
        decode(&checked.operation, bytes, &checked.scope.tenant_id)?,
    ))
}

pub(crate) struct MonitoringOwner {
    history_writer: PgPool,
    writer: Option<PgPool>,
    reader: Option<PgPool>,
    client: Client,
    namespace: String,
    routes: TrustedRouteCatalog,
}

impl MonitoringOwner {
    pub(crate) async fn from_env(
        effect_pool: &PgPool,
        client: Client,
        namespace: &str,
    ) -> Result<Option<Self>> {
        let writer = super::function_role::connect_exact_role(
            effect_pool,
            "PG_MONITORING_WRITER_DATABASE_URL_FILE",
            "pipeline.persist_monitoring_observations_v2(uuid,text,bytea,bytea,text,text)",
        )
        .await?;
        let reader = super::function_role::connect_role_group(
            effect_pool,
            "PG_MONITORING_READER_DATABASE_URL_FILE",
            &[
                "pipeline.query_monitoring_observations_v2(uuid,text,bytea,bytea,text,text)",
                "pipeline.project_monitoring_dataforseo_v1(uuid,text,bytea,bytea,text)",
                "pipeline.project_monitoring_dataforseo_fresh_v1(uuid,text,bytea,bytea,bytea,text)",
                "pipeline.resolve_monitoring_revision_v1(uuid,text,bytea,bytea,text)",
            ],
        )
        .await?;
        if writer.is_none() && reader.is_none() {
            return Ok(None);
        }
        if let (Some(writer), Some(reader)) = (&writer, &reader) {
            let w: String = sqlx::query_scalar("SELECT session_user::text")
                .fetch_one(writer)
                .await?;
            let r: String = sqlx::query_scalar("SELECT session_user::text")
                .fetch_one(reader)
                .await?;
            ensure!(
                w != r,
                "Monitoring reader and writer require separate LOGINs"
            );
        }
        let build = std::env::var("WORKER_BUILD_ID")?;
        let path = std::env::var_os("TEMPORAL_OPERATION_DAG_CATALOG_PATH")
            .context("Observation requires installed route catalog")?;
        let bundle = trusted_owner_catalog::load_trusted_owner_bundle(Path::new(&path))?;
        for contract in contracts() {
            ensure!(
                bundle.routes.catalog().contract(&contract.reference) == Some(&contract)
                    && bundle.routes.trusted_snapshot_for([&contract.reference])?
                        == vec![route(&contract, &build)?]
                    && bundle.native_start_mode(&contract.reference)
                        == Some(trusted_owner_catalog::NativeStartModeV1::InstalledPolicy),
                "Observation route differs from compiled owner"
            );
            bundle.verify_caller_schema(&contract.reference, &schema(&contract.reference)?)?;
        }
        Ok(Some(Self {
            history_writer: effect_pool.clone(),
            writer,
            reader,
            client,
            namespace: namespace.into(),
            routes: bundle.routes,
        }))
    }

    pub(crate) async fn execute(
        &self,
        ctx: &ActivityContext,
        invocation: &OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        let proof =
            super::attest_pg_owner(ctx, &self.client, &self.namespace, invocation, &self.routes)
                .await
                .map_err(|_| terminal(Failure::AdmissionDenied))?;
        let (bytes, request) = prepare_invocation(invocation).map_err(terminal)?;
        let checked = &invocation.checked_dispatch;
        let run = MonitoringRun {
            run_id: Uuid::parse_str(&checked.scope.run_id)
                .map_err(|_| terminal(Failure::InvalidInput))?,
            instance: checked.instance.as_str(),
            parent_run: &invocation.parent.run_id,
            parent_start: proof.parent_start_bytes(),
            input_bytes: bytes,
            dispatch_key: &checked.execution_key,
        };
        let pool = match &request {
            Request::Persist(_) => &self.writer,
            Request::Query(_)
            | Request::Project(_)
            | Request::FreshProject(_)
            | Request::ResolveRevision(_) => &self.reader,
        }
        .as_ref()
        .ok_or_else(|| terminal(Failure::OwnerNotInstalled))?;
        super::record_pg_produced_inputs(&self.history_writer, invocation, &proof)
            .await
            .map_err(|failure| {
                use postgres_store::produced_input::ProducedInputFailure as ProofFailure;
                activity_failure(match failure {
                    ProofFailure::Denied => Failure::AdmissionDenied,
                    ProofFailure::GovernancePending => Failure::GovernancePending,
                    ProofFailure::EvidenceInvalid => Failure::EvidenceInvalid,
                    ProofFailure::DatabaseUnavailable => Failure::DatabaseUnavailable,
                })
            })?;
        let payload = match request {
            Request::Persist(input) => {
                let output = persist(pool, &input, run).await.map_err(activity_failure)?;
                serde_json::to_vec(&output)
            }
            Request::Query(input) => {
                let output = query(pool, &input, run).await.map_err(activity_failure)?;
                serde_json::to_vec(&output)
            }
            Request::Project(input) => {
                let output = project_dataforseo(pool, &input, run)
                    .await
                    .map_err(activity_failure)?;
                serde_json::to_vec(&output)
            }
            Request::ResolveRevision(input) => {
                let output = resolve_revision(pool, &input, run)
                    .await
                    .map_err(activity_failure)?;
                serde_json::to_vec(&output)
            }
            Request::FreshProject(input) => {
                let observation = invocation
                    .bound_inputs
                    .get(&operation_protocol::PortId::from("observation"))
                    .ok_or_else(|| terminal(Failure::AdmissionDenied))?;
                let output =
                    project_dataforseo_fresh(pool, &input, run, &observation.artifact.payload)
                        .await
                        .map_err(activity_failure)?;
                serde_json::to_vec(&output)
            }
        };
        let payload = payload.map_err(|_| terminal(Failure::WireInvalid))?;
        OwnerResultV1::from_single_payload(checked, &self.routes, payload, "pg.monitoring.v1", None)
            .map_err(|error| {
                terminal(match error {
                    OwnerPayloadResultError::Wire(_) => Failure::WireInvalid,
                    OwnerPayloadResultError::Budget(_) => Failure::ResultTooLarge,
                    OwnerPayloadResultError::Integrity(_) => Failure::EvidenceInvalid,
                })
            })
    }
}

fn terminal(failure: Failure) -> ActivityError {
    super::activity_terminal(&failure.to_string())
}

fn activity_failure(failure: Failure) -> ActivityError {
    if failure.retryable() {
        ActivityError::application(ApplicationFailure::new(std::io::Error::other(
            failure.to_string(),
        )))
    } else {
        terminal(failure)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deferred_input_preflight_uses_the_installed_contract() {
        use operation_protocol::{
            operation_dag_parent_workflow_id_v2, PlanHash, RunScope, TemporalExecutionIdentityV4,
            OWNER_VALIDATION_SCHEMA_REVISION_V1,
        };
        for contract in contracts() {
            let scope = RunScope {
                tenant_id: "tenant".into(),
                run_id: "fixture-run".into(),
            };
            let mut request = OwnerValidationRequestV1 {
                schema_revision: OWNER_VALIDATION_SCHEMA_REVISION_V1,
                parent: TemporalExecutionIdentityV4 {
                    workflow_id: operation_dag_parent_workflow_id_v2(&scope.run_id),
                    run_id: "fixture-parent".into(),
                },
                plan_hash: PlanHash("fixture-plan".into()),
                scope,
                instance: "consumer".into(),
                operation: contract.reference.clone(),
                owner: contract.owner.clone(),
                contract_hash: contract.fingerprint().unwrap(),
                command_bytes: b"{}".to_vec(),
                input_schemas: contract.inputs.clone(),
                external_inputs: std::collections::BTreeMap::new(),
                produced_input_ports: contract.inputs.keys().cloned().collect(),
            };
            if paid_projection::supports(&contract.reference) {
                // Both ports Produced is invalid: selection must be external.
                assert!(validate_preflight(&request).is_err());
                continue;
            }
            assert!(validate_preflight(&request).is_ok());
            request.produced_input_ports.clear();
            assert!(validate_preflight(&request).is_err());
        }
    }

    #[test]
    fn exact_contract_schemas_and_scoped_decode() {
        let catalog = catalog_document(&"a".repeat(40)).unwrap();
        for contract in contracts() {
            schema(&contract.reference)
                .unwrap()
                .validate(&contract)
                .unwrap();
            assert!(catalog.contains(contract.reference.id.as_str()));
            assert!(decode(&contract.reference, br#"{"scope":{},"scope":{}}"#, "tenant").is_err());
            assert!(decode(
                &contract.reference,
                br#"{"scope":{"tenant_id":"foreign","context_key":"context"},"page":{"limit":0}}"#,
                "tenant"
            )
            .is_err());
        }
        assert!(catalog_document("dev").is_err());
    }
}
