//! Independently executable native ED-02 provider owner. No sibling owner
//! RPC, legacy SEO runtime, fallback model or provider SDK. Actual server
//! History and the independently issued SQL admission precede every send.
use std::{collections::BTreeMap, path::Path, sync::Arc, time::Duration};

use anyhow::{ensure, Context, Result};
use editorial_core::editorial_effect_contracts::{EditorialProviderV1, GenerateEditorialDraft};
use editorial_core::generation::{
    OpenAiEditorialTariffV1, PreparedEditorialGeneration, PreparedOpenAiEditorialRequest,
    ValidatedOpenAiEditorialResult, OPENAI_EDITORIAL_CHAT_ENDPOINT,
};
use editorial_core::operation_owner_schema_json::{
    decode_editorial_generation_request, decode_suggestion, editorial_effect_owner_schemas,
    encode_editorial_generation_catalog, encode_editorial_generation_receipt, suggestion_body,
    suggestion_receipt, suggestion_result,
};
use editorial_core::suggestion::{AuthorizedDraftBrief, SuggestDraft};
use http_client::SingleJsonPost;
use operation_protocol::{
    enforce_json_budget, owner_content_hash, AdmittedArtifactV1, ArtifactBinding, Operation,
    OwnerInvocationV1, OwnerResultV1, OwnerValidationRequestV1, OwnerValidationResultV1,
    PinnedOwnerRouteV1, PortId, TemporalExecutionIdentityV4, TrustedRouteCatalog,
    DAG_MAX_RESULT_BYTES, OWNER_OPERATION_CHILD_TYPE_V1,
};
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

const QUEUE: &str = "alegria-editorial-provider-owner-v1";

fn route(build: &str) -> Result<PinnedOwnerRouteV1> {
    provider_route(build, GenerateEditorialDraft::contract())
}

fn provider_route(
    build: &str,
    contract: operation_protocol::OperationContract,
) -> Result<PinnedOwnerRouteV1> {
    ensure!(
        build.len() == 40
            && build.bytes().all(|b| b.is_ascii_hexdigit())
            && build.bytes().any(|b| b != b'0'),
        "immutable source SHA required"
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

fn diagnostic_error(code: &'static str) -> std::io::Error {
    use operation_protocol::owner_failure_diagnostic::OwnerFailureDiagnosticV1;

    std::io::Error::other(
        OwnerFailureDiagnosticV1 {
            code: code.into(),
            item_index: None,
        }
        .temporal_message(),
    )
}

fn terminal(code: &'static str) -> ActivityError {
    ActivityError::application(ApplicationFailure::non_retryable(diagnostic_error(code)))
}

fn workflow_error(_: anyhow::Error) -> WorkflowTermination {
    WorkflowTermination::failed_application(ApplicationFailure::non_retryable(diagnostic_error(
        "editorial.generation.invalid_request",
    )))
}

fn validate_preflight(request: &OwnerValidationRequestV1) -> Result<OwnerValidationResultV1> {
    request.validate_shape()?;
    let suggest = request.operation == SuggestDraft::contract().reference;
    let contract = if suggest {
        SuggestDraft::contract()
    } else {
        GenerateEditorialDraft::contract()
    };
    ensure!(
        request.operation == contract.reference
            && request.owner == contract.owner
            && request.contract_hash == contract.fingerprint()?
            && request.input_schemas == contract.inputs
            && request.command_bytes == b"{}"
            && request.produced_input_ports.is_empty()
            && request.external_inputs.len() == 1,
        "generation requires one exact external typed request"
    );
    let input = request
        .external_inputs
        .get(&PortId::from("input"))
        .context("generation request missing")?;
    if suggest {
        let brief = decode_suggestion(&input.payload, &request.scope.tenant_id)?;
        suggestion_body(&brief)?;
        return Ok(OwnerValidationResultV1::accepted(request)?);
    }
    let decoded = decode_editorial_generation_request(&input.payload, &request.scope)?;
    ensure!(
        decoded.provider == EditorialProviderV1::Openai,
        "provider not installed"
    );
    PreparedEditorialGeneration::prepare(decoded, &request.scope)?;
    Ok(OwnerValidationResultV1::accepted(request)?)
}

fn admitted_input<'a>(
    invocation: &'a OwnerInvocationV1,
    contract: &operation_protocol::OperationContract,
) -> Result<&'a [u8]> {
    let checked = &invocation.checked_dispatch;
    ensure!(
        checked.operation == contract.reference
            && checked.owner == contract.owner
            && checked.effects == contract.effects
            && checked.idempotency == contract.idempotency
            && invocation.command_bytes == b"{}"
            && invocation.bound_inputs.len() == 1,
        "provider invocation mismatch"
    );
    let port = PortId::from("input");
    let bound = invocation
        .bound_inputs
        .get(&port)
        .context("provider input missing")?;
    ensure!(
        matches!(&bound.source,ArtifactBinding::External{artifact} if artifact==&bound.artifact_id)
            && bound.produced_evidence.is_none()
            && bound.artifact.scope == checked.scope
            && bound.artifact.schema == contract.inputs[&port],
        "provider input not admitted"
    );
    Ok(&bound.artifact.payload)
}

