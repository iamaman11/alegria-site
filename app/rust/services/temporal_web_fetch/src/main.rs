//! Independent native Temporal Web owner. History and the existing V2
//! business governance precede the committed one-use network permit.
//! Neither operation invokes a sibling owner or sends raw HTML to History.
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use operation_protocol::owner_failure_diagnostic::PublicOwnerFailure;
use operation_protocol::{
    enforce_json_budget, AdmittedArtifactV1, Operation, OperationContract, OperationRef,
    OwnerInvocationV1, OwnerResultV1, OwnerValidationRequestV1, OwnerValidationResultV1,
    PinnedOwnerOperationSchemaV3, PinnedOwnerRouteV1, TemporalExecutionIdentityV4,
    TrustedRouteCatalog, DAG_MAX_RESULT_BYTES, OWNER_OPERATION_CHILD_TYPE_V1,
};
use serde::Serialize;
use sqlx::PgPool;
use temporal_web_fetch::{archive, crawl, page};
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
use web_fetch_contracts::availability::{AvailabilityFailureV1, ObserveAvailabilityV1};
use web_fetch_contracts::operation_owner_schema_json::{
    decode_crawl_request_v2, decode_web_request, decode_web_result_bytes,
    encode_web_owner_receipt_v1, validate_web_owner_request, web_owner_schemas, WebRequestV1,
    WebResultV1,
};
use web_fetch_contracts::runtime_policy::OperatorFetchPolicyV1;
use web_fetch_contracts::site_crawl::{
    OperatorSiteCrawlPolicyV1, SiteCrawlFailureV1, SiteCrawlFailureV2, WebSiteCrawlV1,
    WebSiteCrawlV2,
};
use web_fetch_contracts::{
    WebOwnerLifecycleFailureV1 as Lifecycle, WebPageFetchFailureV1, WebPublicPageFetchV1,
    WebPublicPdfFetchV1,
};

mod crawl_effect;

const QUEUE: &str = "alegria-web-owner-v1";

fn contracts() -> [OperationContract; 5] {
    [
        WebPublicPageFetchV1::contract(),
        WebPublicPdfFetchV1::contract(),
        WebSiteCrawlV1::contract(),
        ObserveAvailabilityV1::contract(),
        WebSiteCrawlV2::contract(),
    ]
}

fn contract(operation: &OperationRef) -> Result<OperationContract> {
    contracts()
        .into_iter()
        .find(|value| &value.reference == operation)
        .context("unknown Web operation")
}

