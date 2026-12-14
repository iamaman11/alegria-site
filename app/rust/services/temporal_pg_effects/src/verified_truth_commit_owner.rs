//! Native independently admitted Verified Truth commit on the existing PG
//! owner queue. Real History, complete PG evidence, atomic receipt; no I/O
//! to other business owners or providers.
use std::{collections::BTreeMap, path::Path};

use anyhow::{ensure, Context, Result};
use operation_protocol::owner_failure_diagnostic::PublicOwnerFailure;
use operation_protocol::{
    enforce_json_budget, owner_content_hash, AdmittedArtifactV1, ArtifactBinding, Operation,
    OwnerInvocationV1, OwnerResultV1, OwnerValidationRequestV1, OwnerValidationResultV1,
    PinnedOwnerRouteV1, PortId, TemporalExecutionIdentityV4, TrustedRouteCatalog,
    DAG_MAX_RESULT_BYTES, OWNER_OPERATION_CHILD_TYPE_V1,
};
use postgres_store::{
    truth_review_effect_v3::{
        assert_unprivileged_pg_effect_role, PG_EFFECT_TASK_QUEUE, PG_OWNER_TASK_QUEUE_V1,
    },
    verified_truth_commit::{
        execute_verified_truth_commit_in_tx, prepare_verified_truth_commit_in_tx,
        VerifiedTruthCommitExecution,
    },
};
use serde::Serialize;
use sqlx::PgPool;
use temporalio_client::Client;
use temporalio_sdk::{
    activities::{ActivityContext, ActivityError},
    ApplicationFailure,
};
use truth_domain::{
    operation_owner_schema_json::{
        decode_verified_truth_commit, pg_verified_truth_commit_schema,
        validate_pg_verified_truth_commit_request,
    },
    verified_commit_contract::{
        CommitVerifiedTruthV1, VerifiedTruthCommitFailureV1 as Failure, VerifiedTruthCommitInputV1,
    },
};
use uuid::Uuid;

pub(crate) use truth_domain::verified_commit_contract::OPERATION_ID;

fn route(build: &str) -> Result<PinnedOwnerRouteV1> {
    ensure!(
        build.len() == 40
            && build.bytes().all(|byte| byte.is_ascii_hexdigit())
            && build.bytes().any(|byte| byte != b'0'),
        "Verified Truth owner requires an immutable build SHA"
    );
    let contract = CommitVerifiedTruthV1::contract();
    Ok(PinnedOwnerRouteV1 {
        operation: contract.reference.clone(),
        owner: contract.owner.clone(),
        contract_hash: contract.fingerprint()?,
        workflow_type: OWNER_OPERATION_CHILD_TYPE_V1.into(),
        task_queue: PG_OWNER_TASK_QUEUE_V1.into(),
        build_id: build.into(),
    })
}

pub(crate) fn catalog_document(build: &str) -> Result<serde_json::Value> {
    Ok(serde_json::json!({
        "schema_revision": 3,
        "entries": [{
            "contract": CommitVerifiedTruthV1::contract(),
            "route": route(build)?,
            "parameter_schema": {"type": "object", "additionalProperties": false},
            "owner_schema": pg_verified_truth_commit_schema()?,
        }],
    }))
}

pub(crate) fn validate_preflight(
    request: &OwnerValidationRequestV1,
) -> Result<OwnerValidationResultV1> {
    Ok(validate_pg_verified_truth_commit_request(request)?)
}

pub(crate) fn prepare_invocation(
    invocation: &OwnerInvocationV1,
) -> Result<(&[u8], VerifiedTruthCommitInputV1), Failure> {
    let contract = CommitVerifiedTruthV1::contract();
    let checked = &invocation.checked_dispatch;
    let port = PortId::from("decision");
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
    Ok((bytes, decode_verified_truth_commit(bytes)?))
}

async fn private_pool(path: &Path) -> Result<PgPool> {
    let bytes = super::operator_dag_governance::read_private_operator_file(
        path,
        "Verified Truth database DSN",
    )?;
    let url = String::from_utf8(bytes)?;
    let url = url.trim_end_matches(['\r', '\n']);
    ensure!(
        !url.is_empty() && url.trim() == url && !url.contains(['\r', '\n']),
        "Verified Truth database DSN malformed"
    );
    PgPool::connect(url)
        .await
        .map_err(|_| anyhow::anyhow!("Verified Truth database unavailable"))
}

/// Independent read-only preparation of the strict expected digest input.
/// The operator cannot mint an admission, mutate Truth or start Temporal.
pub(crate) async fn prepare_input(tenant: &str, context: &str) -> Result<String> {
    let path = std::env::var_os("PG_VERIFIED_TRUTH_READER_DATABASE_URL_FILE")
        .context("Verified Truth independent reader DSN is not configured")?;
    let pool = private_pool(Path::new(&path)).await?;
    assert_unprivileged_pg_effect_role(&pool).await?;
    let mut tx = pool.begin().await?;
    let prepared = prepare_verified_truth_commit_in_tx(&mut tx, tenant, context).await?;
    let input = prepared.input().clone();
    tx.rollback().await?;
    Ok(serde_json::to_string(&input)?)
}

pub(crate) struct VerifiedCommitOwner {
    pool: PgPool,
    client: Client,
    namespace: String,
    routes: TrustedRouteCatalog,
}

#[derive(Serialize)]
struct CommitReceipt<'a> {
    receipt_id: &'a str,
    dispatch_execution_key: &'a str,
    result_payload_hash: String,
}