fn prepare_invocation(
    invocation: &OwnerInvocationV1,
) -> Result<(&[u8], PreparedEditorialGeneration)> {
    let checked = &invocation.checked_dispatch;
    let source = admitted_input(invocation, &GenerateEditorialDraft::contract())?;
    let decoded = decode_editorial_generation_request(source, &checked.scope)?;
    ensure!(
        decoded.provider == EditorialProviderV1::Openai,
        "provider not installed"
    );
    Ok((
        source,
        PreparedEditorialGeneration::prepare(decoded, &checked.scope)?,
    ))
}

#[derive(sqlx::FromRow)]
struct Admission {
    grant_id: Uuid,
    source_hash: String,
    command_hash: String,
    prompt_hash: String,
    request_body: Vec<u8>,
    provider: String,
    model: String,
    max_input_tokens: i64,
    max_output_tokens: i32,
    input_rate: i64,
    output_rate: i64,
    fixed_charge: i64,
    max_cost: i64,
}

impl Admission {
    fn verify(
        &self,
        source: &[u8],
        command: &[u8],
        prepared: &PreparedEditorialGeneration,
    ) -> Result<PreparedOpenAiEditorialRequest> {
        ensure!(
            self.provider == "openai"
                && self.model == prepared.input().model
                && self.source_hash == owner_content_hash(source)
                && self.command_hash == owner_content_hash(command)
                && self.prompt_hash == prepared.prompt_hash()
                && self.fixed_charge == 0
                && u32::try_from(self.max_output_tokens)? == prepared.input().max_output_tokens,
            "independent admission differs from typed invocation"
        );
        let request = prepared.prepare_openai_chat(&OpenAiEditorialTariffV1 {
            model: self.model.clone(),
            max_context_tokens: u64::try_from(self.max_input_tokens)?,
            input_usd_micros_per_million_tokens: u64::try_from(self.input_rate)?,
            output_usd_micros_per_million_tokens: u64::try_from(self.output_rate)?,
        })?;
        ensure!(
            request.body() == self.request_body.as_slice()
                && request.maximum_cost() == u64::try_from(self.max_cost)?,
            "independent request bytes or tariff differ"
        );
        Ok(request)
    }
}

#[derive(sqlx::FromRow)]
struct BeginResult {
    state: String,
    send_permit: Option<Uuid>,
    result: Option<Vec<u8>>,
    result_hash: Option<String>,
}

enum SendDecision {
    First(Uuid),
    Confirmed(Vec<u8>, String),
    Uncertain,
}

impl BeginResult {
    fn decide(self) -> Result<SendDecision> {
        match (
            self.state.as_str(),
            self.send_permit,
            self.result,
            self.result_hash,
        ) {
            ("started", Some(permit), None, None) if !permit.is_nil() => {
                Ok(SendDecision::First(permit))
            }
            ("confirmed", None, Some(bytes), Some(hash)) => {
                Ok(SendDecision::Confirmed(bytes, hash))
            }
            ("uncertain", None, None, None) => Ok(SendDecision::Uncertain),
            _ => anyhow::bail!("invalid send decision"),
        }
    }
}

