//! Independent native Google owner. Exact server History, installed Start
//! policy, scoped resource authority and committed one-use SQL permit precede
//! every external request. No legacy direct connectivity command.
use std::{collections::BTreeMap, path::Path, sync::Arc, time::Duration};

use anyhow::{ensure, Context, Result};
use google_contracts::response::GoogleResult;
use google_contracts::wire::{CredentialClass, GoogleCommand};
use google_contracts::{
    candidate_contracts, candidate_schemas, CruxTargetV1, GoogleFailureV1 as Failure,
    ProviderSourceV1, SearchPropertyV1,
};
use gsc_sync::admission::{prepare_invocation, validate_preflight};
use gsc_sync::transport::{OwnerCredential, PreparedGoogleRequest};
use operation_protocol::{
    enforce_json_budget, owner_content_hash, AdmittedArtifactV1, OperationContract,
    OwnerInvocationV1, OwnerResultV1, OwnerValidationRequestV1, OwnerValidationResultV1,
    PinnedOwnerRouteV1, PortId, TemporalExecutionIdentityV4, TrustedRouteCatalog,
    DAG_MAX_RESULT_BYTES, OWNER_OPERATION_CHILD_TYPE_V1,
};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use temporalio_client::{Client, ClientOptions, Connection, ConnectionOptions, WorkflowHistory};
use temporalio_macros::{activities, workflow, workflow_methods};
use temporalio_sdk::activities::{ActivityContext, ActivityError};
use temporalio_sdk::runtime::RuntimeOptions;
use temporalio_sdk::workflow_replayer::{WorkflowReplayer, WorkflowReplayerOptions};
use temporalio_sdk::{
    ActivityOptions, ApplicationFailure, Runtime, Worker, WorkerOptions, WorkflowContext,
    WorkflowContextView, WorkflowResult, WorkflowTermination,
};
use url::Url;
use uuid::Uuid;

const QUEUE: &str = "alegria-google-owner-v1";

fn route(contract: &OperationContract, build: &str) -> Result<PinnedOwnerRouteV1> {
    ensure!(
        build.len() == 40
            && build.bytes().all(|b| b.is_ascii_hexdigit())
            && build.bytes().any(|b| b != b'0'),
        "immutable Google owner build SHA required"
    );
    Ok(PinnedOwnerRouteV1 {
        operation: contract.reference.clone(),
        owner: contract.owner.clone(),
        contract_hash: contract.fingerprint()?,
        workflow_type: OWNER_OPERATION_CHILD_TYPE_V1.into(),
        task_queue: QUEUE.into(),
        build_id: build.into(),
    })
}

