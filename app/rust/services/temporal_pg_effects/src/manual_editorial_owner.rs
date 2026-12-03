//! Native ED-02 manual completion in the existing generic PG owner.
use std::{collections::BTreeMap, path::Path};

use anyhow::{ensure, Context, Result};
use editorial_core::editorial_effect_contracts::SubmitManualEditorialDraft;
use editorial_core::operation_owner_schema_json::{
    decode_editorial_draft_result, decode_manual_editorial_submission,
    editorial_effect_owner_schemas, encode_manual_completion_receipt,
    prepare_manual_editorial_completion,
};
use operation_protocol::{
    enforce_json_budget, AdmittedArtifactV1, ArtifactBinding, Operation, OwnerInvocationV1,
    OwnerResultV1, OwnerValidationRequestV1, OwnerValidationResultV1, PinnedOwnerRouteV1, PortId,
    TemporalExecutionIdentityV4, TrustedRouteCatalog, DAG_MAX_RESULT_BYTES,
    OWNER_OPERATION_CHILD_TYPE_V1,
};
use postgres_store::truth_review_effect_v3::{
    assert_unprivileged_pg_effect_role, PG_EFFECT_TASK_QUEUE, PG_OWNER_TASK_QUEUE_V1,
};
use sqlx::PgPool;
use temporalio_client::Client;
use temporalio_sdk::activities::{ActivityContext, ActivityError};
use temporalio_sdk::ApplicationFailure;
use uuid::Uuid;

pub(crate) const OPERATION_ID: &str = "editorial.draft.submit_manual";

pub(crate) fn compiled_route(build_id: &str) -> Result<PinnedOwnerRouteV1> {
    ensure!(
        build_id.len() == 40
            && build_id.bytes().all(|byte| byte.is_ascii_hexdigit())
            && build_id.bytes().any(|byte| byte != b'0'),
        "manual editorial owner build must be an immutable source SHA"
    );
    let contract = SubmitManualEditorialDraft::contract();
    Ok(PinnedOwnerRouteV1 {
        operation: contract.reference.clone(),
        owner: contract.owner.clone(),
        contract_hash: contract.fingerprint()?,
        workflow_type: OWNER_OPERATION_CHILD_TYPE_V1.into(),
        task_queue: PG_OWNER_TASK_QUEUE_V1.into(),
        build_id: build_id.into(),
    })
}

pub(crate) fn validate_preflight(
    request: &OwnerValidationRequestV1,
) -> Result<OwnerValidationResultV1> {
    request.validate_shape()?;
    let contract = SubmitManualEditorialDraft::contract();
    ensure!(
        request.operation == contract.reference
            && request.owner == contract.owner
            && request.contract_hash == contract.fingerprint()?
            && request.input_schemas == contract.inputs
            && request.command_bytes == b"{}"
            && request.produced_input_ports.is_empty()
            && request.external_inputs.len() == 1,
        "manual editorial preflight requires exact external submission"
    );
    let input = request
        .external_inputs
        .get(&PortId::from("input"))
        .context("manual editorial submission missing")?;
    decode_manual_editorial_submission(&input.payload, &request.scope)?;
    Ok(OwnerValidationResultV1::accepted(request)?)
}

pub(crate) fn validate_invocation(invocation: &OwnerInvocationV1) -> Result<&[u8]> {
    let contract = SubmitManualEditorialDraft::contract();
    let checked = &invocation.checked_dispatch;
    ensure!(
        checked.operation == contract.reference
            && checked.owner == contract.owner
            && checked.effects == contract.effects
            && checked.idempotency == contract.idempotency
            && invocation.command_bytes == b"{}"
            && invocation.bound_inputs.len() == 1,
        "manual editorial invocation contract mismatch"
    );
    let port = PortId::from("input");
    let bound = invocation
        .bound_inputs
        .get(&port)
        .context("manual editorial submission missing")?;
    ensure!(
        matches!(&bound.source, ArtifactBinding::External { artifact }
            if artifact == &bound.artifact_id)
            && bound.produced_evidence.is_none()
            && bound.artifact.scope == checked.scope
            && bound.artifact.schema == contract.inputs[&port],
        "manual editorial submission binding denied"
    );
    decode_manual_editorial_submission(&bound.artifact.payload, &checked.scope)?;
    Ok(&bound.artifact.payload)
}