#[derive(sqlx::FromRow)]
struct StoredReceipt {
    provider_response: Vec<u8>,
    result_bytes: Vec<u8>,
    result_sha256: String,
    input_tokens: i64,
    output_tokens: i32,
    actual_cost: i64,
}

struct EditorialActivities {
    pool: PgPool,
    client: Client,
    namespace: String,
    routes: TrustedRouteCatalog,
    api_key: String,
}

fn read_error(error: sqlx::Error) -> ActivityError {
    let code = error.as_database_error().and_then(|e| e.code());
    if matches!(code.as_deref(), Some("P0002" | "40001" | "40P01"))
        || matches!(error, sqlx::Error::Io(_) | sqlx::Error::PoolTimedOut)
    {
        ActivityError::application(ApplicationFailure::new(diagnostic_error(
            "editorial.generation.admission_or_read_pending",
        )))
    } else {
        terminal("editorial.generation.admission_denied")
    }
}

impl EditorialActivities {
    async fn result_sha(&self, bytes: &[u8]) -> Result<String, ActivityError> {
        sqlx::query_scalar("SELECT encode(public.digest($1::bytea,'sha256'),'hex')")
            .bind(bytes)
            .fetch_one(&self.pool)
            .await
            .map_err(|_| terminal("editorial.generation.persistence_outcome_unknown"))
    }

