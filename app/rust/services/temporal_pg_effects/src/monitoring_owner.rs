//! Independent monitoring persistence and history on the existing PG owner queues.
use std::{collections::BTreeMap, path::Path};

use anyhow::{ensure, Context, Result};
use editorial_core::operation_owner_schema_json::{descriptor, owner_schema, WireRole};
use operation_protocol::{
    decode_unique_schema_json, enforce_json_budget, owner_content_hash, AdmittedArtifactV1,
    ArtifactBinding, ArtifactSchema, Operation, OperationContract, OperationRef, OwnerInvocationV1,
    OwnerResultV1, OwnerValidationRequestV1, OwnerValidationResultV1, PinnedOwnerOperationSchemaV3,
    PinnedOwnerRouteV1, PortId, TemporalExecutionIdentityV4, TrustedRouteCatalog,
    DAG_MAX_INPUT_BYTES, DAG_MAX_RESULT_BYTES, OWNER_OPERATION_CHILD_TYPE_V1,
};
use planning_contracts::monitoring::{
    MonitoringFailureV1 as Failure, MonitoringPersistRequestV1, MonitoringQueryRequestV1,
    PersistMonitoringObservationsV1, QueryMonitoringObservationsV1,
};
use postgres_store::{
    monitoring_observations::{persist, query, MonitoringRun},
    truth_review_effect_v3::{
        assert_unprivileged_pg_effect_role, PG_EFFECT_TASK_QUEUE, PG_OWNER_TASK_QUEUE_V1,
    },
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

pub(crate) fn supports(operation: &OperationRef) -> bool {
    operation.revision == 1 && matches!(operation.id.as_str(), PERSIST_ID | QUERY_ID)
}

fn contract_for(operation: &OperationRef) -> Result<OperationContract, Failure> {
    if !supports(operation) {
        return Err(Failure::InvalidInput);
    }
    Ok(if operation.id.as_str() == PERSIST_ID {
        PersistMonitoringObservationsV1::contract()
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
    Ok(if operation.id.as_str() == PERSIST_ID {
        owner_schema::<PersistMonitoringObservationsV1>(failure)?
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
}

#[derive(Serialize)]
struct Catalog {
    schema_revision: u16,
    entries: Vec<CatalogEntry>,
}

fn contracts() -> [OperationContract; 2] {
    [
        PersistMonitoringObservationsV1::contract(),
        QueryMonitoringObservationsV1::contract(),
    ]
}

pub(crate) fn catalog_document(build: &str) -> Result<String> {
    let entries = contracts()
        .into_iter()
        .map(|contract| {
            Ok(CatalogEntry {
                route: route(&contract, build)?,
                owner_schema: schema(&contract.reference)?,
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
    request.validate_shape()?;
    let contract = contract_for(&request.operation)?;
    ensure!(
        request.owner == contract.owner
            && request.contract_hash == contract.fingerprint()?
            && request.input_schemas == contract.inputs
            && request.command_bytes == b"{}"
            && request.produced_input_ports.is_empty()
            && request.external_inputs.len() == 1,
        "Observation envelope denied"
    );
    let input = request
        .external_inputs
        .get(&PortId::from("input"))
        .context("Observation request absent")?;
    decode(&request.operation, &input.payload, &request.scope.tenant_id)?;
    Ok(OwnerValidationResultV1::accepted(request)?)
}

pub(crate) fn prepare_invocation(
    invocation: &OwnerInvocationV1,
) -> Result<(&[u8], Request), Failure> {
    let checked = &invocation.checked_dispatch;
    let contract = contract_for(&checked.operation)?;
    let port = PortId::from("input");
    let bound = invocation
        .bound_inputs
        .get(&port)
        .ok_or(Failure::InvalidInput)?;
    if checked.owner != contract.owner
        || checked.effects != contract.effects
        || checked.idempotency != contract.idempotency
        || invocation.command_bytes != b"{}"
        || invocation.bound_inputs.len() != 1
        || !matches!(&bound.source, ArtifactBinding::External { artifact }
            if artifact == &bound.artifact_id)
        || bound.produced_evidence.is_some()
        || bound.artifact.scope != checked.scope
        || bound.artifact.schema != contract.inputs[&port]
    {
        return Err(Failure::AdmissionDenied);
    }
    let bytes = bound.artifact.payload.as_slice();
    Ok((
        bytes,
        decode(&checked.operation, bytes, &checked.scope.tenant_id)?,
    ))
}

pub(crate) struct MonitoringOwner {
    writer: Option<PgPool>,
    reader: Option<PgPool>,
    client: Client,
    namespace: String,
    routes: TrustedRouteCatalog,
}

#[derive(Serialize)]
struct MonitoringReceipt<'a> {
    schema_revision: u16,
    operation: &'a OperationRef,
    dispatch_execution_key: &'a str,
    plan_hash: &'a str,
    payload_hash: String,
}

impl MonitoringOwner {
    pub(crate) async fn from_env(
        effect_pool: &PgPool,
        client: Client,
        namespace: &str,
    ) -> Result<Option<Self>> {
        let writer = connect_role(
            effect_pool,
            "PG_MONITORING_WRITER_DATABASE_URL_FILE",
            "pipeline.persist_monitoring_observations_v1(uuid,text,bytea,bytea,text)",
        )
        .await?;
        let reader = connect_role(
            effect_pool,
            "PG_MONITORING_READER_DATABASE_URL_FILE",
            "pipeline.query_monitoring_observations_v1(uuid,text,bytea,bytea,text)",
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
                        == vec![route(&contract, &build)?],
                "Observation route differs from compiled owner"
            );
            bundle.verify_caller_schema(&contract.reference, &schema(&contract.reference)?)?;
        }
        Ok(Some(Self {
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
        invocation
            .verify_integrity(&self.routes)
            .map_err(|_| terminal(Failure::AdmissionDenied))?;
        let info = ctx.info();
        if info.workflow_type.as_deref() != Some(OWNER_OPERATION_CHILD_TYPE_V1)
            || info.task_queue != PG_EFFECT_TASK_QUEUE
        {
            return Err(terminal(Failure::AdmissionDenied));
        }
        let execution = TemporalExecutionIdentityV4 {
            workflow_id: info
                .workflow_id
                .clone()
                .ok_or_else(|| terminal(Failure::AdmissionDenied))?,
            run_id: info
                .workflow_run_id
                .clone()
                .ok_or_else(|| terminal(Failure::AdmissionDenied))?,
        };
        let proof = temporal_owner_history::attest_owner_invocation_with_producers(
            &self.client,
            &self.namespace,
            invocation,
            &execution,
            &self.routes,
            &[],
        )
        .await
        .map_err(|_| terminal(Failure::AdmissionDenied))?;
        let (bytes, request) = prepare_invocation(invocation).map_err(terminal)?;
        let checked = &invocation.checked_dispatch;
        let run = MonitoringRun {
            run_id: Uuid::parse_str(&checked.scope.run_id)
                .map_err(|_| terminal(Failure::InvalidInput))?,
            parent_run: &invocation.parent.run_id,
            parent_start: proof.parent_start_bytes(),
            input_bytes: bytes,
            dispatch_key: &checked.execution_key,
        };
        let payload = match request {
            Request::Persist(input) => {
                let pool = self
                    .writer
                    .as_ref()
                    .ok_or_else(|| terminal(Failure::OwnerNotInstalled))?;
                let output = persist(pool, &input, run).await.map_err(activity_failure)?;
                serde_json::to_vec(&output)
            }
            Request::Query(input) => {
                let pool = self
                    .reader
                    .as_ref()
                    .ok_or_else(|| terminal(Failure::OwnerNotInstalled))?;
                let output = query(pool, &input, run).await.map_err(activity_failure)?;
                serde_json::to_vec(&output)
            }
        };
        let payload = payload.map_err(|_| terminal(Failure::WireInvalid))?;
        let receipt_bytes = serde_json::to_vec(&MonitoringReceipt {
            schema_revision: 1,
            operation: &checked.operation,
            dispatch_execution_key: &checked.execution_key,
            plan_hash: checked.plan_hash.as_str(),
            payload_hash: owner_content_hash(&payload),
        })
        .map_err(|_| terminal(Failure::WireInvalid))?;
        let contract = contract_for(&checked.operation).map_err(terminal)?;
        let port = PortId::from("output");
        let result = OwnerResultV1 {
            dispatch_execution_key: checked.execution_key.clone(),
            outputs: BTreeMap::from([(
                port.clone(),
                AdmittedArtifactV1 {
                    schema: contract.outputs[&port].clone(),
                    scope: checked.scope.clone(),
                    provenance: format!("pg.monitoring.v1:{}", checked.execution_key),
                    payload,
                },
            )]),
            receipt_bytes,
        };
        enforce_json_budget(&result, DAG_MAX_RESULT_BYTES, "Observation result")
            .map_err(|_| terminal(Failure::ResultTooLarge))?;
        result
            .verify_integrity(checked, &self.routes)
            .map_err(|_| terminal(Failure::EvidenceInvalid))?;
        Ok(result)
    }
}

pub(crate) async fn connect_role(effect_pool: &PgPool, env: &str, function: &str) -> Result<Option<PgPool>> {
    let Some(path) = std::env::var_os(env) else {
        return Ok(None);
    };
    let bytes = super::operator_dag_governance::read_private_operator_file(
        Path::new(&path),
        "Monitoring DSN",
    )?;
    let url = String::from_utf8(bytes)?;
    let url = url.trim_end_matches(['\r', '\n']);
    ensure!(
        !url.is_empty() && url.trim() == url && !url.contains(['\r', '\n']),
        "Monitoring DSN malformed"
    );
    let pool = PgPool::connect(url)
        .await
        .map_err(|_| anyhow::anyhow!("Monitoring database unavailable"))?;
    assert_unprivileged_pg_effect_role(&pool).await?;
    let login: String = sqlx::query_scalar("SELECT session_user::text")
        .fetch_one(&pool)
        .await?;
    let effect_login: String = sqlx::query_scalar("SELECT session_user::text")
        .fetch_one(effect_pool)
        .await?;
    ensure!(login != effect_login, "Monitoring requires separate LOGIN");
    let rights: bool = sqlx::query_scalar(
        "SELECT has_function_privilege(current_user,$1,'EXECUTE')
         AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_class c
             JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace
             WHERE n.nspname !~ '^pg_' AND n.nspname<>'information_schema'
               AND c.relkind IN ('r','p','v','m','f')
               AND (has_any_column_privilege(current_user,c.oid,'SELECT')
                 OR has_any_column_privilege(current_user,c.oid,'INSERT')
                 OR has_any_column_privilege(current_user,c.oid,'UPDATE')
                 OR has_table_privilege(current_user,c.oid,'DELETE')
                 OR has_table_privilege(current_user,c.oid,'TRUNCATE')))
         AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_proc p
             JOIN pg_catalog.pg_namespace n ON n.oid=p.pronamespace
             WHERE n.nspname !~ '^pg_' AND n.nspname<>'information_schema'
               AND p.prosecdef AND has_function_privilege(current_user,p.oid,'EXECUTE')
               AND p.oid NOT IN ('pipeline.current_session_tenant_v1()'::regprocedure,
                   to_regprocedure($1)))",
    )
    .bind(function)
    .fetch_one(&pool)
    .await?;
    ensure!(rights, "Monitoring requires exact function-only capability");
    Ok(Some(pool))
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
