//! Native Publishing owner mode of the existing Temporal runtime.
//! Separate queues preserve logical operation ownership; no route is installed
//! by compilation or catalog export. The narrow authority LOGIN is distinct
//! from the existing trusted infrastructure executor. Never grant raw private
//! SQL to the authority LOGIN.
use std::{collections::BTreeMap, path::PathBuf, sync::Arc, time::Duration};

use anyhow::{ensure, Context, Result};
use infrastructure::adapters::sqlx_seo_cms_adapter::{
    execute_native_publication_runtime, execute_native_publishing_admission_in_tx,
    CloudflareStaticDelivery,
};
use operation_protocol::{
    enforce_json_budget, owner_content_hash, AdmittedArtifactV1, OperationContract, OperationRef,
    OwnerInvocationV1, OwnerResultV1, OwnerValidationRequestV1, OwnerValidationResultV1,
    PinnedOwnerRouteV1, TemporalExecutionIdentityV4, TrustedRouteCatalog, DAG_MAX_RESULT_BYTES,
    OWNER_OPERATION_CHILD_TYPE_V1,
};
use seo_steps::publishing_operations::{
    prepare_publishing_effect_invocation, publishing_effect_contracts,
    publishing_effect_owner_schemas, publishing_start_source_bytes,
    validate_publishing_effect_request, PublishingFailureV1, PublishingStartAuthorityV1,
};
use sqlx::{types::Json, PgPool};
use temporalio_client::{Client, WorkflowHistory};
use temporalio_macros::{activities, workflow, workflow_methods};
use temporalio_sdk::activities::{ActivityContext, ActivityError};
use temporalio_sdk::runtime::RuntimeOptions;
use temporalio_sdk::workflow_replayer::{WorkflowReplayer, WorkflowReplayerOptions};
use temporalio_sdk::{
    ActivityOptions, ApplicationFailure, Runtime, Worker, WorkerOptions, WorkflowContext,
    WorkflowContextView, WorkflowResult, WorkflowTermination,
};
use uuid::Uuid;

const PUBLICATION_QUEUE: &str = "alegria-publication-owner-v1";
const ADMISSION_QUEUE: &str = "alegria-publication-admission-v1";

fn contract(operation: &OperationRef) -> Result<OperationContract> {
    publishing_effect_contracts()
        .into_iter()
        .find(|contract| &contract.reference == operation)
        .context("unknown Publishing effect")
}

fn queue(contract: &OperationContract) -> &'static str {
    if contract.owner.as_str() == "postgres_store" {
        ADMISSION_QUEUE
    } else {
        PUBLICATION_QUEUE
    }
}

fn route(contract: &OperationContract, build: &str) -> Result<PinnedOwnerRouteV1> {
    ensure!(
        build.len() == 40
            && build.bytes().all(|b| b.is_ascii_hexdigit())
            && build.bytes().any(|b| b != b'0'),
        "immutable Publishing source SHA required"
    );
    Ok(PinnedOwnerRouteV1 {
        operation: contract.reference.clone(),
        owner: contract.owner.clone(),
        contract_hash: contract.fingerprint()?,
        workflow_type: OWNER_OPERATION_CHILD_TYPE_V1.into(),
        task_queue: queue(contract).into(),
        build_id: build.into(),
    })
}