impl VerifiedCommitOwner {
    pub(crate) async fn from_env(
        effect_pool: &PgPool,
        client: Client,
        namespace: &str,
    ) -> Result<Option<Self>> {
        let Some(path) = std::env::var_os("PG_VERIFIED_TRUTH_COMMIT_DATABASE_URL_FILE") else {
            return Ok(None);
        };
        let pool = private_pool(Path::new(&path)).await?;
        let login: String = sqlx::query_scalar("SELECT session_user::text")
            .fetch_one(&pool)
            .await?;
        let effect_login: String = sqlx::query_scalar("SELECT session_user::text")
            .fetch_one(effect_pool)
            .await?;
        ensure!(
            login != effect_login,
            "Verified Truth requires separate LOGIN"
        );
        sqlx::query("SELECT pipeline.assert_verified_truth_commit_writer_v1()")
            .execute(&pool)
            .await?;
        let rights: bool = sqlx::query_scalar(
            "SELECT has_function_privilege(current_user,
                'pipeline.prepare_verified_truth_commit_v1(uuid,text,text,text,text,text,bytea,bytea)','EXECUTE')
             AND has_function_privilege(current_user,
                'pipeline.finish_verified_truth_commit_v1(uuid,text,bytea)','EXECUTE')
             AND has_function_privilege(current_user,
                'pipeline.read_verified_truth_commit_snapshot_v1(text,text)','EXECUTE')
             AND has_function_privilege(current_user,
                'pipeline.reconcile_verified_truth_commit_reviews_v1(text,text)','EXECUTE')
             AND has_function_privilege(current_user,
                'pipeline.lock_verified_truth_commit_profile_v1(text,text)','EXECUTE')",
        )
        .fetch_one(&pool)
        .await?;
        ensure!(rights, "Verified Truth owner capability grants missing");
        let build = std::env::var("WORKER_BUILD_ID")?;
        let path = std::env::var_os("TEMPORAL_OPERATION_DAG_CATALOG_PATH")
            .context("Verified Truth requires installed route catalog")?;
        let bundle = trusted_owner_catalog::load_trusted_owner_bundle(Path::new(&path))?;
        let contract = CommitVerifiedTruthV1::contract();
        ensure!(
            bundle.routes.catalog().contract(&contract.reference) == Some(&contract)
                && bundle.routes.trusted_snapshot_for([&contract.reference])?
                    == vec![route(&build)?],
            "Verified Truth route differs from compiled owner"
        );
        bundle.verify_caller_schema(&contract.reference, &pg_verified_truth_commit_schema()?)?;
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
        invocation
            .verify_integrity(&self.routes)
            .map_err(|_| terminal(Failure::InvalidEnvelope))?;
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
        let mut tx = self.pool.begin().await.map_err(|_| retry_unknown())?;
        let receipt = execute_verified_truth_commit_in_tx(
            &mut tx,
            VerifiedTruthCommitExecution {
                run_id: run,
                instance: checked.instance.as_str(),
                tenant: &checked.scope.tenant_id,
                parent_run: &invocation.parent.run_id,
                child_run: &execution.run_id,
                dispatch: &checked.execution_key,
                parent_start: proof.parent_start_bytes(),
                source,
            },
        )
        .await
        .map_err(|failure| {
            if failure == Failure::OutcomeUnknown {
                retry_unknown()
            } else {
                terminal(failure)
            }
        })?;
        if !receipt.matches_request(&input) {
            return Err(terminal(Failure::ReceiptConflict));
        }
        let payload =
            serde_json::to_vec(&receipt).map_err(|_| terminal(Failure::ReceiptConflict))?;
        let receipt_bytes = serde_json::to_vec(&CommitReceipt {
            receipt_id: &receipt.receipt_id,
            dispatch_execution_key: &checked.execution_key,
            result_payload_hash: owner_content_hash(&payload),
        })
        .map_err(|_| terminal(Failure::ReceiptConflict))?;
        let contract = CommitVerifiedTruthV1::contract();
        let port = PortId::from("receipt");
        let result = OwnerResultV1 {
            dispatch_execution_key: checked.execution_key.clone(),
            outputs: BTreeMap::from([(
                port.clone(),
                AdmittedArtifactV1 {
                    schema: contract.outputs[&port].clone(),
                    scope: checked.scope.clone(),
                    provenance: format!("pg.truth.verified.commit:{}", receipt.receipt_id),
                    payload,
                },
            )]),
            receipt_bytes,
        };
        enforce_json_budget(
            &result,
            DAG_MAX_RESULT_BYTES,
            "Verified Truth commit result",
        )
        .map_err(|_| terminal(Failure::ResultTooLarge))?;
        result
            .verify_integrity(checked, &self.routes)
            .map_err(|_| terminal(Failure::ReceiptConflict))?;
        tx.commit().await.map_err(|_| retry_unknown())?;
        Ok(result)
    }
}

fn terminal(failure: Failure) -> ActivityError {
    super::activity_terminal(&failure.temporal_message())
}

fn retry_unknown() -> ActivityError {
    ActivityError::application(ApplicationFailure::new(std::io::Error::other(
        Failure::OutcomeUnknown.temporal_message(),
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_exposes_only_verified_commit() {
        let catalog = catalog_document(&"a".repeat(40)).unwrap();
        assert_eq!(catalog["entries"].as_array().unwrap().len(), 1);
        assert_eq!(
            catalog["entries"][0]["contract"],
            serde_json::to_value(CommitVerifiedTruthV1::contract()).unwrap(),
        );
        assert!(catalog_document("dev").is_err());
    }
}
