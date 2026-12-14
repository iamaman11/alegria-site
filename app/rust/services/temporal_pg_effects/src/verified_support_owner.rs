//! Independent read-only Knowledge owner on the existing PG Temporal queue.
use std::{collections::BTreeMap, path::Path};

use anyhow::{ensure, Context, Result};
use operation_protocol::owner_failure_diagnostic::PublicOwnerFailure;
use operation_protocol::owner_schema_json::{descriptor, owner_schema, WireRole};
use operation_protocol::{
    decode_unique_schema_json, enforce_json_budget, owner_content_hash, AdmittedArtifactV1,
    ArtifactBinding, ArtifactSchema, Operation, OperationContract, OwnerInvocationV1,
    OwnerResultV1, OwnerValidationRequestV1, OwnerValidationResultV1, PinnedOwnerOperationSchemaV3,
    PinnedOwnerRouteV1, PortId, TemporalExecutionIdentityV4, TrustedRouteCatalog,
    DAG_MAX_INPUT_BYTES, DAG_MAX_RESULT_BYTES, OWNER_OPERATION_CHILD_TYPE_V1,
};
use postgres_store::{
    truth_review_effect_v3::{
        assert_unprivileged_pg_effect_role, PG_EFFECT_TASK_QUEUE, PG_OWNER_TASK_QUEUE_V1,
    },
    verified_support::{read_verified_support_for_run, VerifiedSupportRun},
};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use temporalio_client::Client;
use temporalio_sdk::{
    activities::{ActivityContext, ActivityError},
    ApplicationFailure,
};
use truth_domain::verified_support_contract::{
    KnowledgeFailureV1 as Failure, LoadVerifiedRules, VerifiedSupportScopeV1,
};
use uuid::Uuid;

pub(crate) const OPERATION_ID: &str = "knowledge.verified_rules.load";

fn route(build: &str) -> Result<PinnedOwnerRouteV1> {
    ensure!(
        build.len() == 40
            && build.bytes().all(|byte| byte.is_ascii_hexdigit())
            && build.bytes().any(|byte| byte != b'0'),
        "Verified support requires immutable build SHA"
    );
    let contract = LoadVerifiedRules::contract();
    Ok(PinnedOwnerRouteV1 {
        operation: contract.reference.clone(),
        owner: contract.owner.clone(),
        contract_hash: contract.fingerprint()?,
        workflow_type: OWNER_OPERATION_CHILD_TYPE_V1.into(),
        task_queue: PG_OWNER_TASK_QUEUE_V1.into(),
        build_id: build.into(),
    })
}

fn schema() -> Result<PinnedOwnerOperationSchemaV3> {
    Ok(owner_schema::<LoadVerifiedRules>(descriptor::<Failure>(
        &ArtifactSchema {
            id: "knowledge.failure".into(),
            revision: 1,
        },
        WireRole::SerializeFailure,
    )?)?)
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

pub(crate) fn catalog_document(build: &str) -> Result<String> {
    Ok(serde_json::to_string(&Catalog {
        schema_revision: 3,
        entries: vec![CatalogEntry {
            contract: LoadVerifiedRules::contract(),
            route: route(build)?,
            parameter_schema: ParameterSchema {
                kind: "object",
                additional_properties: false,
            },
            owner_schema: schema()?,
        }],
    })?)
}

fn decode(bytes: &[u8], tenant: &str) -> Result<VerifiedSupportScopeV1, Failure> {
    if bytes.len() > DAG_MAX_INPUT_BYTES {
        return Err(Failure::WireInvalid);
    }
    let value = decode_unique_schema_json(bytes).map_err(|_| Failure::WireInvalid)?;
    let scope = VerifiedSupportScopeV1::deserialize(value).map_err(|_| Failure::WireInvalid)?;
    scope.validate()?;
    if scope.tenant_id != tenant {
        return Err(Failure::InvalidScope);
    }
    Ok(scope)
}

pub(crate) fn validate_preflight(
    request: &OwnerValidationRequestV1,
) -> Result<OwnerValidationResultV1> {
    request.validate_shape()?;
    let contract = LoadVerifiedRules::contract();
    ensure!(
        request.operation == contract.reference
            && request.owner == contract.owner
            && request.contract_hash == contract.fingerprint()?
            && request.input_schemas == contract.inputs
            && request.command_bytes == b"{}"
            && request.produced_input_ports.is_empty()
            && request.external_inputs.len() == 1,
        "Verified support envelope denied"
    );
    let input = request
        .external_inputs
        .get(&PortId::from("scope"))
        .context("Verified support scope missing")?;
    decode(&input.payload, &request.scope.tenant_id)?;
    Ok(OwnerValidationResultV1::accepted(request)?)
}

pub(crate) fn prepare_invocation(
    invocation: &OwnerInvocationV1,
) -> Result<(&[u8], VerifiedSupportScopeV1), Failure> {
    let contract = LoadVerifiedRules::contract();
    let checked = &invocation.checked_dispatch;
    let port = PortId::from("scope");
    let bound = invocation
        .bound_inputs
        .get(&port)
        .ok_or(Failure::InvalidScope)?;
    if checked.operation != contract.reference
        || checked.owner != contract.owner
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
        return Err(Failure::InvalidScope);
    }
    let bytes = bound.artifact.payload.as_slice();
    Ok((bytes, decode(bytes, &checked.scope.tenant_id)?))
}

