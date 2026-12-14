//! Native exact Truth review request and authenticated vote on existing PG queues.
//! Separate credentials and exact atomic receipts for each operation.
use std::{collections::BTreeMap, path::Path};

use anyhow::{ensure, Context, Result};
use operation_protocol::owner_failure_diagnostic::PublicOwnerFailure;
use operation_protocol::{
    enforce_json_budget, owner_content_hash, AdmittedArtifactV1, ArtifactBinding, Operation,
    OperationContract, OwnerInvocationV1, OwnerResultV1, OwnerValidationRequestV1,
    OwnerValidationResultV1, PinnedOwnerRouteV1, PortId, TemporalExecutionIdentityV4,
    TrustedRouteCatalog, DAG_MAX_RESULT_BYTES, OWNER_OPERATION_CHILD_TYPE_V1,
};
use postgres_store::truth_review_effect_v3::{
    assert_unprivileged_pg_effect_role, PG_EFFECT_TASK_QUEUE, PG_OWNER_TASK_QUEUE_V1,
};
use serde::Serialize;
use sqlx::PgPool;
use temporalio_client::Client;
use temporalio_sdk::activities::{ActivityContext, ActivityError};
use temporalio_sdk::ApplicationFailure;
use truth_domain::operation_owner_schema_json::{
    decode_pg_truth_review_write, encode_pg_truth_review_write_output,
    pg_truth_review_write_schemas, validate_pg_truth_review_write_request,
    PreparedTruthReviewWriteV1, TruthReviewWriteOutputV1,
};
use truth_domain::review_decisions::{
    TruthHumanReviewDecisionV1, TruthReviewQueueStateV1, TruthReviewRecordedV1,
    TruthReviewRecordingV1, TruthReviewTaskIdentityV1,
};
use truth_domain::review_write_contract::{
    RequestTruthReviewV1, SubmitTruthReviewV1, TruthReviewWriteFailureV1,
};
use uuid::Uuid;

pub(crate) use truth_domain::review_write_contract::REQUEST_ID as OPERATION_ID;
pub(crate) use truth_domain::review_write_contract::SUBMIT_ID;
use TruthReviewWriteFailureV1 as Failure;

fn compiled_route(build_id: &str, contract: &OperationContract) -> Result<PinnedOwnerRouteV1> {
    ensure!(
        build_id.len() == 40
            && build_id.bytes().all(|byte| byte.is_ascii_hexdigit())
            && build_id.bytes().any(|byte| byte != b'0'),
        "Truth review build must be an immutable source SHA"
    );
    Ok(PinnedOwnerRouteV1 {
        operation: contract.reference.clone(),
        owner: contract.owner.clone(),
        contract_hash: contract.fingerprint()?,
        workflow_type: OWNER_OPERATION_CHILD_TYPE_V1.into(),
        task_queue: PG_OWNER_TASK_QUEUE_V1.into(),
        build_id: build_id.into(),
    })
}

pub(crate) fn catalog_document(build_id: &str) -> Result<serde_json::Value> {
    catalog_for(build_id, RequestTruthReviewV1::contract())
}

pub(crate) fn submit_catalog_document(build_id: &str) -> Result<serde_json::Value> {
    catalog_for(build_id, SubmitTruthReviewV1::contract())
}

fn catalog_for(build_id: &str, contract: OperationContract) -> Result<serde_json::Value> {
    let schemas = pg_truth_review_write_schemas()?;
    Ok(serde_json::json!({
        "schema_revision": 3,
        "entries": [{
            "contract": contract,
            "route": compiled_route(build_id, &contract)?,
            "parameter_schema": {"type": "object", "additionalProperties": false},
            "owner_schema": schemas[&contract.reference],
        }],
    }))
}

pub(crate) fn validate_preflight(
    request: &OwnerValidationRequestV1,
) -> Result<OwnerValidationResultV1> {
    ensure!(
        request.operation == RequestTruthReviewV1::contract().reference
            || request.operation == SubmitTruthReviewV1::contract().reference,
        "not an exact Truth review operation"
    );
    Ok(validate_pg_truth_review_write_request(request)?)
}