fn export_catalog(build: &str) -> Result<String> {
    let schemas = publishing_effect_owner_schemas()?;
    let entries = publishing_effect_contracts()
        .into_iter()
        .map(|contract| {
            Ok(serde_json::json!({
                "route": route(&contract, build)?,
                "owner_schema": schemas[&contract.reference],
                "contract": contract,
                "parameter_schema": {"type": "object", "additionalProperties": false}
            }))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(serde_json::to_string(&serde_json::json!({
        "schema_revision": 3,
        "entries": entries
    }))?)
}

fn terminal(failure: PublishingFailureV1) -> ActivityError {
    ActivityError::application(ApplicationFailure::non_retryable(std::io::Error::other(
        serde_json::to_string(&failure).unwrap_or_else(|_| "publishing.failure".into()),
    )))
}

fn workflow_error(_: impl std::fmt::Display) -> WorkflowTermination {
    WorkflowTermination::failed_application(ApplicationFailure::non_retryable(
        std::io::Error::other("publishing.invalid_input"),
    ))
}

fn sql_error(error: sqlx::Error) -> ActivityError {
    if matches!(
        error.as_database_error().and_then(|e| e.code()).as_deref(),
        Some("P0002" | "40001" | "40P01" | "55P03")
    ) {
        ActivityError::application(ApplicationFailure::new(std::io::Error::other(
            "publishing.authority_pending",
        )))
    } else {
        terminal(PublishingFailureV1::AuthorityMissing)
    }
}

struct PublishingActivities {
    authority_pool: PgPool,
    runtime_pool: PgPool,
    client: Client,
    namespace: String,
    routes: TrustedRouteCatalog,
    task_queue: &'static str,
    root: PathBuf,
    origin: String,
}

impl PublishingActivities {
    async fn execute(
        &self,
        ctx: &ActivityContext,
        invocation: &OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        use PublishingFailureV1 as F;
        invocation
            .verify_integrity(&self.routes)
            .map_err(|_| terminal(F::AuthorityMissing))?;
        let checked = &invocation.checked_dispatch;
        let operation = contract(&checked.operation).map_err(|_| terminal(F::InvalidInput))?;
        let info = ctx.info();
        if info.workflow_type.as_deref() != Some(OWNER_OPERATION_CHILD_TYPE_V1)
            || info.task_queue != self.task_queue
            || queue(&operation) != self.task_queue
        {
            return Err(terminal(F::AuthorityMissing));
        }
        let execution = TemporalExecutionIdentityV4 {
            workflow_id: info
                .workflow_id
                .clone()
                .ok_or_else(|| terminal(F::AuthorityMissing))?,
            run_id: info
                .workflow_run_id
                .clone()
                .ok_or_else(|| terminal(F::AuthorityMissing))?,
        };
        let observed = temporal_owner_history::attest_owner_invocation_with_producers(
            &self.client,
            &self.namespace,
            invocation,
            &execution,
            &self.routes,
            &[],
        )
        .await
        .map_err(|_| terminal(F::AuthorityMissing))?;
        let prepared = prepare_publishing_effect_invocation(invocation).map_err(terminal)?;
        let sources = publishing_start_source_bytes(invocation).map_err(terminal)?;
        let run = Uuid::parse_str(&checked.scope.run_id).map_err(|_| terminal(F::InvalidInput))?;
        let mut tx = self.authority_pool.begin().await.map_err(sql_error)?;
        let (Json(authority), permit, stored, digest): (
            Json<PublishingStartAuthorityV1>,
            Option<Uuid>,
            Option<Vec<u8>>,
            Option<String>,
        ) = sqlx::query_as(
            "SELECT * FROM pipeline.begin_publishing_owner_v1($1,$2,$3,$4,$5,$6,$7)",
        )
        .bind(run)
        .bind(&invocation.parent.run_id)
        .bind(&execution.run_id)
        .bind(&checked.execution_key)
        .bind(observed.parent_start_bytes())
        .bind(checked.operation.id.as_str())
        .bind(Json(sources))
        .fetch_one(&mut *tx)
        .await
        .map_err(sql_error)?;
        authority.verify(invocation).map_err(terminal)?;
        tx.commit().await.map_err(sql_error)?;
        let permit = match (permit, stored, digest) {
            (Some(permit), None, None) if !permit.is_nil() => permit,
            (None, Some(bytes), Some(expected)) => {
                let actual = self.digest(&bytes).await?;
                if actual != expected {
                    return Err(terminal(F::ContentMismatch));
                }
                let result: OwnerResultV1 =
                    serde_json::from_slice(&bytes).map_err(|_| terminal(F::ContentMismatch))?;
                result
                    .verify_integrity(checked, &self.routes)
                    .map_err(|_| terminal(F::IdentityMismatch))?;
                return Ok(result);
            }
            // Ambiguous effect attempt: never silently issue another upload.
            _ => return Err(terminal(F::DeliveryUnavailable)),
        };
        let output = if self.task_queue == ADMISSION_QUEUE {
            let mut effect_tx = self.runtime_pool.begin().await.map_err(sql_error)?;
            let output = execute_native_publishing_admission_in_tx(
                &mut effect_tx,
                &authority.tenant_id,
                &authority.context_key,
                &self.origin,
                &self.root,
                prepared,
            )
            .await
            .map_err(terminal)?;
            // Reject invalid or oversized result before committing PostgreSQL.
            output.encode(&checked.operation).map_err(terminal)?;
            effect_tx.commit().await.map_err(sql_error)?;
            output
        } else {
            execute_native_publication_runtime(
                &self.runtime_pool,
                &authority.tenant_id,
                &authority.context_key,
                &self.origin,
                &self.root,
                run,
                prepared,
                &CloudflareStaticDelivery,
            )
            .await
            .map_err(terminal)?
        };
        let (port, payload) = output.encode(&checked.operation).map_err(terminal)?;
        let schema = operation
            .outputs
            .get(&port)
            .ok_or_else(|| terminal(F::IdentityMismatch))?
            .clone();
        let receipt_bytes = serde_json::to_vec(&(
            "publishing.owner.v1",
            &checked.execution_key,
            &checked.plan_hash,
            owner_content_hash(&payload),
        ))
        .map_err(|_| terminal(F::ContentMismatch))?;
        let result = OwnerResultV1 {
            dispatch_execution_key: checked.execution_key.clone(),
            outputs: BTreeMap::from([(
                port,
                AdmittedArtifactV1 {
                    schema,
                    scope: checked.scope.clone(),
                    provenance: format!("publishing.owner.v1:{}", checked.execution_key),
                    payload,
                },
            )]),
            receipt_bytes,
        };
        enforce_json_budget(&result, DAG_MAX_RESULT_BYTES, "Publishing owner result")
            .map_err(|_| terminal(F::InputTooLarge))?;
        result
            .verify_integrity(checked, &self.routes)
            .map_err(|_| terminal(F::IdentityMismatch))?;
        let bytes = serde_json::to_vec(&result).map_err(|_| terminal(F::ContentMismatch))?;
        let expected = self.digest(&bytes).await?;
        let mut confirmation = self.authority_pool.begin().await.map_err(sql_error)?;
        let actual: String =
            sqlx::query_scalar("SELECT pipeline.confirm_publishing_owner_v1($1,$2,$3,$4)")
                .bind(run)
                .bind(&checked.execution_key)
                .bind(permit)
                .bind(bytes)
                .fetch_one(&mut *confirmation)
                .await
                .map_err(sql_error)?;
        if actual != expected {
            return Err(terminal(F::ContentMismatch));
        }
        confirmation.commit().await.map_err(sql_error)?;
        Ok(result)
    }

    async fn digest(&self, bytes: &[u8]) -> Result<String, ActivityError> {
        sqlx::query_scalar("SELECT encode(public.digest($1::bytea,'sha256'),'hex')")
            .bind(bytes)
            .fetch_one(&self.authority_pool)
            .await
            .map_err(sql_error)
    }
}

#[activities]
impl PublishingActivities {
    #[activity(name = "execute_publishing_owner_v1")]
    async fn execute_publishing_owner_v1(
        self: Arc<Self>,
        ctx: ActivityContext,
        invocation: OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        self.execute(&ctx, &invocation).await
    }
}

#[workflow]
struct AlegriaOwnerValidateV1Workflow {
    request: OwnerValidationRequestV1,
}

#[workflow_methods]
impl AlegriaOwnerValidateV1Workflow {
    #[init]
    fn new(_ctx: &WorkflowContextView, request: OwnerValidationRequestV1) -> Self {
        Self { request }
    }

    #[run]
    async fn run(ctx: &mut WorkflowContext<Self>) -> WorkflowResult<OwnerValidationResultV1> {
        validate_publishing_effect_request(&ctx.state(|s| s.request.clone()))
            .map_err(workflow_error)
    }
}

#[workflow]
struct AlegriaOwnerOperationV1Workflow {
    invocation: OwnerInvocationV1,
}

#[workflow_methods]
impl AlegriaOwnerOperationV1Workflow {
    #[init]
    fn new(_ctx: &WorkflowContextView, invocation: OwnerInvocationV1) -> Self {
        Self { invocation }
    }

    #[run]
    async fn run(ctx: &mut WorkflowContext<Self>) -> WorkflowResult<OwnerResultV1> {
        let invocation = ctx.state(|s| s.invocation.clone());
        prepare_publishing_effect_invocation(&invocation).map_err(workflow_error)?;
        let mut options = ActivityOptions::schedule_to_close_timeout(Duration::from_secs(600));
        options.retry_policy = Some(
            temporalio_common::RetryPolicy::builder()
                .maximum_attempts(3)
                .build(),
        );
        Ok(ctx
            .execute_activity(
                PublishingActivities::execute_publishing_owner_v1,
                invocation,
                options,
            )
            .await?)
    }
}

fn parse_queue(value: &str) -> Result<&'static str> {
    match value {
        "publication_runtime" => Ok(PUBLICATION_QUEUE),
        "postgres_store" => Ok(ADMISSION_QUEUE),
        _ => anyhow::bail!("unknown Publishing owner"),
    }
}

async fn run_worker(task_queue: &'static str) -> Result<()> {
    ensure!(
        std::env::var("ALEGRIA_ENABLE_PUBLISHING_OWNER_V1").as_deref() == Ok("true"),
        "explicit Publishing owner opt-in required"
    );
    let build = std::env::var("WORKER_BUILD_ID")?;
    let path = PathBuf::from(
        std::env::var_os("TEMPORAL_OPERATION_DAG_CATALOG_PATH")
            .context("installed catalog required")?,
    );
    let bundle = trusted_owner_catalog::load_trusted_owner_bundle(&path)?;
    let schemas = publishing_effect_owner_schemas()?;
    for contract in publishing_effect_contracts()
        .into_iter()
        .filter(|c| queue(c) == task_queue)
    {
        ensure!(
            bundle.routes.catalog().contract(&contract.reference) == Some(&contract)
                && bundle.routes.trusted_snapshot_for([&contract.reference])?
                    == vec![route(&contract, &build)?],
            "installed Publishing route mismatch"
        );
        bundle.verify_caller_schema(&contract.reference, &schemas[&contract.reference])?;
    }
    let root = PathBuf::from(
        std::env::var_os("SEO_STATIC_RELEASE_ROOT").context("release root required")?,
    );
    let root_meta = std::fs::symlink_metadata(&root)?;
    ensure!(
        root.is_absolute() && root_meta.is_dir() && !root_meta.file_type().is_symlink(),
        "invalid immutable release root"
    );
    let origin = std::env::var("SEO_STATIC_BASE_URL")?;
    let dsn_file = std::env::var_os("PUBLISHING_AUTHORITY_DATABASE_URL_FILE")
        .context("independent authority DSN file required")?;
    let dsn = std::fs::read_to_string(dsn_file).context("read Publishing authority DSN")?;
    let authority_pool = PgPool::connect(dsn.trim_end_matches(['\r', '\n']))
        .await
        .map_err(|_| anyhow::anyhow!("Publishing authority database unavailable"))?;
    let rights: bool = sqlx::query_scalar(
        "SELECT pipeline.one_step_is_separate_login_v1()
          AND has_function_privilege(current_user,'pipeline.begin_publishing_owner_v1(uuid,text,text,text,bytea,text,jsonb)','EXECUTE')
          AND has_function_privilege(current_user,'pipeline.confirm_publishing_owner_v1(uuid,text,uuid,bytea)','EXECUTE')
          AND NOT has_any_column_privilege(current_user,'pipeline.publishing_owner_attempts_v1','SELECT')
          AND NOT has_any_column_privilege(current_user,'pipeline.publishing_owner_results_v1','SELECT')
          AND NOT has_any_column_privilege(current_user,'pipeline.cms_review_receipts_v1','SELECT')",
    ).fetch_one(&authority_pool).await?;
    ensure!(
        rights,
        "restricted Publishing authority role not provisioned"
    );
    let runtime_pool = PgPool::connect(&std::env::var("DATABASE_URL")?)
        .await
        .map_err(|_| anyhow::anyhow!("Publishing runtime database unavailable"))?;
    let authority_login: String = sqlx::query_scalar("SELECT session_user::text")
        .fetch_one(&authority_pool)
        .await?;
    let runtime_login: String = sqlx::query_scalar("SELECT session_user::text")
        .fetch_one(&runtime_pool)
        .await?;
    ensure!(
        authority_login != runtime_login,
        "Publishing authority must be separate from trusted runtime"
    );
    let endpoint = std::env::var("TEMPORAL_URL")?;
    let namespace = std::env::var("TEMPORAL_NAMESPACE")?;
    let runtime = Runtime::from_current_tokio(
        RuntimeOptions::builder()
            .build()
            .map_err(|e| anyhow::anyhow!("{e}"))?,
    )?;
    let client = temporal_gateway::connect_client(
        &endpoint,
        format!("alegria-publishing-owner:{}", std::process::id()),
        &namespace,
    )
    .await?;
    let mut options = WorkerOptions::new(task_queue)
        .register_activities(PublishingActivities {
            authority_pool,
            runtime_pool,
            client: client.clone(),
            namespace,
            routes: bundle.routes,
            task_queue,
            root,
            origin,
        })
        .build();
    options.register_workflow::<AlegriaOwnerValidateV1Workflow>()?;
    options.register_workflow::<AlegriaOwnerOperationV1Workflow>()?;
    Worker::new(&runtime, client, options)
        .map_err(|e| anyhow::anyhow!("{e}"))?
        .run()
        .await?;
    Ok(())
}

pub(super) async fn command(mut args: impl Iterator<Item = std::ffi::OsString>) -> Result<()> {
    let argument = args.next().context("Publishing owner command required")?;
    if argument == "--export-trusted-catalog-v3" {
        ensure!(args.next().is_none(), "unexpected catalog argument");
        println!("{}", export_catalog(&std::env::var("WORKER_BUILD_ID")?)?);
        return Ok(());
    }
    if argument == "--replay-history" {
        let owner = args.next().context("owner required")?;
        let queue = parse_queue(owner.to_str().context("invalid owner")?)?;
        let path = args.next().context("History required")?;
        ensure!(args.next().is_none(), "unexpected replay argument");
        let history = WorkflowHistory::from_json(&std::fs::read(path)?)
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        let mut options = WorkflowReplayerOptions::new()
            .namespace("default".to_owned())
            .task_queue(queue.to_owned())
            .build();
        options.register_workflow::<AlegriaOwnerValidateV1Workflow>()?;
        options.register_workflow::<AlegriaOwnerOperationV1Workflow>()?;
        WorkflowReplayer::new(options)
            .map_err(|e| anyhow::anyhow!("{e}"))?
            .replay_workflow(history)
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        println!("CI_TEMPORAL_PUBLISHING_OWNER_REPLAY=PASS");
        return Ok(());
    }
    ensure!(args.next().is_none(), "unexpected worker argument");
    run_worker(parse_queue(argument.to_str().context("invalid owner")?)?).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn six_exact_routes_keep_the_two_owner_queues_separate() {
        let build = "a".repeat(40);
        let document = export_catalog(&build).unwrap();
        let contracts = publishing_effect_contracts();
        assert_eq!(
            contracts
                .iter()
                .filter(|c| queue(c) == ADMISSION_QUEUE)
                .count(),
            1
        );
        assert_eq!(
            contracts
                .iter()
                .filter(|c| queue(c) == PUBLICATION_QUEUE)
                .count(),
            5
        );
        for contract in contracts {
            assert!(document.contains(contract.reference.id.as_str()));
            assert_eq!(
                route(&contract, &build).unwrap().task_queue,
                queue(&contract)
            );
            assert!(route(&contract, "dev").is_err());
        }
    }
}