    fn result(
        &self,
        invocation: &OwnerInvocationV1,
        admission: &Admission,
        validated: &ValidatedOpenAiEditorialResult,
        sha: &str,
    ) -> Result<OwnerResultV1, ActivityError> {
        let checked = &invocation.checked_dispatch;
        let port = PortId::from("output");
        let result = OwnerResultV1 {
            dispatch_execution_key: checked.execution_key.clone(),
            outputs: BTreeMap::from([(
                port.clone(),
                AdmittedArtifactV1 {
                    schema: GenerateEditorialDraft::contract().outputs[&port].clone(),
                    scope: checked.scope.clone(),
                    provenance: format!("editorial.provider.generate:{}", admission.grant_id),
                    payload: validated.draft_bytes.clone(),
                },
            )]),
            receipt_bytes: encode_editorial_generation_receipt(
                &admission.grant_id.to_string(),
                &checked.execution_key,
                &admission.model,
                sha,
                validated,
            )
            .map_err(|_| terminal("editorial.generation.invalid_receipt"))?,
        };
        enforce_json_budget(&result, DAG_MAX_RESULT_BYTES, "editorial generation result")
            .map_err(|_| terminal("editorial.generation.result_too_large"))?;
        result
            .verify_integrity(checked, &self.routes)
            .map_err(|_| terminal("editorial.generation.invalid_result"))?;
        Ok(result)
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
            return Err(terminal("editorial.generation.history_unverified"));
        }
        let execution = TemporalExecutionIdentityV4 {
            workflow_id: info
                .workflow_id
                .clone()
                .ok_or_else(|| terminal("editorial.generation.history_unverified"))?,
            run_id: info
                .workflow_run_id
                .clone()
                .ok_or_else(|| terminal("editorial.generation.history_unverified"))?,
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
        .map_err(|_| terminal("editorial.generation.history_unverified"))?;
        if invocation.checked_dispatch.operation == SuggestDraft::contract().reference {
            return self
                .suggest(invocation, proof.parent_start_bytes(), &execution.run_id)
                .await;
        }
        let (source, prepared) = prepare_invocation(invocation)
            .map_err(|_| terminal("editorial.generation.invalid_request"))?;
        let checked = &invocation.checked_dispatch;
        let run = Uuid::parse_str(&checked.scope.run_id)
            .map_err(|_| terminal("editorial.generation.invalid_scope"))?;
        let admission: Admission = sqlx::query_as(
            "SELECT * FROM pipeline.read_editorial_generation_admission_v1($1,$2,$3,$4)",
        )
        .bind(run)
        .bind(&invocation.parent.run_id)
        .bind(proof.parent_start_bytes())
        .bind(source)
        .fetch_one(&self.pool)
        .await
        .map_err(read_error)?;
        let request = admission
            .verify(source, &invocation.command_bytes, &prepared)
            .map_err(|_| terminal("editorial.generation.admission_mismatch"))?;
        // Build and validate HTTP configuration before claiming the one-use permit.
        let transport = SingleJsonPost::prepare_bearer(
            OPENAI_EDITORIAL_CHAT_ENDPOINT,
            &self.api_key,
            request.body().to_vec(),
            4_194_304,
            Duration::from_secs(90),
        )
        .map_err(|_| terminal("editorial.generation.transport_unavailable"))?;
        // Explicit transaction commit is the send fence. Merely receiving
        // the first returned row is not evidence that PostgreSQL committed.
        let mut preclaim = self.pool.begin().await.map_err(read_error)?;
        let begin: BeginResult = sqlx::query_as(
            "SELECT * FROM pipeline.begin_editorial_generation_v1($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",
        )
        .bind(admission.grant_id)
        .bind(&invocation.parent.run_id)
        .bind(&execution.run_id)
        .bind(&checked.execution_key)
        .bind(proof.parent_start_bytes())
        .bind(source)
        .bind(request.body())
        .bind(&admission.source_hash)
        .bind(&admission.command_hash)
        .bind(&admission.prompt_hash)
        .fetch_one(&mut *preclaim)
        .await
        .map_err(read_error)?;
        preclaim.commit().await.map_err(read_error)?;
        match begin
            .decide()
            .map_err(|_| terminal("editorial.generation.invalid_send_decision"))?
        {
            SendDecision::Uncertain => Err(terminal("editorial.generation.outcome_unknown")),
            SendDecision::Confirmed(bytes, sha) => {
                let saved: StoredReceipt = sqlx::query_as(
                    "SELECT * FROM pipeline.read_editorial_generation_receipt_v1($1,$2,$3,$4)",
                )
                .bind(admission.grant_id)
                .bind(&invocation.parent.run_id)
                .bind(&execution.run_id)
                .bind(&checked.execution_key)
                .fetch_one(&self.pool)
                .await
                .map_err(read_error)?;
                let validated = request
                    .validate_response(&prepared, &saved.provider_response)
                    .map_err(|_| terminal("editorial.generation.receipt_conflict"))?;
                if bytes != saved.result_bytes
                    || bytes != validated.draft_bytes
                    || sha != saved.result_sha256
                    || sha != self.result_sha(&bytes).await?
                    || i64::try_from(validated.usage.billable_input_tokens).ok()
                        != Some(saved.input_tokens)
                    || i32::try_from(validated.usage.billable_output_tokens).ok()
                        != Some(saved.output_tokens)
                    || i64::try_from(validated.actual_cost_usd_micros).ok()
                        != Some(saved.actual_cost)
                {
                    return Err(terminal("editorial.generation.receipt_conflict"));
                }
                self.result(invocation, &admission, &validated, &sha)
            }
            SendDecision::First(permit) => {
                // Consumed transport value, never reused. All failures from
                // this point leave a committed attempt: no automatic re-send.
                let raw = transport
                    .execute()
                    .await
                    .map_err(|_| terminal("editorial.generation.outcome_unknown"))?;
                let validated = request
                    .validate_response(&prepared, &raw)
                    .map_err(|_| terminal("editorial.generation.response_or_usage_invalid"))?;
                let sha = self.result_sha(&validated.draft_bytes).await?;
                let result = self.result(invocation, &admission, &validated, &sha)?;
                let mut confirmation = self.pool.begin().await.map_err(read_error)?;
                let stored: String = sqlx::query_scalar(
                    "SELECT pipeline.confirm_editorial_generation_v1($1,$2,$3,$4,$5,$6,$7,$8)",
                )
                .bind(admission.grant_id)
                .bind(permit)
                .bind(&checked.execution_key)
                .bind(&raw)
                .bind(&validated.draft_bytes)
                .bind(
                    i64::try_from(validated.usage.billable_input_tokens)
                        .map_err(|_| terminal("editorial.generation.usage_invalid"))?,
                )
                .bind(
                    i32::try_from(validated.usage.billable_output_tokens)
                        .map_err(|_| terminal("editorial.generation.usage_invalid"))?,
                )
                .bind(
                    i64::try_from(validated.actual_cost_usd_micros)
                        .map_err(|_| terminal("editorial.generation.usage_invalid"))?,
                )
                .fetch_one(&mut *confirmation)
                .await
                .map_err(read_error)?;
                if stored != sha {
                    return Err(terminal("editorial.generation.receipt_conflict"));
                }
                confirmation.commit().await.map_err(read_error)?;
                Ok(result)
            }
        }
    }
}