pub(crate) struct ManualEditorialOwner {
    pool: PgPool,
    client: Client,
    namespace: String,
    routes: TrustedRouteCatalog,
}

impl ManualEditorialOwner {
    pub(crate) async fn from_env(
        effect_pool: &PgPool,
        client: Client,
        namespace: &str,
    ) -> Result<Option<Self>> {
        let Some(path) = std::env::var_os("PG_MANUAL_EDITORIAL_DATABASE_URL_FILE") else {
            return Ok(None);
        };
        let bytes = super::operator_dag_governance::read_private_operator_file(
            Path::new(&path),
            "manual editorial owner DSN",
        )?;
        let url = String::from_utf8(bytes)?;
        let url = url.trim_end_matches(['\r', '\n']);
        ensure!(
            !url.is_empty() && url.trim() == url && !url.contains(['\r', '\n']),
            "manual editorial owner DSN malformed"
        );
        let pool = PgPool::connect(url)
            .await
            .context("connect independent manual editorial owner")?;
        assert_unprivileged_pg_effect_role(&pool).await?;
        let login: String = sqlx::query_scalar("SELECT session_user::text")
            .fetch_one(&pool)
            .await?;
        let effect_login: String = sqlx::query_scalar("SELECT session_user::text")
            .fetch_one(effect_pool)
            .await?;
        ensure!(
            login != effect_login,
            "manual editorial owner requires separate LOGIN"
        );
        let rights: bool = sqlx::query_scalar(
            "SELECT has_function_privilege(current_user,
                 'pipeline.read_manual_editorial_completion_input_v1(uuid,text,bytea,bytea)','EXECUTE')
             AND has_function_privilege(current_user,
                 'pipeline.complete_manual_editorial_task_v1(uuid,text,bytea,text,bytea,bytea)','EXECUTE')
             AND NOT has_function_privilege(current_user,
                 'pipeline.issue_manual_editorial_task_v1(uuid,text,text,jsonb)','EXECUTE')
             AND NOT has_table_privilege(current_user,'pipeline.manual_llm_jobs','SELECT')",
        )
        .fetch_one(&pool)
        .await?;
        ensure!(
            rights,
            "manual editorial owner rights not separately provisioned"
        );
        let build_id = std::env::var("WORKER_BUILD_ID")?;
        let catalog_path = std::env::var_os("TEMPORAL_OPERATION_DAG_CATALOG_PATH")
            .context("manual editorial owner requires installed route catalog")?;
        let bundle = trusted_owner_catalog::load_trusted_owner_bundle(Path::new(&catalog_path))?;
        let contract = SubmitManualEditorialDraft::contract();
        ensure!(
            bundle.routes.catalog().contract(&contract.reference) == Some(&contract)
                && bundle.routes.trusted_snapshot_for([&contract.reference])?
                    == vec![compiled_route(&build_id)?],
            "installed manual editorial route differs from compiled owner"
        );
        let schemas = editorial_effect_owner_schemas()?;
        bundle.verify_caller_schema(&contract.reference, &schemas[&contract.reference])?;
        Ok(Some(Self {
            pool,
            client,
            namespace: namespace.into(),
            routes: bundle.routes,
        }))
    }

    pub(crate) async fn complete(
        &self,
        ctx: &ActivityContext,
        invocation: &OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        let info = ctx.info();
        if info.workflow_type.as_deref() != Some(OWNER_OPERATION_CHILD_TYPE_V1)
            || info.task_queue != PG_EFFECT_TASK_QUEUE
        {
            return Err(super::activity_terminal(
                "editorial.manual.history_unverified",
            ));
        }
        let execution =
            TemporalExecutionIdentityV4 {
                workflow_id: info.workflow_id.clone().ok_or_else(|| {
                    super::activity_terminal("editorial.manual.history_unverified")
                })?,
                run_id: info.workflow_run_id.clone().ok_or_else(|| {
                    super::activity_terminal("editorial.manual.history_unverified")
                })?,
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
        .map_err(|_| super::activity_terminal("editorial.manual.history_unverified"))?;
        let submission = validate_invocation(invocation)
            .map_err(|_| super::activity_terminal("editorial.manual.invalid_submission"))?;
        let checked = &invocation.checked_dispatch;
        let run = Uuid::parse_str(&checked.scope.run_id)
            .map_err(|_| super::activity_terminal("editorial.manual.invalid_scope"))?;
        let (grant, task_bytes, source_hash, command_hash): (Uuid, Vec<u8>, String, String) =
            sqlx::query_as(
                "SELECT * FROM pipeline.read_manual_editorial_completion_input_v1($1,$2,$3,$4)",
            )
            .bind(run)
            .bind(&invocation.parent.run_id)
            .bind(proof.parent_start_bytes())
            .bind(submission)
            .fetch_one(&self.pool)
            .await
            .map_err(read_error)?;
        let (bytes, hash) = prepare_manual_editorial_completion(
            &task_bytes,
            submission,
            &invocation.command_bytes,
            &source_hash,
            &command_hash,
            &checked.scope,
        )
        .map_err(|error| super::activity_terminal(&error.to_string()))?;
        let sha: String =
            sqlx::query_scalar("SELECT encode(public.digest($1::bytea,'sha256'),'hex')")
                .bind(&bytes)
                .fetch_one(&self.pool)
                .await
                .map_err(write_error)?;
        let receipt = encode_manual_completion_receipt(
            &grant.to_string(),
            &checked.execution_key,
            &sha,
            &hash,
        )
        .map_err(|error| super::activity_terminal(&error.to_string()))?;
        let contract = SubmitManualEditorialDraft::contract();
        let port = PortId::from("output");
        let result = OwnerResultV1 {
            dispatch_execution_key: checked.execution_key.clone(),
            outputs: BTreeMap::from([(
                port.clone(),
                AdmittedArtifactV1 {
                    schema: contract.outputs[&port].clone(),
                    scope: checked.scope.clone(),
                    provenance: format!("pg.editorial.manual_submission:{grant}"),
                    payload: bytes.clone(),
                },
            )]),
            receipt_bytes: receipt,
        };
        // Reject an oversized or inconsistent result before persisting it.
        enforce_json_budget(&result, DAG_MAX_RESULT_BYTES, "manual editorial result")
            .map_err(|_| super::activity_terminal("editorial.manual.result_too_large"))?;
        result
            .verify_integrity(checked, &self.routes)
            .map_err(|_| super::activity_terminal("editorial.manual.invalid_result"))?;
        let (stored, stored_sha): (Vec<u8>, String) = sqlx::query_as(
            "SELECT * FROM pipeline.complete_manual_editorial_task_v1($1,$2,$3,$4,$5,$6)",
        )
        .bind(grant)
        .bind(&invocation.parent.run_id)
        .bind(proof.parent_start_bytes())
        .bind(&checked.execution_key)
        .bind(submission)
        .bind(&bytes)
        .fetch_one(&self.pool)
        .await
        .map_err(write_error)?;
        if stored != bytes || stored_sha != sha {
            return Err(super::activity_terminal(
                "editorial.manual.receipt_conflict",
            ));
        }
        decode_editorial_draft_result(&stored, &hash)
            .map_err(|error| super::activity_terminal(&error.to_string()))?;
        Ok(result)
    }
}