pub(crate) fn prepare_invocation(
    invocation: &OwnerInvocationV1,
) -> Result<(&[u8], PreparedTruthReviewWriteV1), Failure> {
    let contract = RequestTruthReviewV1::contract();
    let checked = &invocation.checked_dispatch;
    let port = PortId::from("case");
    let bound = invocation
        .bound_inputs
        .get(&port)
        .ok_or(Failure::InvalidEnvelope)?;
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
        return Err(Failure::InvalidEnvelope);
    }
    let bytes = bound.artifact.payload.as_slice();
    let input = decode_pg_truth_review_write(&checked.operation, &BTreeMap::from([(port, bytes)]))?;
    Ok((bytes, input))
}

pub(crate) fn prepare_submit_invocation(
    invocation: &OwnerInvocationV1,
) -> Result<(&[u8], &[u8], PreparedTruthReviewWriteV1), Failure> {
    let contract = SubmitTruthReviewV1::contract();
    let checked = &invocation.checked_dispatch;
    if checked.operation != contract.reference
        || checked.owner != contract.owner
        || checked.effects != contract.effects
        || checked.idempotency != contract.idempotency
        || invocation.command_bytes != b"{}"
        || invocation.bound_inputs.len() != 2
    {
        return Err(Failure::InvalidEnvelope);
    }
    let bytes = |name: &str| {
        let port = PortId::from(name);
        let bound = invocation
            .bound_inputs
            .get(&port)
            .ok_or(Failure::InvalidEnvelope)?;
        if !matches!(&bound.source, ArtifactBinding::External { artifact }
            if artifact == &bound.artifact_id)
            || bound.produced_evidence.is_some()
            || bound.artifact.scope != checked.scope
            || bound.artifact.schema != contract.inputs[&port]
        {
            return Err(Failure::InvalidEnvelope);
        }
        Ok(bound.artifact.payload.as_slice())
    };
    let task = bytes("task")?;
    let decision = bytes("decision")?;
    let input = decode_pg_truth_review_write(
        &checked.operation,
        &BTreeMap::from([
            (PortId::from("task"), task),
            (PortId::from("decision"), decision),
        ]),
    )?;
    Ok((task, decision, input))
}

#[derive(Serialize)]
struct SubmitReceipt<'a> {
    receipt_id: Uuid,
    dispatch_execution_key: &'a str,
    review_payload_hash: String,
}

#[derive(Serialize)]
struct RequestReceipt<'a> {
    receipt_id: Uuid,
    dispatch_execution_key: &'a str,
    task_payload_hash: String,
}

pub(crate) struct ReviewRequestOwner {
    pool: PgPool,
    client: Client,
    namespace: String,
    routes: TrustedRouteCatalog,
}

impl ReviewRequestOwner {
    pub(crate) async fn from_env(
        effect_pool: &PgPool,
        client: Client,
        namespace: &str,
    ) -> Result<Option<Self>> {
        Self::from_operation_env(effect_pool, client, namespace, false).await
    }

    pub(crate) async fn submit_from_env(
        effect_pool: &PgPool,
        client: Client,
        namespace: &str,
    ) -> Result<Option<Self>> {
        Self::from_operation_env(effect_pool, client, namespace, true).await
    }