#[activities]
impl EditorialActivities {
    #[activity(name = "generate_editorial_owner_v1")]
    async fn generate_editorial_owner_v1(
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
        validate_preflight(&ctx.state(|s| s.request.clone())).map_err(workflow_error)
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
        if invocation.checked_dispatch.operation == SuggestDraft::contract().reference {
            let bytes =
                admitted_input(&invocation, &SuggestDraft::contract()).map_err(workflow_error)?;
            decode_suggestion(bytes, &invocation.checked_dispatch.scope.tenant_id)
                .map_err(|e| workflow_error(e.into()))?;
        } else {
            prepare_invocation(&invocation).map_err(workflow_error)?;
        }
        let mut options = ActivityOptions::schedule_to_close_timeout(Duration::from_secs(300));
        // Retry only transient reads/preclaim uncertainty. SQL permanently
        // fences the paid send, even after an Activity process crash.
        options.retry_policy = Some(
            temporalio_common::RetryPolicy::builder()
                .maximum_attempts(3)
                .build(),
        );
        Ok(ctx
            .execute_activity(
                EditorialActivities::generate_editorial_owner_v1,
                invocation,
                options,
            )
            .await?)
    }
}

async fn run_worker() -> Result<()> {
    ensure!(
        std::env::var("ALEGRIA_ENABLE_EDITORIAL_PROVIDER_OWNER_V1").as_deref() == Ok("true"),
        "explicit editorial provider owner opt-in required"
    );
    let build = std::env::var("WORKER_BUILD_ID")?;
    let catalog = std::env::var_os("TEMPORAL_OPERATION_DAG_CATALOG_PATH")
        .context("installed catalog required")?;
    let bundle = trusted_owner_catalog::load_trusted_owner_bundle(Path::new(&catalog))?;
    let contract = GenerateEditorialDraft::contract();
    ensure!(
        bundle.routes.catalog().contract(&contract.reference) == Some(&contract)
            && bundle.routes.trusted_snapshot_for([&contract.reference])? == vec![route(&build)?],
        "installed editorial provider route mismatch"
    );
    bundle.verify_caller_schema(
        &contract.reference,
        &editorial_effect_owner_schemas()?[&contract.reference],
    )?;
    let suggest = SuggestDraft::contract();
    let installed = bundle
        .routes
        .catalog()
        .contract(&suggest.reference)
        .is_some();
    if installed {
        ensure!(
            bundle.routes.catalog().contract(&suggest.reference) == Some(&suggest)
                && bundle.routes.trusted_snapshot_for([&suggest.reference])?
                    == vec![provider_route(&build, suggest.clone())?],
            "installed suggestion route mismatch"
        );
        bundle.verify_caller_schema(
            &suggest.reference,
            &editorial_effect_owner_schemas()?[&suggest.reference],
        )?;
    }
    // The deployment must inject these secrets only into this dedicated
    // worker's process. No caller/plan or catalog contains credentials.
    let dsn = std::env::var("EDITORIAL_PROVIDER_DATABASE_URL")
        .context("independent owner DSN required")?;
    let api_key =
        std::env::var("EDITORIAL_PROVIDER_OPENAI_API_KEY").context("owner key required")?;
    let pool = PgPool::connect(&dsn)
        .await
        .map_err(|_| anyhow::anyhow!("editorial owner database unavailable"))?;
    let rights:bool=sqlx::query_scalar(
        "SELECT current_user=session_user AND EXISTS(
          SELECT 1 FROM pg_roles r WHERE r.rolname=session_user AND r.rolcanlogin AND NOT r.rolinherit
          AND NOT r.rolsuper AND NOT r.rolbypassrls AND NOT r.rolcreaterole AND NOT r.rolcreatedb
          AND NOT r.rolreplication AND NOT EXISTS(SELECT 1 FROM pg_auth_members m WHERE m.member=r.oid))
         AND has_function_privilege(current_user,'pipeline.begin_editorial_generation_v1(uuid,text,text,text,bytea,bytea,bytea,text,text,text)','EXECUTE')
         AND has_function_privilege(current_user,'pipeline.confirm_editorial_generation_v1(uuid,uuid,text,bytea,bytea,bigint,integer,bigint)','EXECUTE')
         AND has_function_privilege(current_user,'pipeline.read_editorial_generation_admission_v1(uuid,text,bytea,bytea)','EXECUTE')
         AND has_function_privilege(current_user,'pipeline.read_editorial_generation_receipt_v1(uuid,text,text,text)','EXECUTE')
         AND NOT has_any_column_privilege(current_user,'pipeline.editorial_generation_attempts_v1','SELECT')
         AND NOT has_any_column_privilege(current_user,'pipeline.editorial_generation_admissions_v1','INSERT')")
        .fetch_one(&pool).await.map_err(|_|anyhow::anyhow!("editorial owner privileges unavailable"))?;
    ensure!(
        rights,
        "independent editorial provider role not provisioned"
    );
    if installed {
        let limited:bool=sqlx::query_scalar("SELECT
           has_function_privilege(current_user,'pipeline.begin_editorial_suggestion_v1(uuid,text,bytea,bytea,text,text,text,bytea)','EXECUTE')
           AND has_function_privilege(current_user,'pipeline.confirm_editorial_suggestion_v1(uuid,text,bytea,bytea,bigint,integer,bigint)','EXECUTE')
           AND NOT EXISTS (SELECT FROM unnest(ARRAY['pipeline.editorial_suggestion_grants_v1','pipeline.editorial_suggestion_attempts_v1','pipeline.editorial_suggestion_receipts_v1']) t
             WHERE has_any_column_privilege(current_user,t,'SELECT,INSERT,UPDATE') OR has_table_privilege(current_user,t,'DELETE,TRUNCATE'))")
           .fetch_one(&pool).await?;
        ensure!(
            limited,
            "suggestion owner requires function-only permissions"
        );
    }
    let endpoint = std::env::var("TEMPORAL_URL")?;
    let namespace = std::env::var("TEMPORAL_NAMESPACE")?;
    let runtime = Runtime::from_current_tokio(
        RuntimeOptions::builder()
            .build()
            .map_err(|e| anyhow::anyhow!("{e}"))?,
    )?;
    let connection = Connection::connect(
        ConnectionOptions::new(Url::parse(&endpoint)?)
            .identity(format!("alegria-editorial-provider:{}", std::process::id()))
            .build(),
    )
    .await?;
    let client = Client::new(connection, ClientOptions::new(&namespace).build())
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let mut options = WorkerOptions::new(QUEUE)
        .register_activities(EditorialActivities {
            pool,
            client: client.clone(),
            namespace,
            routes: bundle.routes,
            api_key,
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

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    if let Some(argument) = args.next() {
        if argument == "--export-suggestion-catalog-v3" {
            ensure!(args.next().is_none(), "unexpected catalog export argument");
            println!(
                "{}",
                encode_editorial_generation_catalog(&provider_route(
                    &std::env::var("WORKER_BUILD_ID")?,
                    SuggestDraft::contract()
                )?)?
            );
            return Ok(());
        }
        if argument == "--export-trusted-catalog-v3" {
            ensure!(args.next().is_none(), "unexpected catalog export argument");
            println!(
                "{}",
                encode_editorial_generation_catalog(&route(&std::env::var("WORKER_BUILD_ID")?)?)?
            );
            return Ok(());
        }
        ensure!(
            argument == "--replay-history",
            "unknown editorial owner command"
        );
        let path = args.next().context("missing History file")?;
        ensure!(args.next().is_none(), "unexpected replay argument");
        let history = WorkflowHistory::from_json(&std::fs::read(path)?)
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        let mut options = WorkflowReplayerOptions::new()
            .namespace("default".to_owned())
            .task_queue(QUEUE.to_owned())
            .build();
        options.register_workflow::<AlegriaOwnerValidateV1Workflow>()?;
        options.register_workflow::<AlegriaOwnerOperationV1Workflow>()?;
        WorkflowReplayer::new(options)
            .map_err(|e| anyhow::anyhow!("{e}"))?
            .replay_workflow(history)
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        println!("CI_TEMPORAL_EDITORIAL_PROVIDER_OWNER_REPLAY=PASS");
        return Ok(());
    }
    run_worker().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn send_decision_is_exclusive_and_never_reissues_permit() {
        let permit = Uuid::new_v4();
        assert!(
            matches!(BeginResult{state:"started".into(),send_permit:Some(permit),result:None,result_hash:None}.decide().unwrap(),SendDecision::First(value) if value==permit)
        );
        assert!(matches!(
            BeginResult {
                state: "uncertain".into(),
                send_permit: None,
                result: None,
                result_hash: None
            }
            .decide()
            .unwrap(),
            SendDecision::Uncertain
        ));
        assert!(BeginResult {
            state: "confirmed".into(),
            send_permit: Some(permit),
            result: Some(vec![1]),
            result_hash: Some("hash".into())
        }
        .decide()
        .is_err());
    }

    // Only the test executable can substitute the outbound provider response.
    #[tokio::test]
    #[ignore = "requires isolated Temporal, PostgreSQL and a synthetic response"]
    async fn isolated_suggestion_worker() {
        assert_eq!(
            std::env::var("EDITORIAL_PROVIDER_OPENAI_API_KEY").unwrap(),
            "fixture-only"
        );
        run_worker().await.unwrap()
    }

    #[test]
    fn route_is_exact_and_build_pinned() {
        let compiled = route(&"a".repeat(40)).unwrap();
        assert_eq!(
            compiled.operation,
            GenerateEditorialDraft::contract().reference
        );
        assert_eq!(compiled.task_queue, QUEUE);
        assert!(route("dev").is_err());
    }
}

#[derive(sqlx::FromRow)]
struct SuggestionReservation {
    send_permit: Option<Uuid>,
    source_texts: Vec<String>,
    input_rate: i64,
    output_rate: i64,
    max_input_tokens: i64,
    response: Option<Vec<u8>>,
    result: Option<Vec<u8>>,
}

fn suggestion_error(error: sqlx::Error) -> ActivityError {
    match error.as_database_error().and_then(|e| e.code()).as_deref() {
        Some("AV005") => terminal("editorial.suggestion.already_used"),
        Some("AV007") => terminal("editorial.suggestion.budget_exceeded"),
        Some("AV001" | "42501") => terminal("editorial.suggestion.denied"),
        _ => read_error(error),
    }
}

impl EditorialActivities {
    async fn suggest(
        &self,
        invocation: &OwnerInvocationV1,
        parent: &[u8],
        child: &str,
    ) -> Result<OwnerResultV1, ActivityError> {
        let checked = &invocation.checked_dispatch;
        let invalid = || terminal("editorial.suggestion.invalid_request");
        let uncertain = || terminal("editorial.suggestion.outcome_unknown");
        let contract = SuggestDraft::contract();
        let source = admitted_input(invocation, &contract).map_err(|_| invalid())?;
        let input: AuthorizedDraftBrief =
            decode_suggestion(source, &checked.scope.tenant_id).map_err(|_| invalid())?;
        let run = Uuid::parse_str(&checked.scope.run_id).map_err(|_| invalid())?;
        let body = suggestion_body(&input).map_err(|_| invalid())?;
        #[cfg(not(test))]
        let transport = SingleJsonPost::prepare_bearer(
            OPENAI_EDITORIAL_CHAT_ENDPOINT,
            &self.api_key,
            body.clone(),
            4_194_304,
            Duration::from_secs(90),
        )
        .map_err(|_| terminal("editorial.suggestion.transport_unavailable"))?;
        let mut tx = self.pool.begin().await.map_err(read_error)?;
        let reservation: SuggestionReservation = sqlx::query_as(
            "SELECT * FROM pipeline.begin_editorial_suggestion_v1($1,$2,$3,$4,$5,$6,$7,$8)",
        )
        .bind(run)
        .bind(&invocation.parent.run_id)
        .bind(parent)
        .bind(source)
        .bind(checked.instance.as_str())
        .bind(child)
        .bind(&checked.execution_key)
        .bind(&body)
        .fetch_one(&mut *tx)
        .await
        .map_err(suggestion_error)?;
        let tariff = OpenAiEditorialTariffV1 {
            model: input.model.clone(),
            max_context_tokens: reservation.max_input_tokens as u64,
            input_usd_micros_per_million_tokens: reservation.input_rate as u64,
            output_usd_micros_per_million_tokens: reservation.output_rate as u64,
        };
        let quote = input
            .quote(&tariff, &body)
            .map_err(|_| terminal("editorial.suggestion.budget_exceeded"))?;
        if reservation.send_permit.is_some() {
            input
                .check_sources(&reservation.source_texts)
                .map_err(|_| terminal("editorial.suggestion.source_mismatch"))?;
        }
        // Never send until both the scope and the exact disclosed text are
        // checked and the independent single-use reservation is durable.
        tx.commit().await.map_err(read_error)?;
        let (raw, permit, saved) = match (
            reservation.send_permit,
            reservation.response,
            reservation.result,
        ) {
            (Some(permit), None, None) => {
                #[cfg(not(test))]
                let raw = transport.execute().await.map_err(|_| uncertain())?;
                #[cfg(test)]
                let raw = std::fs::read(
                    std::env::var("EDITORIAL_TEST_RESPONSE").map_err(|_| uncertain())?,
                )
                .map_err(|_| uncertain())?;
                (raw, Some(permit), None)
            }
            (None, Some(response), Some(result)) => (response, None, Some(result)),
            _ => return Err(uncertain()),
        };
        let (bytes, doc) = suggestion_result(&input, &quote, &raw)
            .map_err(|_| terminal("editorial.suggestion.invalid_response_or_usage"))?;
        if saved.is_some_and(|s| s != bytes) {
            return Err(terminal("editorial.suggestion.receipt_conflict"));
        }
        let sha = self.result_sha(&bytes).await?;
        let port = PortId::from("output");
        let result = OwnerResultV1 {
            dispatch_execution_key: checked.execution_key.clone(),
            outputs: BTreeMap::from([(
                port.clone(),
                AdmittedArtifactV1 {
                    schema: contract.outputs[&port].clone(),
                    scope: checked.scope.clone(),
                    provenance: format!("editorial.provider.suggest:{}", input.authorization_id),
                    payload: bytes.clone(),
                },
            )]),
            receipt_bytes: suggestion_receipt(&doc, &checked.execution_key, &sha, &raw)
                .map_err(|_| uncertain())?,
        };
        enforce_json_budget(&result, DAG_MAX_RESULT_BYTES, "editorial suggestion")
            .map_err(|_| terminal("editorial.suggestion.result_too_large"))?;
        result
            .verify_integrity(checked, &self.routes)
            .map_err(|_| terminal("editorial.suggestion.receipt_conflict"))?;
        if let Some(permit) = permit {
            sqlx::query("SELECT pipeline.confirm_editorial_suggestion_v1($1,$2,$3,$4,$5,$6,$7)")
                .bind(permit)
                .bind(&checked.execution_key)
                .bind(&raw)
                .bind(&bytes)
                .bind(doc.billable_input_tokens as i64)
                .bind(doc.billable_output_tokens as i32)
                .bind(doc.cost_usd_micros as i64)
                .execute(&self.pool)
                .await
                .map_err(|_| uncertain())?;
        }
        Ok(result)
    }
}