fn read_error(error: sqlx::Error) -> ActivityError {
    // The independently confirmed Start may arrive after the Child starts.
    // Retry only the bounded read, never substitute admission.
    if error
        .as_database_error()
        .and_then(|error| error.code())
        .as_deref()
        == Some("P0002")
    {
        return ActivityError::application(ApplicationFailure::new(std::io::Error::other(
            "editorial.manual.confirmed_start_pending",
        )));
    }
    write_error(error)
}

fn write_error(error: sqlx::Error) -> ActivityError {
    // The exact completion transaction permits only byte-identical readback.
    let code = error.as_database_error().and_then(|error| error.code());
    if matches!(code.as_deref(), Some("40001" | "40P01"))
        || matches!(error, sqlx::Error::Io(_) | sqlx::Error::PoolTimedOut)
    {
        ActivityError::application(ApplicationFailure::new(std::io::Error::other(
            "editorial.manual.persistence_outcome_unknown",
        )))
    } else {
        super::activity_terminal("editorial.manual.admission_or_persistence_denied")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use operation_protocol::{
        operation_dag_parent_workflow_id_v2, OperationInstanceId, PlanHash, RunScope,
        OWNER_VALIDATION_SCHEMA_REVISION_V1,
    };
    use std::collections::BTreeSet;

    fn request() -> OwnerValidationRequestV1 {
        let run_id = Uuid::from_u128(0xabc).to_string();
        let scope = RunScope {
            tenant_id: "tenant-a".into(),
            run_id: run_id.clone(),
        };
        let contract = SubmitManualEditorialDraft::contract();
        let fingerprint = contract.fingerprint().unwrap();
        let port = PortId::from("input");
        let payload = br#"{"scope":{"tenant_id":"tenant-a","run_id":"00000000-0000-0000-0000-000000000abc"},"task_id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","input_sha256":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","model":"manual-model","response":{"title":"Kitchen warranty","description":"Coverage","claims":{"overview":[{"support_ref":"source-1","text":"Five years","question":"","evidence_spans":[]}]}}}"#.to_vec();
        OwnerValidationRequestV1 {
            schema_revision: OWNER_VALIDATION_SCHEMA_REVISION_V1,
            parent: TemporalExecutionIdentityV4 {
                workflow_id: operation_dag_parent_workflow_id_v2(&run_id),
                run_id: Uuid::from_u128(0x999).to_string(),
            },
            plan_hash: PlanHash("a".repeat(64)),
            scope: scope.clone(),
            instance: OperationInstanceId::from("manual-editorial"),
            operation: contract.reference,
            owner: contract.owner,
            contract_hash: fingerprint,
            command_bytes: b"{}".to_vec(),
            input_schemas: contract.inputs.clone(),
            external_inputs: BTreeMap::from([(
                port.clone(),
                AdmittedArtifactV1 {
                    schema: contract.inputs[&port].clone(),
                    scope,
                    provenance: "operator-admitted-response".into(),
                    payload,
                },
            )]),
            produced_input_ports: BTreeSet::new(),
        }
    }

    #[test]
    fn preflight_checks_manual_submission_without_sql_or_provider() {
        let request = request();
        validate_preflight(&request)
            .unwrap()
            .verify_success(&request)
            .unwrap();
        let mut malformed = request.clone();
        malformed.command_bytes = b"{\"extra\":true}".to_vec();
        assert!(validate_preflight(&malformed).is_err());
        let mut foreign_scope = request.clone();
        foreign_scope.scope.tenant_id = "another-tenant".into();
        assert!(validate_preflight(&foreign_scope).is_err());
        let mut forged = request.clone();
        forged
            .external_inputs
            .get_mut(&PortId::from("input"))
            .unwrap()
            .payload = b"{}".to_vec();
        assert!(validate_preflight(&forged).is_err());
        let mut produced = request;
        let port = PortId::from("input");
        produced.external_inputs.remove(&port);
        produced.produced_input_ports.insert(port);
        assert!(validate_preflight(&produced).is_err());
    }
}
