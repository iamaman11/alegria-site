//! Typed knowledge schema persistence on the existing PG owner queues.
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
use postgres_store::{
    knowledge_schema_store::{commit, read, KnowledgeSchemaRun},
    truth_review_effect_v3::{PG_EFFECT_TASK_QUEUE, PG_OWNER_TASK_QUEUE_V1},
};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use temporalio_client::Client;
use temporalio_sdk::{
    activities::{ActivityContext, ActivityError},
    ApplicationFailure,
};
use truth_domain::knowledge_schema_store::{
    CommitKnowledgeSchema, KnowledgeSchemaCommitReceiptV1, KnowledgeSchemaCommitRequestV1,
    KnowledgeSchemaFailureV1 as Failure, KnowledgeSchemaReadRequestV1, ReadKnowledgeSchema,
};
use uuid::Uuid;

const COMMIT_ID: &str = "knowledge.schema.commit";
const READ_ID: &str = "knowledge.schema.read";

pub(crate) fn supports(operation: &OperationRef) -> bool {
    operation.revision == 1 && matches!(operation.id.as_str(), COMMIT_ID | READ_ID)
}

fn contract_for(operation: &OperationRef) -> Result<OperationContract, Failure> {
    if !supports(operation) {
        return Err(Failure::InvalidInput);
    }
    Ok(if operation.id.as_str() == COMMIT_ID {
        CommitKnowledgeSchema::contract()
    } else {
        ReadKnowledgeSchema::contract()
    })
}

