//! Typed knowledge schema persistence on the existing PG owner queues.
use std::path::Path;

use anyhow::{ensure, Context, Result};
use editorial_core::operation_owner_schema_json::{descriptor, owner_schema, WireRole};
use operation_protocol::{
    decode_unique_schema_json, ArtifactSchema, Operation, OperationContract, OperationRef,
    OwnerInvocationV1, OwnerPayloadResultError, OwnerResultV1, OwnerValidationRequestV1,
    OwnerValidationResultV1, PinnedOwnerOperationSchemaV3, PinnedOwnerRouteV1, TrustedRouteCatalog,
    DAG_MAX_INPUT_BYTES, OWNER_OPERATION_CHILD_TYPE_V1,
};
use postgres_store::{
    knowledge_schema_store::{
        commit, commit_candidate, commit_dictionary, commit_source_policy, import_authored_source,
        read, read_authored_source, read_dictionary, read_source_policy, KnowledgeSchemaRun,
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
use truth_domain::authored_source::{
    AuthoredSourceImportV1, AuthoredSourceReadV1, AuthoredSourceReceiptV1, ImportAuthoredSource,
    ReadAuthoredSource,
};
use truth_domain::knowledge_candidate_store::{
    CommitKnowledgeCandidate, KnowledgeCandidateCommitV1,
};
use truth_domain::knowledge_entities::{
    CommitEntityDictionary, EntityDictionaryCommitRequestV1, EntityDictionaryReadRequestV1,
    ReadEntityDictionary,
};
use truth_domain::knowledge_schema_store::{
    CommitKnowledgeSchema, KnowledgeSchemaCommitReceiptV1, KnowledgeSchemaCommitRequestV1,
    KnowledgeSchemaFailureV1 as Failure, KnowledgeSchemaReadRequestV1, ReadKnowledgeSchema,
};
use truth_domain::source_policy::{
    CommitSourcePolicy, ReadSourcePolicy, SourcePolicyCommitV1, SourcePolicyReadV1,
};
use uuid::Uuid;

const COMMIT_ID: &str = "knowledge.schema.commit";
const READ_ID: &str = "knowledge.schema.read";
const ENTITY_COMMIT_ID: &str = "knowledge.entities.commit";
const ENTITY_READ_ID: &str = "knowledge.entities.read";
const SOURCE_IMPORT_ID: &str = "evidence.authored_source.import";
const SOURCE_READ_ID: &str = "evidence.authored_source.read";
const POLICY_COMMIT_ID: &str = "evidence.source_policy.commit";
const POLICY_READ_ID: &str = "evidence.source_policy.read";
const CANDIDATE_COMMIT_ID: &str = "knowledge.candidate.commit";

pub(crate) fn supports(operation: &OperationRef) -> bool {
    operation.revision == 1
        && matches!(
            operation.id.as_str(),
            COMMIT_ID
                | READ_ID
                | ENTITY_COMMIT_ID
                | ENTITY_READ_ID
                | SOURCE_IMPORT_ID
                | SOURCE_READ_ID
                | POLICY_COMMIT_ID
                | POLICY_READ_ID
                | CANDIDATE_COMMIT_ID
        )
}

fn contract_for(operation: &OperationRef) -> Result<OperationContract, Failure> {
    contracts()
        .into_iter()
        .find(|contract| &contract.reference == operation)
        .ok_or(Failure::InvalidInput)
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
    Ok(match operation.id.as_str() {
        COMMIT_ID => owner_schema::<CommitKnowledgeSchema>(failure)?,
        READ_ID => owner_schema::<ReadKnowledgeSchema>(failure)?,
        ENTITY_COMMIT_ID => owner_schema::<CommitEntityDictionary>(failure)?,
        ENTITY_READ_ID => owner_schema::<ReadEntityDictionary>(failure)?,
        SOURCE_IMPORT_ID => owner_schema::<ImportAuthoredSource>(failure)?,
        SOURCE_READ_ID => owner_schema::<ReadAuthoredSource>(failure)?,
        POLICY_COMMIT_ID => owner_schema::<CommitSourcePolicy>(failure)?,
        POLICY_READ_ID => owner_schema::<ReadSourcePolicy>(failure)?,
        CANDIDATE_COMMIT_ID => owner_schema::<CommitKnowledgeCandidate>(failure)?,
        _ => unreachable!("checked supported knowledge operation"),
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

fn contracts() -> [OperationContract; 9] {
    [
        CommitKnowledgeSchema::contract(),
        ReadKnowledgeSchema::contract(),
        CommitEntityDictionary::contract(),
        ReadEntityDictionary::contract(),
        ImportAuthoredSource::contract(),
        ReadAuthoredSource::contract(),
        CommitSourcePolicy::contract(),
        ReadSourcePolicy::contract(),
        CommitKnowledgeCandidate::contract(),
    ]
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
    Commit(KnowledgeSchemaCommitRequestV1),
    Read(KnowledgeSchemaReadRequestV1),
    CommitEntities(EntityDictionaryCommitRequestV1),
    ReadEntities(EntityDictionaryReadRequestV1),
    ImportSource(AuthoredSourceImportV1),
    ReadSource(AuthoredSourceReadV1),
    CommitPolicy(SourcePolicyCommitV1),
    ReadPolicy(SourcePolicyReadV1),
    CommitCandidate(KnowledgeCandidateCommitV1),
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
    } else if operation.id.as_str() == READ_ID {
        let request =
            KnowledgeSchemaReadRequestV1::deserialize(value).map_err(|_| Failure::WireInvalid)?;
        request.validate(tenant)?;
        Ok(Request::Read(request))
    } else if operation.id.as_str() == ENTITY_COMMIT_ID {
        let request = EntityDictionaryCommitRequestV1::deserialize(value)
            .map_err(|_| Failure::WireInvalid)?;
        request.validate(tenant)?;
        Ok(Request::CommitEntities(request))
    } else if operation.id.as_str() == ENTITY_READ_ID {
        let request =
            EntityDictionaryReadRequestV1::deserialize(value).map_err(|_| Failure::WireInvalid)?;
        request.validate(tenant)?;
        Ok(Request::ReadEntities(request))
    } else if operation.id.as_str() == SOURCE_IMPORT_ID {
        let request =
            AuthoredSourceImportV1::deserialize(value).map_err(|_| Failure::WireInvalid)?;
        request.validate(tenant)?;
        Ok(Request::ImportSource(request))
    } else if operation.id.as_str() == SOURCE_READ_ID {
        let request = AuthoredSourceReadV1::deserialize(value).map_err(|_| Failure::WireInvalid)?;
        request.validate(tenant)?;
        Ok(Request::ReadSource(request))
    } else if operation.id.as_str() == POLICY_COMMIT_ID {
        let request = SourcePolicyCommitV1::deserialize(value).map_err(|_| Failure::WireInvalid)?;
        request.validate(tenant)?;
        Ok(Request::CommitPolicy(request))
    } else if operation.id.as_str() == POLICY_READ_ID {
        let request = SourcePolicyReadV1::deserialize(value).map_err(|_| Failure::WireInvalid)?;
        request.validate(tenant)?;
        Ok(Request::ReadPolicy(request))
    } else {
        let request =
            KnowledgeCandidateCommitV1::deserialize(value).map_err(|_| Failure::WireInvalid)?;
        request.validate(tenant)?;
        Ok(Request::CommitCandidate(request))
    }
}

pub(crate) fn validate_preflight(
    request: &OwnerValidationRequestV1,
) -> Result<OwnerValidationResultV1> {
    let contract = contract_for(&request.operation)?;
    let bytes = request.single_external_payload(&contract, b"{}")?;
    decode(&request.operation, bytes, &request.scope.tenant_id)?;
    Ok(OwnerValidationResultV1::accepted(request)?)
}

pub(crate) fn prepare_invocation(
    invocation: &OwnerInvocationV1,
) -> Result<(&[u8], Request), Failure> {
    let checked = &invocation.checked_dispatch;
    let contract = contract_for(&checked.operation)?;
    let bytes = invocation
        .single_external_payload(&contract, b"{}")
        .map_err(|_| Failure::AdmissionDenied)?;
    Ok((
        bytes,
        decode(&checked.operation, bytes, &checked.scope.tenant_id)?,
    ))
}

pub(crate) struct KnowledgeSchemaOwner {
    writer: Option<PgPool>,
    reader: Option<PgPool>,
    entity_writer: Option<PgPool>,
    entity_reader: Option<PgPool>,
    source_writer: Option<PgPool>,
    source_reader: Option<PgPool>,
    policy_writer: Option<PgPool>,
    policy_reader: Option<PgPool>,
    candidate_writer: Option<PgPool>,
    client: Client,
    namespace: String,
    routes: TrustedRouteCatalog,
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
        let entity_writer = super::function_role::connect_exact_role(
            effect_pool,
            "PG_KNOWLEDGE_ENTITY_WRITER_DATABASE_URL_FILE",
            "pipeline.write_knowledge_entity_dictionary_v1(uuid,text,bytea,bytea,text,text,boolean)",
        )
        .await?;
        let entity_reader = super::function_role::connect_exact_role(
            effect_pool,
            "PG_KNOWLEDGE_ENTITY_READER_DATABASE_URL_FILE",
            "pipeline.read_knowledge_entity_dictionary_v1(uuid,text,bytea,bytea,text)",
        )
        .await?;
        let source_writer = super::function_role::connect_exact_role(
            effect_pool,
            "PG_AUTHORED_SOURCE_WRITER_DATABASE_URL_FILE",
            "pipeline.import_authored_source_v1(uuid,text,bytea,bytea,text,text)",
        )
        .await?;
        let source_reader = super::function_role::connect_exact_role(
            effect_pool,
            "PG_AUTHORED_SOURCE_READER_DATABASE_URL_FILE",
            "pipeline.read_authored_source_v1(uuid,text,bytea,bytea,text)",
        )
        .await?;
        let policy_writer = super::function_role::connect_exact_role(
            effect_pool,
            "PG_SOURCE_POLICY_WRITER_DATABASE_URL_FILE",
            "pipeline.commit_source_policy_v1(uuid,text,bytea,bytea,text,text)",
        )
        .await?;
        let policy_reader = super::function_role::connect_exact_role(
            effect_pool,
            "PG_SOURCE_POLICY_READER_DATABASE_URL_FILE",
            "pipeline.read_source_policy_v1(uuid,text,bytea,bytea,text)",
        )
        .await?;
        let candidate_writer = super::function_role::connect_exact_role(
            effect_pool,
            "PG_KNOWLEDGE_CANDIDATE_WRITER_DATABASE_URL_FILE",
            "pipeline.write_knowledge_candidate_v1(uuid,text,bytea,bytea,text,text,boolean)",
        )
        .await?;
        if writer.is_none()
            && reader.is_none()
            && entity_writer.is_none()
            && entity_reader.is_none()
            && source_writer.is_none()
            && source_reader.is_none()
            && policy_writer.is_none()
            && policy_reader.is_none()
            && candidate_writer.is_none()
        {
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
            entity_writer,
            entity_reader,
            source_writer,
            source_reader,
            policy_writer,
            policy_reader,
            candidate_writer,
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
            Request::CommitEntities(input) => {
                let pool = self
                    .entity_writer
                    .as_ref()
                    .ok_or_else(|| terminal(Failure::OwnerNotInstalled))?;
                let output = commit_dictionary(pool, &input, run, &checked.execution_key)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::ReadEntities(input) => {
                let pool = self
                    .entity_reader
                    .as_ref()
                    .ok_or_else(|| terminal(Failure::OwnerNotInstalled))?;
                let output = read_dictionary(pool, &input, run)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::ImportSource(input) => {
                let pool = self
                    .source_writer
                    .as_ref()
                    .ok_or_else(|| terminal(Failure::OwnerNotInstalled))?;
                let expected = AuthoredSourceReceiptV1 {
                    source: input.summary(),
                    dispatch_key: checked.execution_key.clone(),
                };
                let result = self.result(invocation, &expected)?;
                let stored = import_authored_source(pool, &input, run, &checked.execution_key)
                    .await
                    .map_err(activity_failure)?;
                if stored != expected {
                    return Err(terminal(Failure::ReceiptInvalid));
                }
                Ok(result)
            }
            Request::ReadSource(input) => {
                let pool = self
                    .source_reader
                    .as_ref()
                    .ok_or_else(|| terminal(Failure::OwnerNotInstalled))?;
                let output = read_authored_source(pool, &input, run)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::CommitPolicy(input) => {
                let pool = self
                    .policy_writer
                    .as_ref()
                    .ok_or_else(|| terminal(Failure::OwnerNotInstalled))?;
                let output = commit_source_policy(pool, &input, run, &checked.execution_key)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::ReadPolicy(input) => {
                let pool = self
                    .policy_reader
                    .as_ref()
                    .ok_or_else(|| terminal(Failure::OwnerNotInstalled))?;
                let output = read_source_policy(pool, &input, run)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::CommitCandidate(input) => {
                let pool = self
                    .candidate_writer
                    .as_ref()
                    .ok_or_else(|| terminal(Failure::OwnerNotInstalled))?;
                let output = commit_candidate(pool, &input, run, &checked.execution_key)
                    .await
                    .map_err(activity_failure)?;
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
        OwnerResultV1::from_single_payload(
            checked,
            &self.routes,
            payload,
            "pg.knowledge_schema.v1",
            None,
        )
        .map_err(|error| {
            terminal(match error {
                OwnerPayloadResultError::Wire(_) => Failure::WireInvalid,
                OwnerPayloadResultError::Budget(_) => Failure::ResultTooLarge,
                OwnerPayloadResultError::Integrity(_) => Failure::ReceiptInvalid,
            })
        })
    }
}

fn terminal(failure: Failure) -> ActivityError {
    super::activity_terminal(&failure.to_string())
}

fn activity_failure(failure: Failure) -> ActivityError {
    eprintln!("KNOWLEDGE_PG_OWNER_FAILURE={failure}");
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