fn export_catalog(build: &str) -> Result<String> {
    let schemas = candidate_schemas()?;
    let entries = candidate_contracts()
        .into_iter()
        .map(|contract| -> Result<_> {
            let route = route(&contract, build)?;
            let schema = schemas
                .iter()
                .find(|schema| schema.schema.operation == contract.reference)
                .context("Google schema missing")?;
            Ok(serde_json::json!({
                "contract": contract,
                "route": route,
                "parameter_schema": {"type": "object", "additionalProperties": false},
                "owner_schema": schema,
                "native_effect_admission": "local_policy_v1",
            }))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(serde_json::to_string(&serde_json::json!({
        "schema_revision": 3,
        "entries": entries,
    }))?)
}

fn terminal(failure: Failure) -> ActivityError {
    ActivityError::application(ApplicationFailure::non_retryable(std::io::Error::other(
        failure.to_string(),
    )))
}

fn sql_error(error: sqlx::Error) -> ActivityError {
    let code = error.as_database_error().and_then(|error| error.code());
    if code.as_deref() == Some("P0002") {
        // Only independently confirmed Start may be pending. Re-entering
        // the Activity is safe because the durable send fence is permanent.
        return ActivityError::application(ApplicationFailure::new(std::io::Error::other(
            "google.start_confirmation_pending",
        )));
    }
    terminal(if code.as_deref() == Some("AV001") {
        Failure::AdmissionDenied
    } else {
        Failure::LedgerUnavailable
    })
}

fn workflow_error(error: Failure) -> WorkflowTermination {
    WorkflowTermination::failed_application(ApplicationFailure::non_retryable(
        std::io::Error::other(error.to_string()),
    ))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
enum Resource {
    SearchProperty(SearchPropertyV1),
    Crux(CruxTargetV1),
    Scalar(String),
}

impl Resource {
    fn from_command(command: &GoogleCommand) -> Self {
        match command {
            GoogleCommand::SearchPerformance(value) => Self::SearchProperty(value.property.clone()),
            GoogleCommand::InspectUrl(value) => Self::SearchProperty(value.property.clone()),
            GoogleCommand::ListSitemaps(value) => Self::SearchProperty(value.property.clone()),
            GoogleCommand::SubmitSitemap(value) => Self::SearchProperty(value.property.clone()),
            GoogleCommand::AnalyticsReport(value) => Self::Scalar(value.property_id.clone()),
            GoogleCommand::PageSpeed(value) => Self::Scalar(value.url.clone()),
            GoogleCommand::Crux(value) => Self::Crux(value.target.clone()),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Authority {
    tenant_id: String,
    context_key: String,
    run_id: String,
    parent_run_id: String,
    operation_id: String,
    instance: String,
    input_sha256: String,
    policy_id: Uuid,
    resource: Resource,
    max_response_bytes: u32,
    timeout_seconds: u64,
}

impl Authority {
    fn verify(
        &self,
        invocation: &OwnerInvocationV1,
        source_sha256: &str,
        command: &GoogleCommand,
    ) -> Result<(), Failure> {
        let checked = &invocation.checked_dispatch;
        if self.tenant_id != checked.scope.tenant_id
            || self.run_id != checked.scope.run_id
            || self.parent_run_id != invocation.parent.run_id
            || self.operation_id != checked.operation.id.as_str()
            || self.context_key.is_empty()
            || self.policy_id.is_nil()
            || self.resource != Resource::from_command(command)
            || self.instance != checked.instance.as_str()
            || self.input_sha256 != source_sha256
            || invocation.command_bytes != b"{}"
            || !(1..=4_194_304).contains(&self.max_response_bytes)
            || !(1..=180).contains(&self.timeout_seconds)
        {
            return Err(Failure::AdmissionDenied);
        }
        Ok(())
    }
}

#[derive(sqlx::FromRow)]
struct BeginResult {
    send_permit: Option<Uuid>,
    result_bytes: Option<Vec<u8>>,
    result_sha256: Option<String>,
}

enum SendDecision {
    First(Uuid),
    Confirmed(Vec<u8>, String),
    Uncertain,
}

impl BeginResult {
    fn decide(self) -> Result<SendDecision, Failure> {
        match (self.send_permit, self.result_bytes, self.result_sha256) {
            (Some(permit), None, None) if !permit.is_nil() => Ok(SendDecision::First(permit)),
            (None, Some(bytes), Some(sha)) => Ok(SendDecision::Confirmed(bytes, sha)),
            (None, None, None) => Ok(SendDecision::Uncertain),
            _ => Err(Failure::LedgerUnavailable),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    policy_id: Uuid,
    dispatch_execution_key: String,
    input_hash: String,
    response_hash: String,
    output_hash: String,
    source: ProviderSourceV1,
}

fn credential_name(class: CredentialClass) -> &'static str {
    match class {
        CredentialClass::SearchConsoleRead => "GSC_ACCESS_TOKEN",
        CredentialClass::SearchConsoleWrite => "GSC_WRITE_ACCESS_TOKEN",
        CredentialClass::AnalyticsRead => "GA4_ACCESS_TOKEN",
        CredentialClass::PageSpeedKey => "PAGESPEED_API_KEY",
        CredentialClass::CruxKey => "CRUX_API_KEY",
    }
}

fn credential(class: CredentialClass, value: &str) -> OwnerCredential<'_> {
    match class {
        CredentialClass::SearchConsoleRead => OwnerCredential::SearchConsoleRead(value),
        CredentialClass::SearchConsoleWrite => OwnerCredential::SearchConsoleWrite(value),
        CredentialClass::AnalyticsRead => OwnerCredential::AnalyticsRead(value),
        CredentialClass::PageSpeedKey => OwnerCredential::PageSpeedKey(value),
        CredentialClass::CruxKey => OwnerCredential::CruxKey(value),
    }
}

struct GoogleActivities {
    pool: PgPool,
    client: Client,
    namespace: String,
    routes: TrustedRouteCatalog,
}

impl GoogleActivities {
    async fn result_sha(&self, bytes: &[u8]) -> Result<String, ActivityError> {
        sqlx::query_scalar("SELECT encode(public.digest($1::bytea,'sha256'),'hex')")
            .bind(bytes)
            .fetch_one(&self.pool)
            .await
            .map_err(|_| terminal(Failure::LedgerUnavailable))
    }

    fn verify_result(
        &self,
        invocation: &OwnerInvocationV1,
        authority: &Authority,
        source: &[u8],
        result: &OwnerResultV1,
    ) -> Result<(), ActivityError> {
        let receipt: Receipt = serde_json::from_slice(&result.receipt_bytes)
            .map_err(|_| terminal(Failure::InvalidResponse))?;
        let payload = result
            .outputs
            .get(&PortId::from("output"))
            .ok_or_else(|| terminal(Failure::InvalidResponse))?;
        let observation = GoogleResult::decode_observation(
            &invocation.checked_dispatch.operation,
            source,
            &payload.payload,
        )
        .map_err(terminal)?;
        let evidence = observation.evidence();
        if receipt.policy_id != authority.policy_id
            || receipt.dispatch_execution_key != invocation.checked_dispatch.execution_key
            || receipt.response_hash != evidence.response_hash
            || receipt.input_hash != evidence.input_hash
            || receipt.source != evidence.source
            || receipt.input_hash != owner_content_hash(source)
            || receipt.output_hash != owner_content_hash(&payload.payload)
            || receipt.source != ProviderSourceV1::GoogleResponse
        {
            return Err(terminal(Failure::InvalidResponse));
        }
        result
            .verify_integrity(&invocation.checked_dispatch, &self.routes)
            .map_err(|_| terminal(Failure::InvalidResponse))?;
        enforce_json_budget(result, DAG_MAX_RESULT_BYTES, "Google owner result")
            .map_err(|_| terminal(Failure::ResponseTooLarge))?;
        Ok(())
    }

    async fn execute(
        &self,
        ctx: &ActivityContext,
        invocation: &OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        let info = ctx.info();
        if info.workflow_type.as_deref() != Some(OWNER_OPERATION_CHILD_TYPE_V1)
            || info.task_queue != QUEUE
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
        let (source, command) = prepare_invocation(invocation).map_err(terminal)?;
        let checked = &invocation.checked_dispatch;
        let run =
            Uuid::parse_str(&checked.scope.run_id).map_err(|_| terminal(Failure::InvalidInput))?;
        let operation = checked.operation.id.as_str();
        let authority_json: String = sqlx::query_scalar(
            "SELECT pipeline.read_google_owner_authority_v2($1,$2,$3,$4,$5,$6)::text",
        )
        .bind(run)
        .bind(&invocation.parent.run_id)
        .bind(proof.parent_start_bytes())
        .bind(operation)
        .bind(source)
        .bind(checked.instance.as_str())
        .fetch_one(&self.pool)
        .await
        .map_err(sql_error)?;
        let authority: Authority = serde_json::from_str(&authority_json)
            .map_err(|_| terminal(Failure::AdmissionDenied))?;
        let source_sha256 = self.result_sha(source).await?;
        authority
            .verify(invocation, &source_sha256, &command)
            .map_err(terminal)?;
        let class = command.prepare().map_err(terminal)?.credential_class();
        let secret = std::env::var(credential_name(class))
            .map_err(|_| terminal(Failure::CredentialUnavailable))?;
        let transport = PreparedGoogleRequest::prepare(
            &checked.operation,
            source.to_vec(),
            credential(class, &secret),
            authority.max_response_bytes as usize,
            Duration::from_secs(authority.timeout_seconds),
        )
        .map_err(terminal)?;
        drop(secret);

        // A returned permit is not evidence that the transaction committed.
        // Never send until an explicit successful commit.
        let mut transaction = self.pool.begin().await.map_err(sql_error)?;
        let begin: BeginResult = sqlx::query_as(
            "SELECT * FROM pipeline.begin_google_owner_v2($1,$2,$3,$4,$5,$6,$7,$8::jsonb,$9)",
        )
        .bind(run)
        .bind(&invocation.parent.run_id)
        .bind(&execution.run_id)
        .bind(&checked.execution_key)
        .bind(proof.parent_start_bytes())
        .bind(operation)
        .bind(source)
        .bind(&authority_json)
        .bind(checked.instance.as_str())
        .fetch_one(&mut *transaction)
        .await
        .map_err(sql_error)?;
        transaction
            .commit()
            .await
            .map_err(|_| terminal(Failure::OutcomeUnknown))?;
        match begin.decide().map_err(terminal)? {
            SendDecision::Uncertain => Err(terminal(Failure::OutcomeUnknown)),
            SendDecision::Confirmed(bytes, sha) => {
                if self.result_sha(&bytes).await? != sha {
                    return Err(terminal(Failure::InvalidResponse));
                }
                let result = serde_json::from_slice(&bytes)
                    .map_err(|_| terminal(Failure::InvalidResponse))?;
                self.verify_result(invocation, &authority, source, &result)?;
                Ok(result)
            }
            SendDecision::First(permit) => {
                let observation = transport.execute_after_claim().await.map_err(terminal)?;
                let evidence = observation.evidence();
                let payload = observation.encode().map_err(terminal)?;
                let receipt = Receipt {
                    policy_id: authority.policy_id,
                    dispatch_execution_key: checked.execution_key.clone(),
                    input_hash: evidence.input_hash.clone(),
                    response_hash: evidence.response_hash.clone(),
                    output_hash: owner_content_hash(&payload),
                    source: evidence.source,
                };
                let port = PortId::from("output");
                let result = OwnerResultV1 {
                    dispatch_execution_key: checked.execution_key.clone(),
                    outputs: BTreeMap::from([(
                        port.clone(),
                        AdmittedArtifactV1 {
                            schema: command.contract().outputs[&port].clone(),
                            scope: checked.scope.clone(),
                            provenance: format!("google.owner:{}", authority.policy_id),
                            payload,
                        },
                    )]),
                    receipt_bytes: serde_json::to_vec(&receipt)
                        .map_err(|_| terminal(Failure::OutcomeUnknown))?,
                };
                self.verify_result(invocation, &authority, source, &result)?;
                let bytes =
                    serde_json::to_vec(&result).map_err(|_| terminal(Failure::OutcomeUnknown))?;
                let expected_sha = self.result_sha(&bytes).await?;
                let mut confirmation = self.pool.begin().await.map_err(sql_error)?;
                let stored: String =
                    sqlx::query_scalar("SELECT pipeline.confirm_google_owner_v2($1,$2,$3,$4,$5)")
                        .bind(run)
                        .bind(&checked.execution_key)
                        .bind(permit)
                        .bind(&bytes)
                        .bind(checked.instance.as_str())
                        .fetch_one(&mut *confirmation)
                        .await
                        .map_err(|_| terminal(Failure::OutcomeUnknown))?;
                if stored != expected_sha {
                    return Err(terminal(Failure::OutcomeUnknown));
                }
                confirmation
                    .commit()
                    .await
                    .map_err(|_| terminal(Failure::OutcomeUnknown))?;
                Ok(result)
            }
        }
    }
}

#[activities]
impl GoogleActivities {
    #[activity(name = "execute_google_owner_v1")]
    async fn execute_google_owner_v1(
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
        validate_preflight(&ctx.state(|state| state.request.clone())).map_err(workflow_error)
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
        let invocation = ctx.state(|state| state.invocation.clone());
        prepare_invocation(&invocation).map_err(workflow_error)?;
        let mut options = ActivityOptions::schedule_to_close_timeout(Duration::from_secs(300));
        options.retry_policy = Some(
            temporalio_common::RetryPolicy::builder()
                .maximum_attempts(3)
                .build(),
        );
        Ok(ctx
            .execute_activity(
                GoogleActivities::execute_google_owner_v1,
                invocation,
                options,
            )
            .await?)
    }
}

async fn run_worker() -> Result<()> {
    ensure!(
        std::env::var("ALEGRIA_ENABLE_GOOGLE_OWNER_V1").as_deref() == Ok("true"),
        "explicit Google owner opt-in required"
    );
    let build = std::env::var("WORKER_BUILD_ID")?;
    let catalog = std::env::var_os("TEMPORAL_OPERATION_DAG_CATALOG_PATH")
        .context("installed catalog required")?;
    let bundle = trusted_owner_catalog::load_trusted_owner_bundle(Path::new(&catalog))?;
    let schemas = candidate_schemas()?;
    for contract in candidate_contracts() {
        ensure!(
            bundle.routes.catalog().contract(&contract.reference) == Some(&contract)
                && bundle.routes.trusted_snapshot_for([&contract.reference])?
                    == vec![route(&contract, &build)?]
                && bundle.native_start_mode(&contract.reference)
                    == Some(trusted_owner_catalog::NativeStartModeV1::InstalledPolicy),
            "installed Google owner route mismatch"
        );
        let schema = schemas
            .iter()
            .find(|schema| schema.schema.operation == contract.reference)
            .context("Google schema missing")?;
        bundle.verify_caller_schema(&contract.reference, schema)?;
    }
    let dsn = std::env::var("GOOGLE_OWNER_DATABASE_URL")
        .context("independent Google owner DSN required")?;
    let pool = PgPool::connect(&dsn)
        .await
        .map_err(|_| anyhow::anyhow!("Google owner database unavailable"))?;
    let rights: bool = sqlx::query_scalar(
        "SELECT current_user=session_user AND EXISTS(
          SELECT 1 FROM pg_roles r WHERE r.rolname=session_user AND r.rolcanlogin AND NOT r.rolinherit
          AND NOT r.rolsuper AND NOT r.rolbypassrls AND NOT r.rolcreaterole AND NOT r.rolcreatedb
          AND NOT r.rolreplication AND NOT EXISTS(SELECT 1 FROM pg_auth_members m WHERE m.member=r.oid))
         AND has_function_privilege(current_user,'pipeline.read_google_owner_authority_v2(uuid,text,bytea,text,bytea,text)','EXECUTE')
         AND has_function_privilege(current_user,'pipeline.begin_google_owner_v2(uuid,text,text,text,bytea,text,bytea,jsonb,text)','EXECUTE')
         AND has_function_privilege(current_user,'pipeline.confirm_google_owner_v2(uuid,text,uuid,bytea,text)','EXECUTE')
         AND NOT has_any_column_privilege(current_user,'pipeline.google_owner_policies_v1','INSERT')
         AND NOT has_any_column_privilege(current_user,'pipeline.google_owner_attempts_v1','SELECT')
         AND NOT has_any_column_privilege(current_user,'pipeline.google_owner_results_v1','SELECT')",
    )
    .fetch_one(&pool)
    .await
    .map_err(|_| anyhow::anyhow!("Google owner privileges unavailable"))?;
    ensure!(rights, "independent Google owner role not provisioned");
    let endpoint = std::env::var("TEMPORAL_URL")?;
    let namespace = std::env::var("TEMPORAL_NAMESPACE")?;
    let runtime = Runtime::from_current_tokio(
        RuntimeOptions::builder()
            .build()
            .map_err(|error| anyhow::anyhow!("{error}"))?,
    )?;
    let connection = Connection::connect(
        ConnectionOptions::new(Url::parse(&endpoint)?)
            .identity(format!("alegria-google-owner:{}", std::process::id()))
            .build(),
    )
    .await?;
    let client = Client::new(connection, ClientOptions::new(&namespace).build())
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    let mut options = WorkerOptions::new(QUEUE)
        .register_activities(GoogleActivities {
            pool,
            client: client.clone(),
            namespace,
            routes: bundle.routes,
        })
        .build();
    options.register_workflow::<AlegriaOwnerValidateV1Workflow>()?;
    options.register_workflow::<AlegriaOwnerOperationV1Workflow>()?;
    Worker::new(&runtime, client, options)
        .map_err(|error| anyhow::anyhow!("{error}"))?
        .run()
        .await?;
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    if let Some(argument) = args.next() {
        if argument == "--export-trusted-catalog-v3" {
            ensure!(args.next().is_none(), "unexpected catalog export argument");
            println!("{}", export_catalog(&std::env::var("WORKER_BUILD_ID")?)?);
            return Ok(());
        }
        ensure!(
            argument == "--replay-history",
            "unknown Google owner command"
        );
        let path = args.next().context("missing History file")?;
        ensure!(args.next().is_none(), "unexpected replay argument");
        let history = WorkflowHistory::from_json(&std::fs::read(path)?)
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        let mut options = WorkflowReplayerOptions::new()
            .namespace("default".to_owned())
            .task_queue(QUEUE.to_owned())
            .build();
        options.register_workflow::<AlegriaOwnerValidateV1Workflow>()?;
        options.register_workflow::<AlegriaOwnerOperationV1Workflow>()?;
        WorkflowReplayer::new(options)
            .map_err(|error| anyhow::anyhow!("{error}"))?
            .replay_workflow(history)
            .await
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        println!("CI_TEMPORAL_GOOGLE_OWNER_REPLAY=PASS");
        return Ok(());
    }
    run_worker().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_second_send_permit() {
        assert!(matches!(
            BeginResult {
                send_permit: None,
                result_bytes: None,
                result_sha256: None,
            }
            .decide()
            .unwrap(),
            SendDecision::Uncertain
        ));
        assert!(BeginResult {
            send_permit: Some(Uuid::new_v4()),
            result_bytes: Some(vec![1]),
            result_sha256: Some("hash".into()),
        }
        .decide()
        .is_err());
    }

    #[test]
    fn catalog_has_exact_seven_routes() {
        let catalog = export_catalog(&"a".repeat(40)).unwrap();
        let json: serde_json::Value = serde_json::from_str(&catalog).unwrap();
        let entries = json["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 7);
        assert!(entries
            .iter()
            .all(|entry| entry["native_effect_admission"] == "local_policy_v1"));
        assert!(export_catalog("dev").is_err());
    }
}