fn route(contract: &OperationContract, build: &str) -> Result<PinnedOwnerRouteV1> {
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

fn catalog_document(build: &str) -> Result<Catalog> {
    let schemas = web_owner_schemas()?;
    let entries = contracts()
        .into_iter()
        .map(|contract| {
            Ok(CatalogEntry {
                route: route(&contract, build)?,
                owner_schema: schemas[&contract.reference].clone(),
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
    Ok(Catalog {
        schema_revision: 3,
        entries,
    })
}

fn export_catalog(build: &str) -> Result<String> {
    Ok(serde_json::to_string(&catalog_document(build)?)?)
}

// Temporal's application failure message carries the stable code and the
// exact typed Failure JSON. Never forward provider/SQL error text or secrets.
fn failure_message<T: Serialize>(code: &str, failure: &T) -> String {
    match serde_json::to_string(failure) {
        Ok(value) => format!("{code} {value}"),
        Err(_) => "web.owner.failure_encoding_failed".to_owned(),
    }
}

fn terminal(failure: Lifecycle) -> ActivityError {
    let message = failure.temporal_message();
    ActivityError::application(ApplicationFailure::non_retryable(std::io::Error::other(
        message,
    )))
}

fn inventory_failure(failure: SiteCrawlFailureV2) -> ActivityError {
    match failure {
        SiteCrawlFailureV2::Capture(SiteCrawlFailureV1::Owner(
            Lifecycle::GovernanceOrReadPending,
        )) => ActivityError::application(ApplicationFailure::new(std::io::Error::other(
            Lifecycle::GovernanceOrReadPending.temporal_message(),
        ))),
        SiteCrawlFailureV2::Capture(SiteCrawlFailureV1::Owner(failure)) => terminal(failure),
        other => ActivityError::application(ApplicationFailure::non_retryable(
            std::io::Error::other(failure_message("web.owner.site_crawl_failed", &other)),
        )),
    }
}

fn workflow_error(_: impl std::fmt::Display) -> WorkflowTermination {
    let failure = Lifecycle::InvalidRequest;
    WorkflowTermination::failed_application(ApplicationFailure::non_retryable(
        std::io::Error::other(failure.temporal_message()),
    ))
}

fn read_error(error: sqlx::Error) -> ActivityError {
    let code = error.as_database_error().and_then(|e| e.code());
    if matches!(code.as_deref(), Some("P0002" | "40001" | "40P01"))
        || matches!(error, sqlx::Error::Io(_) | sqlx::Error::PoolTimedOut)
    {
        let failure = Lifecycle::GovernanceOrReadPending;
        ActivityError::application(ApplicationFailure::new(std::io::Error::other(
            failure.temporal_message(),
        )))
    } else {
        terminal(Lifecycle::AdmissionDenied)
    }
}

enum PreparedWebInput<'a> {
    Standard(&'a [u8], WebRequestV1),
    Inventory,
}

// Use the same version gate before the workflow schedules the activity
// and inside the activity. No authorization is inferred from this decode.
fn prepare_invocation(invocation: &OwnerInvocationV1) -> Result<PreparedWebInput<'_>> {
    let checked = &invocation.checked_dispatch;
    let contract = contract(&checked.operation)?;
    let source = invocation.single_external_payload(&contract, b"{}")?;
    if checked.operation == WebSiteCrawlV2::contract().reference {
        decode_crawl_request_v2(source, &checked.scope)?;
        return Ok(PreparedWebInput::Inventory);
    }
    let request = decode_web_request(&checked.operation, source, &checked.scope)?;
    Ok(PreparedWebInput::Standard(source, request))
}

#[derive(sqlx::FromRow)]
struct BeginResult {
    state: String,
    send_permit: Option<Uuid>,
    result: Option<Vec<u8>>,
    result_hash: Option<String>,
    allowed_hosts: Option<Vec<String>>,
    max_response_bytes: Option<i32>,
    max_redirects: Option<i16>,
    timeout_seconds: Option<i16>,
    max_pages: Option<i16>,
    max_depth: Option<i16>,
    max_total_bytes: Option<i32>,
    max_total_seconds: Option<i16>,
}

enum Decision {
    First(Uuid, OperatorSiteCrawlPolicyV1),
    Confirmed(Vec<u8>, String),
    Uncertain,
}

impl BeginResult {
    fn decide(self, tenant: &str, request: &WebRequestV1) -> Result<Decision> {
        match (
            self.state.as_str(),
            self.send_permit,
            self.result,
            self.result_hash,
        ) {
            ("started", Some(permit), None, None) if !permit.is_nil() => {
                let allowed_hosts: BTreeSet<String> = self
                    .allowed_hosts
                    .context("missing policy hosts")?
                    .into_iter()
                    .collect();
                let policy = OperatorSiteCrawlPolicyV1 {
                    fetch: OperatorFetchPolicyV1 {
                        authorized_tenant_id: tenant.into(),
                        allowed_hosts,
                        max_response_bytes: u32::try_from(
                            self.max_response_bytes.context("missing response budget")?,
                        )?,
                        max_redirects: u8::try_from(
                            self.max_redirects.context("missing redirect budget")?,
                        )?,
                        timeout_seconds: u8::try_from(
                            self.timeout_seconds.context("missing timeout")?,
                        )?,
                    },
                    max_pages: u16::try_from(self.max_pages.context("missing page budget")?)?,
                    max_depth: u8::try_from(self.max_depth.context("missing depth budget")?)?,
                    max_total_bytes: u32::try_from(
                        self.max_total_bytes.context("missing byte budget")?,
                    )?,
                    max_total_seconds: u16::try_from(
                        self.max_total_seconds.context("missing time budget")?,
                    )?,
                };
                match request {
                    WebRequestV1::Page(input) | WebRequestV1::Pdf(input) => {
                        policy.fetch.authorize(input)?;
                    }
                    WebRequestV1::Crawl(input) => policy.authorize(input)?,
                    WebRequestV1::Availability(input) => policy.fetch.authorize(&input.probe)?,
                }
                Ok(Decision::First(permit, policy))
            }
            ("confirmed", None, Some(bytes), Some(hash)) => Ok(Decision::Confirmed(bytes, hash)),
            ("uncertain", None, None, None) => Ok(Decision::Uncertain),
            _ => anyhow::bail!("invalid Web effect decision"),
        }
    }
}

struct WebActivities {
    pool: PgPool,
    client: Client,
    namespace: String,
    routes: TrustedRouteCatalog,
    archive_root: PathBuf,
}

impl WebActivities {
    async fn result_sha(&self, bytes: &[u8]) -> Result<String, ActivityError> {
        sqlx::query_scalar("SELECT encode(public.digest($1::bytea,'sha256'),'hex')")
            .bind(bytes)
            .fetch_one(&self.pool)
            .await
            .map_err(|_| terminal(Lifecycle::ReceiptReadFailed))
    }

    async fn result(
        &self,
        invocation: &OwnerInvocationV1,
        request: &WebRequestV1,
        payload: Vec<u8>,
        sha: &str,
    ) -> Result<OwnerResultV1, ActivityError> {
        let output = decode_web_result_bytes(request, &payload)
            .map_err(|_| terminal(Lifecycle::ResultInvalid))?;
        if !matches!(&output, WebResultV1::Availability(_)) {
            let root = self.archive_root.clone();
            tokio::task::spawn_blocking(move || archive::verify_archived_output_v1(&root, &output))
                .await
                .map_err(|_| terminal(Lifecycle::ArchiveReadbackFailed))?
                .map_err(|_| terminal(Lifecycle::ArchiveReadbackFailed))?;
        }
        let checked = &invocation.checked_dispatch;
        let contract =
            contract(&checked.operation).map_err(|_| terminal(Lifecycle::ResultInvalid))?;
        let (port, schema) = contract
            .outputs
            .into_iter()
            .next()
            .ok_or_else(|| terminal(Lifecycle::ResultInvalid))?;
        let receipt_bytes =
            encode_web_owner_receipt_v1(&checked.execution_key, &checked.operation, sha, &payload)
                .map_err(|_| terminal(Lifecycle::ReceiptInvalid))?;
        let result = OwnerResultV1 {
            dispatch_execution_key: checked.execution_key.clone(),
            outputs: BTreeMap::from([(
                port,
                AdmittedArtifactV1 {
                    schema,
                    scope: checked.scope.clone(),
                    provenance: format!("web.owner:{}", checked.execution_key),
                    payload,
                },
            )]),
            receipt_bytes,
        };
        enforce_json_budget(&result, DAG_MAX_RESULT_BYTES, "Web owner result")
            .map_err(|_| terminal(Lifecycle::ResultTooLarge))?;
        result
            .verify_integrity(checked, &self.routes)
            .map_err(|_| terminal(Lifecycle::ResultInvalid))?;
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
            return Err(terminal(Lifecycle::HistoryUnverified));
        }
        let execution = TemporalExecutionIdentityV4 {
            workflow_id: info
                .workflow_id
                .clone()
                .ok_or_else(|| terminal(Lifecycle::HistoryUnverified))?,
            run_id: info
                .workflow_run_id
                .clone()
                .ok_or_else(|| terminal(Lifecycle::HistoryUnverified))?,
        };
        let PreparedWebInput::Standard(source, request) =
            prepare_invocation(invocation).map_err(|_| terminal(Lifecycle::InvalidRequest))?
        else {
            // The inventory path attests this exact invocation, recovers
            // committed bytes first and verifies any previous round before
            // acquiring its own one-use permit. Never fall through to @1.
            let effect = crawl_effect::CrawlEffectV2 {
                pool: &self.pool,
                routes: &self.routes,
                checkpoint: temporal_web_fetch::checkpoint::CrawlCheckpointReaderV2 {
                    history: temporal_owner_history::OwnerHistoryReader::new(
                        &self.client,
                        &self.namespace,
                        &self.routes,
                    ),
                    archive_root: &self.archive_root,
                },
            };
            return effect
                .execute(invocation, &execution)
                .await
                .map_err(inventory_failure);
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
        .map_err(|_| terminal(Lifecycle::HistoryUnverified))?;
        let checked = &invocation.checked_dispatch;
        let run = Uuid::parse_str(&checked.scope.run_id)
            .map_err(|_| terminal(Lifecycle::InvalidScope))?;
        // A missing/untrusted archive is rejected before the one-use permit.
        let root = self.archive_root.clone();
        tokio::task::spawn_blocking(move || archive::check_archive_root(&root))
            .await
            .map_err(|_| terminal(Lifecycle::ArchiveUnavailable))?
            .map_err(|_| terminal(Lifecycle::ArchiveUnavailable))?;
        let mut preclaim = self.pool.begin().await.map_err(read_error)?;
        let begin: BeginResult = sqlx::query_as(
            "SELECT * FROM pipeline.begin_web_owner_effect_v1($1,$2,$3,$4,$5,$6,$7,$8,$9)",
        )
        .bind(run)
        .bind(checked.instance.as_str())
        .bind(&checked.scope.tenant_id)
        .bind(checked.operation.id.as_str())
        .bind(&invocation.parent.run_id)
        .bind(&execution.run_id)
        .bind(&checked.execution_key)
        .bind(proof.parent_start_bytes())
        .bind(source)
        .fetch_one(&mut *preclaim)
        .await
        .map_err(read_error)?;
        // Policy is validated before committing the one-use permit. A denied
        // request drops the transaction without ever issuing a network call.
        let decision = begin
            .decide(&checked.scope.tenant_id, &request)
            .map_err(|_| terminal(Lifecycle::PolicyDenied))?;
        preclaim.commit().await.map_err(read_error)?;
        match decision {
            Decision::Uncertain => Err(terminal(Lifecycle::OutcomeUnknown)),
            Decision::Confirmed(bytes, sha) => {
                if sha != self.result_sha(&bytes).await? {
                    return Err(terminal(Lifecycle::ReceiptConflict));
                }
                self.result(invocation, &request, bytes, &sha).await
            }
            Decision::First(permit, policy) => {
                // All network and archive I/O stays off the async SDK
                // executor. SQL is already committed; no automatic resend.
                let owned_request = request.clone();
                let root = self.archive_root.clone();
                let payload =
                    tokio::task::spawn_blocking(move || capture(&owned_request, &policy, &root))
                        .await
                        .map_err(|_| terminal(Lifecycle::OutcomeUnknown))?
                        .map_err(CaptureFailure::activity_error)?;
                let sha = self.result_sha(&payload).await?;
                let result = self
                    .result(invocation, &request, payload.clone(), &sha)
                    .await?;
                let mut confirmation = self.pool.begin().await.map_err(read_error)?;
                let stored: String =
                    sqlx::query_scalar("SELECT pipeline.confirm_web_owner_effect_v1($1,$2,$3)")
                        .bind(&checked.execution_key)
                        .bind(permit)
                        .bind(payload)
                        .fetch_one(&mut *confirmation)
                        .await
                        .map_err(read_error)?;
                if stored != sha {
                    return Err(terminal(Lifecycle::ReceiptConflict));
                }
                confirmation.commit().await.map_err(read_error)?;
                Ok(result)
            }
        }
    }
}

enum CaptureFailure {
    Page(WebPageFetchFailureV1),
    Crawl(SiteCrawlFailureV1),
    Availability(AvailabilityFailureV1),
}

impl CaptureFailure {
    fn activity_error(self) -> ActivityError {
        let message = match self {
            Self::Page(error) => failure_message("web.owner.page_capture_failed", &error),
            Self::Crawl(error) => failure_message("web.owner.site_crawl_failed", &error),
            Self::Availability(error) => failure_message("monitoring.availability.failed", &error),
        };
        ActivityError::application(ApplicationFailure::non_retryable(std::io::Error::other(
            message,
        )))
    }
}

fn capture(
    request: &WebRequestV1,
    policy: &OperatorSiteCrawlPolicyV1,
    root: &Path,
) -> Result<Vec<u8>, CaptureFailure> {
    match request {
        WebRequestV1::Page(input) => {
            let result =
                page::capture_admitted_public_page_and_persist_v1(input, &policy.fetch, root)
                    .map_err(CaptureFailure::Page)?;
            serde_json::to_vec(&result)
                .map_err(|_| CaptureFailure::Page(WebPageFetchFailureV1::ResultTooLarge))
        }
        WebRequestV1::Pdf(input) => {
            let result =
                page::capture_admitted_public_pdf_and_persist_v1(input, &policy.fetch, root)
                    .map_err(CaptureFailure::Page)?;
            serde_json::to_vec(&result)
                .map_err(|_| CaptureFailure::Page(WebPageFetchFailureV1::ResultTooLarge))
        }
        WebRequestV1::Availability(input) => {
            let result =
                web_https_transport::observe_admitted_availability_v1(input, &policy.fetch)
                    .map_err(CaptureFailure::Availability)?;
            serde_json::to_vec(&result).map_err(|_| {
                CaptureFailure::Availability(AvailabilityFailureV1::Owner(
                    Lifecycle::ResultTooLarge,
                ))
            })
        }
        WebRequestV1::Crawl(input) => {
            let result = crawl::capture_admitted_site_and_persist_v1(input.clone(), policy, root)
                .map_err(CaptureFailure::Crawl)?;
            serde_json::to_vec(&result)
                .map_err(|_| CaptureFailure::Crawl(SiteCrawlFailureV1::ResultTooLarge))
        }
    }
}

#[activities]
impl WebActivities {
    #[activity(name = "execute_web_owner_v1")]
    async fn execute_web_owner_v1(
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
        validate_web_owner_request(&ctx.state(|s| s.request.clone())).map_err(workflow_error)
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
        prepare_invocation(&invocation).map_err(workflow_error)?;
        let mut options = ActivityOptions::schedule_to_close_timeout(Duration::from_secs(600));
        // Retry only transient governance/read errors; the committed SQL
        // attempt prevents any second network effect on an ambiguous outcome.
        options.retry_policy = Some(
            temporalio_common::RetryPolicy::builder()
                .maximum_attempts(3)
                .build(),
        );
        Ok(ctx
            .execute_activity(WebActivities::execute_web_owner_v1, invocation, options)
            .await?)
    }
}

async fn run_worker() -> Result<()> {
    ensure!(
        std::env::var("ALEGRIA_ENABLE_WEB_OWNER_V1").as_deref() == Ok("true"),
        "explicit Web owner opt-in required"
    );
    let build = std::env::var("WORKER_BUILD_ID")?;
    let catalog = std::env::var_os("TEMPORAL_OPERATION_DAG_CATALOG_PATH")
        .context("installed catalog required")?;
    let bundle = trusted_owner_catalog::load_trusted_owner_bundle(Path::new(&catalog))?;
    let schemas = web_owner_schemas()?;
    for contract in contracts() {
        ensure!(
            bundle.routes.catalog().contract(&contract.reference) == Some(&contract)
                && bundle.routes.trusted_snapshot_for([&contract.reference])?
                    == vec![route(&contract, &build)?],
            "installed Web route mismatch"
        );
        bundle.verify_caller_schema(&contract.reference, &schemas[&contract.reference])?;
    }
    let archive_root = PathBuf::from(
        std::env::var_os("WEB_OWNER_ARCHIVE_ROOT").context("private archive root required")?,
    );
    archive::check_archive_root(&archive_root).context("private archive root not provisioned")?;
    let dsn = std::env::var("WEB_OWNER_DATABASE_URL").context("independent owner DSN required")?;
    let pool = PgPool::connect(&dsn)
        .await
        .map_err(|_| anyhow::anyhow!("Web owner database unavailable"))?;
    let rights: bool = sqlx::query_scalar(
        "SELECT current_user=session_user AND EXISTS(
          SELECT 1 FROM pg_roles r WHERE r.rolname=session_user AND r.rolcanlogin AND NOT r.rolinherit
          AND NOT r.rolsuper AND NOT r.rolbypassrls AND NOT r.rolcreaterole AND NOT r.rolcreatedb
          AND NOT r.rolreplication AND NOT EXISTS(SELECT 1 FROM pg_auth_members m WHERE m.member=r.oid))
         AND has_function_privilege(current_user,'pipeline.begin_web_owner_effect_v1(uuid,text,text,text,text,text,text,bytea,bytea)','EXECUTE')
         AND has_function_privilege(current_user,'pipeline.begin_web_crawl_effect_v2(uuid,text,text,text,text,text,bytea,bytea,boolean)','EXECUTE')
         AND has_function_privilege(current_user,'pipeline.read_web_crawl_checkpoint_v2(uuid,text,text,text,bytea,bytea)','EXECUTE')
         AND has_function_privilege(current_user,'pipeline.confirm_web_owner_effect_v1(text,uuid,bytea)','EXECUTE')
         AND NOT has_any_column_privilege(current_user,'pipeline.web_owner_policies_v1','INSERT')
         AND NOT has_any_column_privilege(current_user,'pipeline.web_owner_attempts_v1','SELECT')
         AND NOT has_any_column_privilege(current_user,'pipeline.web_owner_receipts_v1','SELECT')",
    )
    .fetch_one(&pool)
    .await
    .map_err(|_| anyhow::anyhow!("Web owner privileges unavailable"))?;
    ensure!(rights, "independent Web role not provisioned");
    let endpoint = std::env::var("TEMPORAL_URL")?;
    let namespace = std::env::var("TEMPORAL_NAMESPACE")?;
    let runtime = Runtime::from_current_tokio(
        RuntimeOptions::builder()
            .build()
            .map_err(|e| anyhow::anyhow!("{e}"))?,
    )?;
    let connection = Connection::connect(
        ConnectionOptions::new(Url::parse(&endpoint)?)
            .identity(format!("alegria-web-owner:{}", std::process::id()))
            .build(),
    )
    .await?;
    let client = Client::new(connection, ClientOptions::new(&namespace).build())
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let mut options = WorkerOptions::new(QUEUE)
        .register_activities(WebActivities {
            pool,
            client: client.clone(),
            namespace,
            routes: bundle.routes,
            archive_root,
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
        if argument == "--export-trusted-catalog-v3" {
            ensure!(args.next().is_none(), "unexpected catalog export argument");
            println!("{}", export_catalog(&std::env::var("WORKER_BUILD_ID")?)?);
            return Ok(());
        }
        ensure!(argument == "--replay-history", "unknown Web owner command");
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
        println!("CI_TEMPORAL_WEB_OWNER_REPLAY=PASS");
        return Ok(());
    }
    run_worker().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifecycle_failure_wire_is_shared_and_retry_is_explicit() {
        let failure = Lifecycle::OutcomeUnknown;
        assert_eq!(
            serde_json::to_vec(&WebPageFetchFailureV1::Owner(failure)).unwrap(),
            serde_json::to_vec(&SiteCrawlFailureV1::Owner(failure)).unwrap()
        );
        assert_eq!(
            failure.temporal_message(),
            "alegria.owner.failure.v1:web.owner.outcome_unknown:-"
        );
        assert!(!failure.retryable());
        assert!(Lifecycle::GovernanceOrReadPending.retryable());
    }

    #[test]
    fn two_independent_routes_share_the_queue_but_not_effects() {
        let [page, pdf, crawl, probe, inventory] = contracts();
        assert_eq!(inventory.effects, crawl.effects);
        assert_ne!(inventory.reference, crawl.reference);
        assert_eq!(contract(&inventory.reference).unwrap(), inventory);
        assert_ne!(page.reference, pdf.reference);
        assert_ne!(page.outputs, pdf.outputs);
        assert_eq!(page.effects, pdf.effects);
        assert_eq!(page.owner, pdf.owner);
        assert!(probe.effects.is_disjoint(&page.effects));
        assert!(probe.effects.is_disjoint(&crawl.effects));
        assert_eq!(probe.owner, page.owner);
        assert_ne!(page.reference, crawl.reference);
        assert!(page.effects.is_disjoint(&crawl.effects));
        assert_eq!(page.owner, crawl.owner);
        let build = "a".repeat(40);
        assert_eq!(route(&page, &build).unwrap().task_queue, QUEUE);
        assert_eq!(route(&crawl, &build).unwrap().task_queue, QUEUE);
        assert!(route(&page, "dev").is_err());
        let document = catalog_document(&build).unwrap();
        for entry in document.entries {
            assert_eq!(
                entry.native_effect_admission,
                trusted_owner_catalog::NativeEffectAdmissionV1::LocalPolicyV1
            );
        }
    }

    #[test]
    fn workflow_prepares_native_inventory_without_decoding_as_v1() {
        use operation_protocol::{
            AdmittedArtifactV1, ArtifactBinding, BoundArtifactV1, CheckedDispatch, RunScope,
            TemporalExecutionIdentityV4, OWNER_INVOCATION_SCHEMA_REVISION,
        };
        use std::collections::BTreeMap;

        let contract = WebSiteCrawlV2::contract();
        let scope = RunScope {
            tenant_id: "tenant-a".into(),
            run_id: "previous-run".into(),
        };
        let seed = operation_protocol::PortId::from("seed");
        let body = serde_json::json!({"crawl":{"seed":{"tenant_id":"tenant-a","source_url":"https://example.org/",
        "allowed_hosts":["example.org"],"max_response_bytes":1024,"max_redirects":1,"timeout_seconds":5},
        "max_pages":2,"max_depth":1,"max_total_bytes":2048,"max_total_seconds":10},"resume_from":null});
        let mut invocation = OwnerInvocationV1 {
            schema_revision: OWNER_INVOCATION_SCHEMA_REVISION,
            parent: TemporalExecutionIdentityV4 {
                workflow_id: "parent".into(),
                run_id: "parent-run".into(),
            },
            checked_dispatch: CheckedDispatch {
                plan_hash: "plan".into(),
                scope: scope.clone(),
                instance: "crawl".into(),
                operation: contract.reference,
                owner: contract.owner,
                effects: contract.effects,
                idempotency: contract.idempotency,
                input_hash: "b".repeat(64),
                execution_key: "a".repeat(64),
            },
            command_bytes: b"{}".to_vec(),
            bound_inputs: BTreeMap::from([(
                seed.clone(),
                BoundArtifactV1 {
                    artifact_id: "seed".into(),
                    source: ArtifactBinding::External {
                        artifact: "seed".into(),
                    },
                    artifact: AdmittedArtifactV1 {
                        schema: contract.inputs[&seed].clone(),
                        scope: scope.clone(),
                        provenance: "test".into(),
                        payload: serde_json::to_vec(&body).unwrap(),
                    },
                    produced_evidence: None,
                },
            )]),
        };

        assert!(matches!(
            prepare_invocation(&invocation),
            Ok(PreparedWebInput::Inventory)
        ));
        invocation
            .bound_inputs
            .get_mut(&seed)
            .unwrap()
            .artifact
            .payload = serde_json::to_vec(&body["crawl"]).unwrap();
        assert!(prepare_invocation(&invocation).is_err());
    }
}