pub(crate) struct VerifiedSupportOwner {
    pool: PgPool,
    client: Client,
    namespace: String,
    routes: TrustedRouteCatalog,
}

impl VerifiedSupportOwner {
    pub(crate) async fn from_env(
        effect_pool: &PgPool,
        client: Client,
        namespace: &str,
    ) -> Result<Option<Self>> {
        let Some(path) = std::env::var_os("PG_VERIFIED_SUPPORT_READER_DATABASE_URL_FILE") else {
            return Ok(None);
        };
        let bytes = super::operator_dag_governance::read_private_operator_file(
            Path::new(&path),
            "Verified support reader DSN",
        )?;
        let url = String::from_utf8(bytes)?;
        let url = url.trim_end_matches(['\r', '\n']);
        ensure!(
            !url.is_empty() && url.trim() == url && !url.contains(['\r', '\n']),
            "Verified support reader DSN malformed"
        );
        let pool = PgPool::connect(url)
            .await
            .map_err(|_| anyhow::anyhow!("Verified support database unavailable"))?;
        assert_unprivileged_pg_effect_role(&pool).await?;
        let login: String = sqlx::query_scalar("SELECT session_user::text")
            .fetch_one(&pool)
            .await?;
        let effect_login: String = sqlx::query_scalar("SELECT session_user::text")
            .fetch_one(effect_pool)
            .await?;
        ensure!(
            login != effect_login,
            "Verified support requires separate LOGIN"
        );
        let rights: bool = sqlx::query_scalar(
            "SELECT has_function_privilege(current_user,
                 'pipeline.read_verified_support_for_run_v1(uuid,text,text,text,text,text,text,text,text,bytea,bytea)','EXECUTE')
             AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_class c
                 JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace
                 WHERE n.nspname !~ '^pg_' AND n.nspname<>'information_schema'
                   AND c.relkind IN ('r','p','v','m','f')
                   AND (has_any_column_privilege(current_user,c.oid,'INSERT')
                     OR has_any_column_privilege(current_user,c.oid,'UPDATE')
                     OR has_table_privilege(current_user,c.oid,'DELETE')
                     OR has_table_privilege(current_user,c.oid,'TRUNCATE')
                     OR (n.nspname IN ('verified','raw','extracted','kb')
                         AND has_any_column_privilege(current_user,c.oid,'SELECT'))))",
        )
        .fetch_one(&pool)
        .await?;
        ensure!(
            rights,
            "Verified support reader requires exact read capability only"
        );
        let build = std::env::var("WORKER_BUILD_ID")?;
        let path = std::env::var_os("TEMPORAL_OPERATION_DAG_CATALOG_PATH")
            .context("Verified support requires installed route catalog")?;
        let bundle = trusted_owner_catalog::load_trusted_owner_bundle(Path::new(&path))?;
        let contract = LoadVerifiedRules::contract();
        ensure!(
            bundle.routes.catalog().contract(&contract.reference) == Some(&contract)
                && bundle.routes.trusted_snapshot_for([&contract.reference])?
                    == vec![route(&build)?],
            "Verified support route differs from compiled owner"
        );
        bundle.verify_caller_schema(&contract.reference, &schema()?)?;
        Ok(Some(Self {
            pool,
            client,
            namespace: namespace.into(),
            routes: bundle.routes,
        }))
    }

    pub(crate) async fn read(
        &self,
        ctx: &ActivityContext,
        invocation: &OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        invocation
            .verify_integrity(&self.routes)
            .map_err(|_| terminal(Failure::InvalidScope))?;
        let info = ctx.info();
        if info.workflow_type.as_deref() != Some(OWNER_OPERATION_CHILD_TYPE_V1)
            || info.task_queue != PG_EFFECT_TASK_QUEUE
        {
            return Err(terminal(Failure::ReadDenied));
        }
        let execution = TemporalExecutionIdentityV4 {
            workflow_id: info
                .workflow_id
                .clone()
                .ok_or_else(|| terminal(Failure::ReadDenied))?,
            run_id: info
                .workflow_run_id
                .clone()
                .ok_or_else(|| terminal(Failure::ReadDenied))?,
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
        .map_err(|_| terminal(Failure::ReadDenied))?;
        let (bytes, scope) = prepare_invocation(invocation).map_err(terminal)?;
        let checked = &invocation.checked_dispatch;
        let output = read_verified_support_for_run(
            &self.pool,
            &scope,
            VerifiedSupportRun {
                run_id: Uuid::parse_str(&checked.scope.run_id)
                    .map_err(|_| terminal(Failure::InvalidScope))?,
                instance: checked.instance.as_str(),
                parent_run: &invocation.parent.run_id,
                plan_hash: checked.plan_hash.as_str(),
                parent_start: proof.parent_start_bytes(),
                input_bytes: bytes,
            },
        )
        .await
        .map_err(|failure| {
            if failure == Failure::DatabaseUnavailable {
                ActivityError::application(ApplicationFailure::new(std::io::Error::other(
                    failure.temporal_message(),
                )))
            } else {
                terminal(failure)
            }
        })?;
        let payload = serde_json::to_vec(&output).map_err(|_| terminal(Failure::WireInvalid))?;
        let receipt_bytes = serde_json::to_vec(&(
            "pg.verified_support.read_v1",
            &checked.execution_key,
            &checked.plan_hash,
            &output.as_of_date,
            owner_content_hash(&payload),
        ))
        .map_err(|_| terminal(Failure::WireInvalid))?;
        let contract = LoadVerifiedRules::contract();
        let port = PortId::from("support");
        let result = OwnerResultV1 {
            dispatch_execution_key: checked.execution_key.clone(),
            outputs: BTreeMap::from([(
                port.clone(),
                AdmittedArtifactV1 {
                    schema: contract.outputs[&port].clone(),
                    scope: checked.scope.clone(),
                    provenance: "pg.verified_support.read_v1".into(),
                    payload,
                },
            )]),
            receipt_bytes,
        };
        enforce_json_budget(&result, DAG_MAX_RESULT_BYTES, "Verified support result")
            .map_err(|_| terminal(Failure::ResultTooLarge))?;
        result
            .verify_integrity(checked, &self.routes)
            .map_err(|_| terminal(Failure::InvalidSupport))?;
        Ok(result)
    }
}

fn terminal(failure: Failure) -> ActivityError {
    super::activity_terminal(&failure.temporal_message())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_scope_schema_and_duplicate_field_rejection() {
        let contract = LoadVerifiedRules::contract();
        schema().unwrap().validate(&contract).unwrap();
        assert_eq!(contract.inputs.len(), 1);
        assert!(contract.inputs.contains_key(&PortId::from("scope")));
        assert!(contract.outputs.contains_key(&PortId::from("support")));
        assert!(catalog_document(&"a".repeat(40))
            .unwrap()
            .contains(OPERATION_ID));
        assert!(decode(br#"{"tenant_id":"a","tenant_id":"b"}"#, "a").is_err());
        assert!(catalog_document("dev").is_err());
    }
}