    async fn from_operation_env(
        effect_pool: &PgPool,
        client: Client,
        namespace: &str,
        submit: bool,
    ) -> Result<Option<Self>> {
        let variable = if submit {
            "PG_TRUTH_REVIEW_SUBMIT_DATABASE_URL_FILE"
        } else {
            "PG_TRUTH_REVIEW_REQUEST_DATABASE_URL_FILE"
        };
        let Some(path) = std::env::var_os(variable) else {
            return Ok(None);
        };
        let bytes = super::operator_dag_governance::read_private_operator_file(
            Path::new(&path),
            "Truth review request owner DSN",
        )?;
        let url = String::from_utf8(bytes)?;
        let url = url.trim_end_matches(['\r', '\n']);
        ensure!(
            !url.is_empty() && url.trim() == url && !url.contains(['\r', '\n']),
            "Truth review request DSN malformed"
        );
        let pool = PgPool::connect(url)
            .await
            .map_err(|_| anyhow::anyhow!("Truth review request database unavailable"))?;
        assert_unprivileged_pg_effect_role(&pool).await?;
        let login: String = sqlx::query_scalar("SELECT session_user::text")
            .fetch_one(&pool)
            .await?;
        let effect_login: String = sqlx::query_scalar("SELECT session_user::text")
            .fetch_one(effect_pool)
            .await?;
        ensure!(
            login != effect_login,
            "Truth review request needs separate LOGIN"
        );
        // Inspect relation OIDs, not name lookup through an inaccessible
        // schema. A restricted owner needs EXECUTE, not USAGE/SELECT on site.
        let rights_query = if submit {
            "SELECT has_function_privilege(current_user,
                 'pipeline.execute_truth_review_submit_v1(uuid,text,text,text,bytea,bytea,bytea)','EXECUTE')
             AND NOT has_function_privilege(current_user,
                 'pipeline.execute_truth_review_request_v1(uuid,text,text,text,text,text,bytea,bytea)','EXECUTE')
             AND (SELECT count(*)=2
                         AND bool_and(NOT has_any_column_privilege(current_user,c.oid,'SELECT'))
                  FROM pg_catalog.pg_class c
                  JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace
                  WHERE (n.nspname,c.relname) IN (
                      ('pipeline','truth_review_submit_receipts_v1'),
                      ('site','seo_hitl_tasks')))"
        } else {
            "SELECT has_function_privilege(current_user,
                 'pipeline.execute_truth_review_request_v1(uuid,text,text,text,text,text,bytea,bytea)','EXECUTE')
             AND (SELECT count(*)=2
                         AND bool_and(NOT has_any_column_privilege(current_user,c.oid,'SELECT'))
                  FROM pg_catalog.pg_class c
                  JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace
                  WHERE (n.nspname,c.relname) IN (
                      ('pipeline','truth_review_request_receipts_v1'),
                      ('site','seo_hitl_tasks'))) "
        };
        let rights: bool = sqlx::query_scalar(rights_query).fetch_one(&pool).await?;
        ensure!(rights, "Truth review request owner rights not provisioned");
        let build_id = std::env::var("WORKER_BUILD_ID")?;
        let catalog_path = std::env::var_os("TEMPORAL_OPERATION_DAG_CATALOG_PATH")
            .context("Truth review request requires installed route catalog")?;
        let bundle = trusted_owner_catalog::load_trusted_owner_bundle(Path::new(&catalog_path))?;
        let contract = if submit {
            SubmitTruthReviewV1::contract()
        } else {
            RequestTruthReviewV1::contract()
        };
        ensure!(
            bundle.routes.catalog().contract(&contract.reference) == Some(&contract)
                && bundle.routes.trusted_snapshot_for([&contract.reference])?
                    == vec![compiled_route(&build_id, &contract)?],
            "installed Truth review request route differs from compiled owner"
        );
        let schemas = pg_truth_review_write_schemas()?;
        bundle.verify_caller_schema(&contract.reference, &schemas[&contract.reference])?;
        Ok(Some(Self {
            pool,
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
        let info = ctx.info();
        if info.workflow_type.as_deref() != Some(OWNER_OPERATION_CHILD_TYPE_V1)
            || info.task_queue != PG_EFFECT_TASK_QUEUE
        {
            return Err(terminal(Failure::HistoryUnverified));
        }
        let execution = TemporalExecutionIdentityV4 {
            workflow_id: info
                .workflow_id
                .clone()
                .ok_or_else(|| terminal(Failure::HistoryUnverified))?,
            run_id: info
                .workflow_run_id
                .clone()
                .ok_or_else(|| terminal(Failure::HistoryUnverified))?,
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
        .map_err(|_| terminal(Failure::HistoryUnverified))?;
        let (source, input) = prepare_invocation(invocation).map_err(terminal)?;
        let checked = &invocation.checked_dispatch;
        let run = Uuid::parse_str(&checked.scope.run_id)
            .map_err(|_| terminal(Failure::InvalidEnvelope))?;
        let mut tx = self.pool.begin().await.map_err(sql_error)?;
        let (receipt, task_key, context_key, candidate_id, source_snapshot_hash, claim_digest): (
            Uuid,
            String,
            String,
            String,
            String,
            String,
        ) = sqlx::query_as(
            "SELECT * FROM pipeline.execute_truth_review_request_v1($1,$2,$3,$4,$5,$6,$7,$8)",
        )
        .bind(run)
        .bind(checked.instance.as_str())
        .bind(&checked.scope.tenant_id)
        .bind(&invocation.parent.run_id)
        .bind(&execution.run_id)
        .bind(&checked.execution_key)
        .bind(proof.parent_start_bytes())
        .bind(source)
        .fetch_one(&mut *tx)
        .await
        .map_err(sql_error)?;
        let task = TruthReviewTaskIdentityV1 {
            task_key,
            context_key,
            candidate_id,
            source_snapshot_hash,
            claim_digest,
        };
        let (port, payload) =
            encode_pg_truth_review_write_output(&input, &TruthReviewWriteOutputV1::Task(task))
                .map_err(terminal)?;
        let receipt_bytes = serde_json::to_vec(&RequestReceipt {
            receipt_id: receipt,
            dispatch_execution_key: &checked.execution_key,
            task_payload_hash: owner_content_hash(&payload),
        })
        .map_err(|_| terminal(Failure::ReceiptConflict))?;
        let contract = RequestTruthReviewV1::contract();
        let result = OwnerResultV1 {
            dispatch_execution_key: checked.execution_key.clone(),
            outputs: BTreeMap::from([(
                port.clone(),
                AdmittedArtifactV1 {
                    schema: contract.outputs[&port].clone(),
                    scope: checked.scope.clone(),
                    provenance: format!("pg.truth.review.request:{receipt}"),
                    payload,
                },
            )]),
            receipt_bytes,
        };
        enforce_json_budget(&result, DAG_MAX_RESULT_BYTES, "Truth review request result")
            .map_err(|_| terminal(Failure::ResultTooLarge))?;
        result
            .verify_integrity(checked, &self.routes)
            .map_err(|_| terminal(Failure::ReceiptConflict))?;
        tx.commit().await.map_err(sql_error)?;
        Ok(result)
    }

    pub(crate) async fn submit(
        &self,
        ctx: &ActivityContext,
        invocation: &OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        let info = ctx.info();
        if info.workflow_type.as_deref() != Some(OWNER_OPERATION_CHILD_TYPE_V1)
            || info.task_queue != PG_EFFECT_TASK_QUEUE
        {
            return Err(terminal(Failure::HistoryUnverified));
        }
        let execution = TemporalExecutionIdentityV4 {
            workflow_id: info
                .workflow_id
                .clone()
                .ok_or_else(|| terminal(Failure::HistoryUnverified))?,
            run_id: info
                .workflow_run_id
                .clone()
                .ok_or_else(|| terminal(Failure::HistoryUnverified))?,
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
        .map_err(|_| terminal(Failure::HistoryUnverified))?;
        let (task_bytes, decision_bytes, input) =
            prepare_submit_invocation(invocation).map_err(terminal)?;
        let checked = &invocation.checked_dispatch;
        let run = Uuid::parse_str(&checked.scope.run_id)
            .map_err(|_| terminal(Failure::InvalidEnvelope))?;
        let mut tx = self.pool.begin().await.map_err(sql_error)?;
        let (
            receipt,
            task_key,
            context_key,
            candidate_id,
            source_snapshot_hash,
            claim_digest,
            decision,
            queue_state,
            recording,
            expected_task_hash,
            expected_decision_hash,
            expected_command_hash,
        ): (
            Uuid,
            String,
            String,
            String,
            String,
            String,
            String,
            String,
            String,
            String,
            String,
            String,
        ) = sqlx::query_as(
            "SELECT * FROM pipeline.execute_truth_review_submit_v1($1,$2,$3,$4,$5,$6,$7)",
        )
        .bind(run)
        .bind(&invocation.parent.run_id)
        .bind(&execution.run_id)
        .bind(&checked.execution_key)
        .bind(proof.parent_start_bytes())
        .bind(task_bytes)
        .bind(decision_bytes)
        .fetch_one(&mut *tx)
        .await
        .map_err(sql_error)?;
        if expected_task_hash != owner_content_hash(task_bytes)
            || expected_decision_hash != owner_content_hash(decision_bytes)
            || expected_command_hash != owner_content_hash(&invocation.command_bytes)
        {
            return Err(terminal(Failure::AdmissionDenied));
        }
        let output = TruthReviewRecordedV1 {
            task: TruthReviewTaskIdentityV1 {
                task_key,
                context_key,
                candidate_id,
                source_snapshot_hash,
                claim_digest,
            },
            decision: TruthHumanReviewDecisionV1::from_storage_label(&decision)
                .ok_or_else(|| terminal(Failure::ReceiptConflict))?,
            queue_state: TruthReviewQueueStateV1::from_storage_label(&queue_state)
                .ok_or_else(|| terminal(Failure::ReceiptConflict))?,
            recording: match recording.as_str() {
                "recorded" => TruthReviewRecordingV1::Recorded,
                "already_recorded" => TruthReviewRecordingV1::AlreadyRecorded,
                _ => return Err(terminal(Failure::ReceiptConflict)),
            },
        };
        let (port, payload) = encode_pg_truth_review_write_output(
            &input,
            &TruthReviewWriteOutputV1::Recorded(output),
        )
        .map_err(terminal)?;
        let receipt_bytes = serde_json::to_vec(&SubmitReceipt {
            receipt_id: receipt,
            dispatch_execution_key: &checked.execution_key,
            review_payload_hash: owner_content_hash(&payload),
        })
        .map_err(|_| terminal(Failure::ReceiptConflict))?;
        let contract = SubmitTruthReviewV1::contract();
        let result = OwnerResultV1 {
            dispatch_execution_key: checked.execution_key.clone(),
            outputs: BTreeMap::from([(
                port.clone(),
                AdmittedArtifactV1 {
                    schema: contract.outputs[&port].clone(),
                    scope: checked.scope.clone(),
                    provenance: format!("pg.truth.review.submit:{receipt}"),
                    payload,
                },
            )]),
            receipt_bytes,
        };
        enforce_json_budget(&result, DAG_MAX_RESULT_BYTES, "Truth review submit result")
            .map_err(|_| terminal(Failure::ResultTooLarge))?;
        result
            .verify_integrity(checked, &self.routes)
            .map_err(|_| terminal(Failure::ReceiptConflict))?;
        tx.commit().await.map_err(sql_error)?;
        Ok(result)
    }
}

fn terminal(failure: Failure) -> ActivityError {
    super::activity_terminal(&failure.temporal_message())
}

fn sql_error(error: sqlx::Error) -> ActivityError {
    let code = error.as_database_error().and_then(|error| error.code());
    if matches!(code.as_deref(), Some("P0002" | "40001" | "40P01" | "55P03"))
        || matches!(error, sqlx::Error::Io(_) | sqlx::Error::PoolTimedOut)
    {
        // A retry can only recover the same atomic receipt. No new request
        // or alternate task is issued if the original commit is ambiguous.
        ActivityError::application(ApplicationFailure::new(std::io::Error::other(
            Failure::OutcomeUnknown.temporal_message(),
        )))
    } else {
        terminal(Failure::AdmissionDenied)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_exposes_only_exact_request_not_submit() {
        let build = "a".repeat(40);
        let document = catalog_document(&build).unwrap();
        let entries = document["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0]["contract"],
            serde_json::to_value(RequestTruthReviewV1::contract()).unwrap()
        );
        assert!(catalog_document("dev").is_err());
    }

    #[test]
    fn submit_catalog_exposes_only_authenticated_vote() {
        let build = "a".repeat(40);
        let document = submit_catalog_document(&build).unwrap();
        let entries = document["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0]["contract"],
            serde_json::to_value(SubmitTruthReviewV1::contract()).unwrap()
        );
        assert!(submit_catalog_document("dev").is_err());
    }
}