fn route(contract: &OperationContract, build: &str) -> Result<PinnedOwnerRouteV1> {
    ensure!(
        build.len() == 40
            && build.bytes().all(|byte| byte.is_ascii_hexdigit())
            && build.bytes().any(|byte| byte != b'0'),
        "Knowledge schema requires immutable build SHA"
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
            id: "knowledge.schema_store.failure".into(),
            revision: 1,
        },
        WireRole::SerializeFailure,
    )?;
    Ok(if operation.id.as_str() == COMMIT_ID {
        owner_schema::<CommitKnowledgeSchema>(failure)?
    } else {
        owner_schema::<ReadKnowledgeSchema>(failure)?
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

fn contracts() -> [OperationContract; 2] {
    [
        CommitKnowledgeSchema::contract(),
        ReadKnowledgeSchema::contract(),
    ]
}

pub(crate) fn catalog_document(build: &str) -> Result<String> {
    let entries = contracts()
        .into_iter()
        .map(|contract| {
            Ok(CatalogEntry {
                route: route(&contract, build)?,
                owner_schema: schema(&contract.reference)?,
                native_effect_admission: trusted_owner_catalog::NativeEffectAdmissionV1::LocalPolicyV1,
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
    Commit(KnowledgeSchemaCommitRequestV1),
    Read(KnowledgeSchemaReadRequestV1),
}

fn decode(operation: &OperationRef, bytes: &[u8], tenant: &str) -> Result<Request, Failure> {
    if !supports(operation) || bytes.len() > DAG_MAX_INPUT_BYTES {
        return Err(Failure::WireInvalid);
    }
    let value = decode_unique_schema_json(bytes).map_err(|_| Failure::WireInvalid)?;
    if operation.id.as_str() == COMMIT_ID {
        let request =
            KnowledgeSchemaCommitRequestV1::deserialize(value).map_err(|_| Failure::WireInvalid)?;
        request.validate(tenant)?;
        Ok(Request::Commit(request))
    } else {
        let request =
            KnowledgeSchemaReadRequestV1::deserialize(value).map_err(|_| Failure::WireInvalid)?;
        request.validate(tenant)?;
        Ok(Request::Read(request))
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
        "Knowledge schema envelope denied"
    );
    let input = request
        .external_inputs
        .get(&PortId::from("input"))
        .context("Knowledge schema request absent")?;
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

pub(crate) struct KnowledgeSchemaOwner {
    writer: Option<PgPool>,
    reader: Option<PgPool>,
    client: Client,
    namespace: String,
    routes: TrustedRouteCatalog,
}

#[derive(Serialize)]
struct KnowledgeSchemaReceipt<'a> {
    schema_revision: u16,
    operation: &'a OperationRef,
    dispatch_execution_key: &'a str,
    plan_hash: &'a str,
    payload_hash: String,
}

impl KnowledgeSchemaOwner {
    pub(crate) async fn from_env(
        effect_pool: &PgPool,
        client: Client,
        namespace: &str,
    ) -> Result<Option<Self>> {
        let writer = super::function_role::connect_exact_role(
            effect_pool,
            "PG_KNOWLEDGE_SCHEMA_WRITER_DATABASE_URL_FILE",
            "pipeline.commit_knowledge_schema_v2(uuid,text,bytea,bytea,text,text)",
        )
        .await?;
        let reader = super::function_role::connect_exact_role(
            effect_pool,
            "PG_KNOWLEDGE_SCHEMA_READER_DATABASE_URL_FILE",
            "pipeline.read_knowledge_schema_v2(uuid,text,bytea,bytea,text)",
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
                "Knowledge schema reader and writer require separate LOGINs"
            );
        }
        let build = std::env::var("WORKER_BUILD_ID")?;
        let path = std::env::var_os("TEMPORAL_OPERATION_DAG_CATALOG_PATH")
            .context("Knowledge schema requires installed route catalog")?;
        let bundle = trusted_owner_catalog::load_trusted_owner_bundle(Path::new(&path))?;
        for contract in contracts() {
            ensure!(
                bundle.routes.catalog().contract(&contract.reference) == Some(&contract)
                    && bundle.routes.trusted_snapshot_for([&contract.reference])?
                        == vec![route(&contract, &build)?]
                    && bundle.native_start_mode(&contract.reference)
                        == Some(trusted_owner_catalog::NativeStartModeV1::InstalledPolicy),
                "Knowledge schema route differs from compiled owner"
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
        let run = KnowledgeSchemaRun {
            run_id: Uuid::parse_str(&checked.scope.run_id)
                .map_err(|_| terminal(Failure::InvalidInput))?,
            instance: checked.instance.as_str(),
            parent_run: &invocation.parent.run_id,
            parent_start: proof.parent_start_bytes(),
            input_bytes: bytes,
            tenant_id: &checked.scope.tenant_id,
        };
        match request {
            Request::Commit(input) => {
                let pool = self
                    .writer
                    .as_ref()
                    .ok_or_else(|| terminal(Failure::OwnerNotInstalled))?;
                // Check the exact projected result before a durable mutation.
                let expected = KnowledgeSchemaCommitReceiptV1 {
                    schema: input.schema.clone(),
                    dispatch_key: checked.execution_key.clone(),
                    previous_revision: input.expected_revision,
                };
                let result = self.result(invocation, &expected)?;
                let stored = commit(pool, &input, run, &checked.execution_key)
                    .await
                    .map_err(activity_failure)?;
                if stored != expected {
                    return Err(terminal(Failure::ReceiptInvalid));
                }
                Ok(result)
            }
            Request::Read(input) => {
                let pool = self
                    .reader
                    .as_ref()
                    .ok_or_else(|| terminal(Failure::OwnerNotInstalled))?;
                let output = read(pool, &input, run).await.map_err(activity_failure)?;
                self.result(invocation, &output)
            }
        }
    }

    fn result<T: Serialize>(
        &self,
        invocation: &OwnerInvocationV1,
        output: &T,
    ) -> Result<OwnerResultV1, ActivityError> {
        let checked = &invocation.checked_dispatch;
        let payload = serde_json::to_vec(output).map_err(|_| terminal(Failure::WireInvalid))?;
        let receipt_bytes = serde_json::to_vec(&KnowledgeSchemaReceipt {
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
                    provenance: format!("pg.knowledge_schema.v1:{}", checked.execution_key),
                    payload,
                },
            )]),
            receipt_bytes,
        };
        enforce_json_budget(&result, DAG_MAX_RESULT_BYTES, "Knowledge schema result")
            .map_err(|_| terminal(Failure::ResultTooLarge))?;
        result
            .verify_integrity(checked, &self.routes)
            .map_err(|_| terminal(Failure::ReceiptInvalid))?;
        Ok(result)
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
    fn exact_contract_schemas_and_scoped_decode() {
        let catalog = catalog_document(&"a".repeat(40)).unwrap();
        for contract in contracts() {
            schema(&contract.reference)
                .unwrap()
                .validate(&contract)
                .unwrap();
            assert!(catalog.contains(contract.reference.id.as_str()));
            assert_eq!(contract.owner.0, "postgres_store");
            assert_eq!(contract.inputs.len(), 1);
            assert_eq!(contract.outputs.len(), 1);
            assert_eq!(contract.effects.len(), 1);
            assert!(decode(&contract.reference, br#"{"scope":{},"scope":{}}"#, "tenant").is_err());
            assert!(decode(
                &contract.reference,
                br#"{"scope":{"tenant_id":"foreign","context_key":"context"},"page":{"limit":0}}"#,
                "tenant"
            )
            .is_err());
        }
        assert!(catalog_document("dev").is_err());
        let read = br#"{"scope":{"tenant_id":"tenant","site_key":"catalog","topic_key":"furniture"},"schema_key":"products","version":{"kind":"exact","revision":1}}"#;
        let operation = ReadKnowledgeSchema::contract().reference;
        assert!(matches!(
            decode(&operation, read, "tenant"),
            Ok(Request::Read(_))
        ));
        assert!(decode(&operation, read, "foreign").is_err());
        let zero = br#"{"scope":{"tenant_id":"tenant","site_key":"catalog","topic_key":"furniture"},"schema_key":"products","version":{"kind":"exact","revision":0}}"#;
        assert!(decode(&operation, zero, "tenant").is_err());
        assert!(!Failure::OutcomeUnknown.retryable());
        assert!(!Failure::RevisionConflict.retryable());
    }
}
