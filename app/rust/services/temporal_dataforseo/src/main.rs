//! Independent, opt-in native Temporal V2 owner for the DataForSEO contract.
//!
//! The offline fixture and paid owner use distinct admission signals and
//! Activity queues. Both require independently attested History and durable
//! PostgreSQL admission before any external effect.

use std::{path::Path, sync::Arc, time::Duration};

use anyhow::{ensure, Context, Result};
use dataforseo_contracts::demand::{
    DemandArchiveRefV1, DemandFailureV1, DemandPageRequestV1, DemandPeriodV1,
    DiscoverKeywordIdeasV1, QueryKeywordMetricsV1,
};
use dataforseo_contracts::demand_wire::{validate_demand_owner_request, DemandTaskRequest};
use dataforseo_contracts::research::{
    DiscoverCompetitorDomainsV1, ReadBacklinksSummaryV1, ResearchFailureV1,
};
use dataforseo_contracts::research_wire::{validate_research_owner_request, ResearchTaskRequest};
use dataforseo_contracts::{
    validate_dataforseo_owner_request, validate_discovery_shape_only,
    verify_dataforseo_owner_invocation, DataForSeoContractError,
    DataForSeoGoogleOrganicSearchInputV2, DataForSeoGoogleOrganicSearchOutputV2,
    DataForSeoGoogleOrganicSearchV2, DataForSeoOrganicHitV1, DataForSeoSourceStatusV1,
    DATAFORSEO_ACTIVITY_QUEUE_V1, DATAFORSEO_OWNER_QUEUE_V1, INPUT_PORT, OUTPUT_PORT,
    SCHEMA_REVISION, SERP_SCHEMA_REVISION,
};
use operation_protocol::{
    operation_dag_parent_workflow_id_v2, owner_child_workflow_id_v2, AdmittedArtifactV1, Operation,
    OwnerInvocationV1, OwnerResultV1, OwnerValidationRequestV1, OwnerValidationResultV1, PortId,
    OWNER_OPERATION_CHILD_TYPE_V1,
};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use temporalio_client::{Client, ClientOptions, Connection, ConnectionOptions, WorkflowHistory};
use temporalio_macros::{activities, workflow, workflow_methods};
use temporalio_sdk::activities::{ActivityContext, ActivityError};
use temporalio_sdk::runtime::RuntimeOptions;
use temporalio_sdk::workflow_replayer::{WorkflowReplayer, WorkflowReplayerOptions};
use temporalio_sdk::{
    ActivityCloseTimeouts, ActivityOptions, ApplicationFailure, Runtime, SyncWorkflowContext,
    Worker, WorkerOptions, WorkflowContext, WorkflowContextView, WorkflowResult,
    WorkflowTermination,
};
use url::Url;
use uuid::Uuid;

mod access;
mod operator;
mod paid_provider;
mod paid_runtime;

use paid_provider::LiveDataForSeoHttp;
use paid_runtime::{DemandSettings, PaidFailure, PaidRuntime};

const PAID_ACTIVITY_QUEUE: &str = "alegria-dataforseo-paid-activities-v2";

fn non_retryable(error: impl std::fmt::Display) -> ActivityError {
    ActivityError::application(ApplicationFailure::non_retryable(std::io::Error::other(
        error.to_string(),
    )))
}

/// Only independently retryable read-only admission probes get an automatic
/// retry. Invalid tenant, malformed command, missing SQL grant or governance
/// denial are terminal; they cannot be fixed by Temporal retries.
fn admission_probe_error(error: anyhow::Error) -> ActivityError {
    let retryable = error
        .downcast_ref::<sqlx::Error>()
        .is_some_and(|sql| match sql {
            sqlx::Error::Io(_) | sqlx::Error::PoolTimedOut | sqlx::Error::PoolClosed => true,
            sqlx::Error::Database(db) => db.code().is_some_and(|code| {
                code.starts_with("08")
                    || matches!(
                        code.as_ref(),
                        "40001"
                            | "40003"
                            | "40P01"
                            | "55P03"
                            | "53300"
                            | "53400"
                            | "57P01"
                            | "57P02"
                            | "57P03"
                    )
            }),
            _ => false,
        });
    if retryable {
        ActivityError::application(ApplicationFailure::new(std::io::Error::other(
            error.to_string(),
        )))
    } else {
        non_retryable(error)
    }
}

/// Only a GET for an already durably persisted stub task may be retried.
/// After an ambiguous POST the SQL ledger remains `uncertain` and a second
/// Activity invocation cannot post again. HTTP status/transport failures of
/// a GET are safe to retry; malformed provider JSON and unexpected response
/// shapes remain terminal, not endlessly retried. Reqwest's classification of
/// a truncated HTTP body can vary between `body`, `decode` and `request` as
/// the transport evolves; all such failures are safe for a GET-only resume.
fn retryable_posted_get(error: &anyhow::Error) -> bool {
    error.downcast_ref::<reqwest::Error>().is_some_and(|get| {
        get.status()
            .map(|status| {
                status == reqwest::StatusCode::TOO_MANY_REQUESTS || status.is_server_error()
            })
            .unwrap_or_else(|| !get.is_builder() && !get.is_redirect())
    })
}

fn posted_stub_get_error(error: anyhow::Error) -> ActivityError {
    if retryable_posted_get(&error) {
        ActivityError::application(ApplicationFailure::new(std::io::Error::other(
            error.to_string(),
        )))
    } else {
        non_retryable(error)
    }
}

fn typed_failure_message(error: DataForSeoContractError) -> String {
    format!(
        "{} {}",
        error,
        serde_json::to_string(&error).expect("closed DataForSEO failure DTO")
    )
}

#[derive(Debug)]
enum CheckedRequest {
    Serp(DataForSeoGoogleOrganicSearchInputV2),
    Demand(Box<DemandTaskRequest>),
    Research(Box<ResearchTaskRequest>),
}

impl CheckedRequest {
    fn decode(invocation: &OwnerInvocationV1) -> Result<Self> {
        if invocation.checked_dispatch.operation
            == DataForSeoGoogleOrganicSearchV2::contract().reference
        {
            Ok(Self::Serp(verify_dataforseo_owner_invocation(invocation)?))
        } else if is_research_operation(&invocation.checked_dispatch.operation) {
            Ok(Self::Research(Box::new(
                ResearchTaskRequest::from_invocation(invocation)?,
            )))
        } else {
            Ok(Self::Demand(Box::new(DemandTaskRequest::from_invocation(
                invocation,
            )?)))
        }
    }

    fn scope(&self) -> &operation_protocol::RunScope {
        match self {
            Self::Serp(input) => &input.scope,
            Self::Demand(request) => request.scope(),
            Self::Research(request) => request.scope(),
        }
    }

    fn cost_cap(&self) -> u64 {
        match self {
            Self::Serp(input) => input.max_cost_usd_micros,
            Self::Demand(request) => request.max_cost_usd_micros(),
            Self::Research(request) => request.max_cost_usd_micros(),
        }
    }

    fn contract(&self) -> operation_protocol::OperationContract {
        match self {
            Self::Serp(_) => DataForSeoGoogleOrganicSearchV2::contract(),
            Self::Demand(request) => request.contract(),
            Self::Research(request) => match request.as_ref() {
                ResearchTaskRequest::Competitors(_) => DiscoverCompetitorDomainsV1::contract(),
                ResearchTaskRequest::Backlinks(_) => ReadBacklinksSummaryV1::contract(),
            },
        }
    }

    fn input_port(&self) -> &'static str {
        match self {
            Self::Serp(_) => INPUT_PORT,
            Self::Demand(_) | Self::Research(_) => "input",
        }
    }

    fn ensure_mode(&self, mode: OwnerMode) -> Result<()> {
        ensure!(
            matches!(self, Self::Serp(_)) || mode == OwnerMode::Paid,
            "DataForSEO Demand and Research require paid owner mode"
        );
        Ok(())
    }
}

fn is_demand_operation(operation: &operation_protocol::OperationRef) -> bool {
    operation == &DiscoverKeywordIdeasV1::contract().reference
        || operation == &QueryKeywordMetricsV1::contract().reference
}

fn is_research_operation(operation: &operation_protocol::OperationRef) -> bool {
    operation == &DiscoverCompetitorDomainsV1::contract().reference
        || operation == &ReadBacklinksSummaryV1::contract().reference
}

fn research_validation_failure(error: ResearchFailureV1) -> WorkflowTermination {
    let message = format!(
        "{} {}",
        error,
        serde_json::to_string(&error).expect("closed Research failure DTO")
    );
    WorkflowTermination::failed_application(ApplicationFailure::non_retryable(
        std::io::Error::other(message),
    ))
}

fn demand_validation_failure(error: DemandFailureV1) -> WorkflowTermination {
    let message = format!(
        "{} {}",
        error,
        serde_json::to_string(&error).expect("closed Demand failure DTO")
    );
    WorkflowTermination::failed_application(ApplicationFailure::non_retryable(
        std::io::Error::other(message),
    ))
}

fn validation_failure(error: DataForSeoContractError) -> WorkflowTermination {
    WorkflowTermination::failed_application(ApplicationFailure::non_retryable(
        std::io::Error::other(format!(
            "DataForSEO typed owner validation: {}",
            typed_failure_message(error)
        )),
    ))
}

fn validate_owner_request(request: &OwnerValidationRequestV1) -> Result<OwnerValidationResultV1> {
    if is_demand_operation(&request.operation) {
        Ok(validate_demand_owner_request(request)?)
    } else if is_research_operation(&request.operation) {
        Ok(validate_research_owner_request(request)?)
    } else {
        Ok(validate_dataforseo_owner_request(request)?)
    }
}

fn probe_options() -> ActivityOptions {
    let mut options = ActivityOptions::start_to_close_timeout(Duration::from_secs(15));
    options.close_timeouts = ActivityCloseTimeouts::ScheduleAndStartToClose {
        schedule_to_close: Duration::from_secs(300),
        start_to_close: Duration::from_secs(15),
    };
    options.task_queue = Some(DATAFORSEO_ACTIVITY_QUEUE_V1.to_owned());
    options
}

fn stub_effect_options() -> ActivityOptions {
    // A Worker may die after the durable POST task ID is committed but while
    // GET is in flight. Bound each Activity attempt so Temporal can dispatch
    // a new attempt to a restarted Worker. The SQL 'posted' marker guarantees
    // every such replay is GET-only; an uncertain POST can never repeat.
    let mut options = ActivityOptions::start_to_close_timeout(Duration::from_secs(20));
    options.close_timeouts = ActivityCloseTimeouts::ScheduleAndStartToClose {
        schedule_to_close: Duration::from_secs(300),
        start_to_close: Duration::from_secs(20),
    };
    options.task_queue = Some(DATAFORSEO_ACTIVITY_QUEUE_V1.to_owned());
    options
}

fn demand_activity_options() -> ActivityOptions {
    let mut options = paid_activity_options(true);
    // Standard Keywords Data normally completes in 1–3 hours. Temporal owns
    // retries of the existing task ID, not another paid POST or an in-process
    // sleep. Preserve the existing SERP activity options for its Histories.
    options.close_timeouts = ActivityCloseTimeouts::ScheduleAndStartToClose {
        schedule_to_close: Duration::from_secs(6 * 60 * 60),
        start_to_close: Duration::from_secs(120),
    };
    options
}

fn research_activity_options() -> ActivityOptions {
    let mut options = paid_activity_options(true);
    options.close_timeouts = ActivityCloseTimeouts::ScheduleAndStartToClose {
        schedule_to_close: Duration::from_secs(900),
        start_to_close: Duration::from_secs(120),
    };
    options
}

fn paid_activity_options(effect: bool) -> ActivityOptions {
    let mut options = probe_options();
    if effect {
        // POST and GET each have an 18-second HTTP limit. A pending GET
        // is retryable, but the committed paid ledger forbids another POST.
        options.close_timeouts = ActivityCloseTimeouts::ScheduleAndStartToClose {
            schedule_to_close: Duration::from_secs(900),
            start_to_close: Duration::from_secs(60),
        };
    }
    options.task_queue = Some(PAID_ACTIVITY_QUEUE.to_owned());
    options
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
        let request = ctx.state(|state| state.request.clone());
        if is_demand_operation(&request.operation) {
            validate_demand_owner_request(&request).map_err(demand_validation_failure)
        } else if is_research_operation(&request.operation) {
            validate_research_owner_request(&request).map_err(research_validation_failure)
        } else {
            validate_dataforseo_owner_request(&request).map_err(validation_failure)
        }
    }
}

#[workflow]
struct AlegriaOwnerOperationV1Workflow {
    immutable_invocation: OwnerInvocationV1,
    wakeup_count: u64,
    paid_wakeup_count: u64,
}

#[workflow_methods]
impl AlegriaOwnerOperationV1Workflow {
    #[init]
    fn new(_ctx: &WorkflowContextView, invocation: OwnerInvocationV1) -> Self {
        Self {
            immutable_invocation: invocation,
            wakeup_count: 0,
            paid_wakeup_count: 0,
        }
    }

    #[run]
    async fn run(ctx: &mut WorkflowContext<Self>) -> WorkflowResult<OwnerResultV1> {
        let invocation = ctx.state(|state| state.immutable_invocation.clone());
        let demand = is_demand_operation(&invocation.checked_dispatch.operation);
        if demand {
            DemandTaskRequest::from_invocation(&invocation).map_err(demand_validation_failure)?;
        } else {
            verify_dataforseo_owner_invocation(&invocation).map_err(validation_failure)?;
        }
        // An arbitrary Signal is NEVER admission. It merely wakes the read-
        // only SQL probe, which must find a separately History-attested row.
        let mut observed = 0;
        let mut observed_paid = 0;
        loop {
            let previous = observed;
            let previous_paid = observed_paid;
            ctx.wait_condition(move |state| {
                state.wakeup_count > previous || state.paid_wakeup_count > previous_paid
            })
            .await?;
            let paid_count = ctx.state(|state| state.paid_wakeup_count);
            if paid_count > observed_paid {
                observed_paid = paid_count;
                let admitted: bool = ctx
                    .start_activity(
                        DataForSeoActivities::check_paid_operator_admission_v2,
                        invocation.clone(),
                        paid_activity_options(false),
                    )
                    .await?;
                if admitted {
                    return Ok(ctx
                        .start_activity(
                            DataForSeoActivities::materialize_admitted_paid_v2,
                            invocation,
                            if demand {
                                demand_activity_options()
                            } else {
                                paid_activity_options(true)
                            },
                        )
                        .await?);
                }
            }
            let stub_count = ctx.state(|state| state.wakeup_count);
            if stub_count <= observed {
                continue;
            }
            observed = stub_count;
            if demand {
                continue;
            }
            let admitted: bool = ctx
                .start_activity(
                    DataForSeoActivities::check_operator_admission_v1,
                    invocation.clone(),
                    probe_options(),
                )
                .await?;
            if admitted {
                break;
            }
        }
        let receipt: OwnerResultV1 = ctx
            .start_activity(
                DataForSeoActivities::materialize_admitted_stub_v1,
                invocation,
                stub_effect_options(),
            )
            .await?;
        Ok(receipt)
    }

    #[signal(name = "operator_admission_ready_dataforseo_v1")]
    fn operator_admission_ready_dataforseo_v1(&mut self, _ctx: &mut SyncWorkflowContext<Self>) {
        self.wakeup_count = self.wakeup_count.saturating_add(1);
    }

    #[signal(name = "operator_paid_admission_ready_dataforseo_v2")]
    fn operator_paid_admission_ready_dataforseo_v2(
        &mut self,
        _ctx: &mut SyncWorkflowContext<Self>,
    ) {
        self.paid_wakeup_count = self.paid_wakeup_count.saturating_add(1);
    }
}

/// Production registers only this implementation of the native owner type.
#[workflow]
struct InstalledDataForSeoWorkflow {
    invocation: OwnerInvocationV1,
}

#[workflow_methods]
impl InstalledDataForSeoWorkflow {
    #[init]
    fn new(_ctx: &WorkflowContextView, invocation: OwnerInvocationV1) -> Self {
        Self { invocation }
    }

    #[run(name = "AlegriaOwnerOperationV1Workflow")]
    async fn run(ctx: &mut WorkflowContext<Self>) -> WorkflowResult<OwnerResultV1> {
        let invocation = ctx.state(|state| state.invocation.clone());
        let demand = is_demand_operation(&invocation.checked_dispatch.operation);
        let research = is_research_operation(&invocation.checked_dispatch.operation);
        if demand {
            DemandTaskRequest::from_invocation(&invocation).map_err(demand_validation_failure)?;
        } else if research {
            ResearchTaskRequest::from_invocation(&invocation)
                .map_err(research_validation_failure)?;
        } else {
            verify_dataforseo_owner_invocation(&invocation).map_err(validation_failure)?;
        }
        Ok(ctx
            .start_activity(
                DataForSeoActivities::materialize_installed_paid_v1,
                invocation,
                if demand {
                    demand_activity_options()
                } else if research {
                    research_activity_options()
                } else {
                    paid_activity_options(true)
                },
            )
            .await?)
    }
}

/// Clearly distinct from a provider receipt. No consumer hypothesis may
/// count this fixture as evidence, even if its typed bytes are structurally
/// valid. The same output works through the generic DAG output port.
fn offline_fixture_result(
    invocation: &OwnerInvocationV1,
    input: &DataForSeoGoogleOrganicSearchInputV2,
    task_id: &str,
    response_bytes: &[u8],
    organic_results: Vec<DataForSeoOrganicHitV1>,
) -> Result<OwnerResultV1> {
    let contract = DataForSeoGoogleOrganicSearchV2::contract();
    let output = DataForSeoGoogleOrganicSearchOutputV2 {
        schema_revision: SERP_SCHEMA_REVISION,
        target: input.target,
        source_status: DataForSeoSourceStatusV1::StubFixtureOnly,
        provider_task_id: task_id.to_owned(),
        provider_response_hash: blake3::hash(response_bytes).to_hex().to_string(),
        input_hash: blake3::hash(&serde_json::to_vec(input)?)
            .to_hex()
            .to_string(),
        provider_reported_cost_usd_micros: Some(0),
        organic_results,
    };
    validate_discovery_shape_only(&output, input)?;
    let payload = serde_json::to_vec(&output)?;
    let port = PortId::from(OUTPUT_PORT);
    Ok(OwnerResultV1 {
        dispatch_execution_key: invocation.checked_dispatch.execution_key.clone(),
        outputs: std::collections::BTreeMap::from([(
            port.clone(),
            AdmittedArtifactV1 {
                schema: contract.outputs[&port].clone(),
                scope: input.scope.clone(),
                provenance: format!(
                    "dataforseo:offline-fixture-only:{}",
                    invocation.checked_dispatch.execution_key
                ),
                payload: payload.clone(),
            },
        )]),
        receipt_bytes: payload,
    })
}

/// The worker has no DataForSEO credentials and cannot call a public URL.
/// Only explicit loopback HTTP fixtures can be contacted, with redirects
/// disabled. This preserves physical POST/GET behavior for CI without spend.
fn stub_endpoint() -> Result<Url> {
    let value = std::env::var("DATAFORSEO_STUB_BASE_URL")
        .context("offline DataForSEO owner requires a test-only loopback endpoint")?;
    let url = Url::parse(&value)?;
    validate_stub_url(&url)?;
    Ok(url)
}

fn validate_stub_url(url: &Url) -> Result<()> {
    ensure!(
        url.scheme() == "http"
            && url.host_str() == Some("127.0.0.1")
            && url.port().is_some()
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none()
            && url.username().is_empty()
            && url.password().is_none(),
        "DataForSEO fixture endpoint must be bare http://127.0.0.1:<port>/"
    );
    Ok(())
}

fn stub_task_id(value: &str) -> bool {
    value.strip_prefix("stub-serp-").is_some_and(|index| {
        !index.is_empty() && index.len() <= 8 && index.bytes().all(|b| b.is_ascii_digit())
    })
}

async fn capped_stub_json(mut response: reqwest::Response, cap: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            chunk.len() <= cap.saturating_sub(bytes.len()),
            "DataForSEO stub HTTP body exceeds owner byte cap"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

async fn stub_task_post(url: &Url, input: &DataForSeoGoogleOrganicSearchInputV2) -> Result<String> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()?;
    let response = client
        .post(url.join("v3/serp/google/organic/task_post")?)
        .json(&vec![json!({
            "keyword": input.keyword,
            "language_code": input.language_code,
            "location_code": input.location_code,
            "depth": input.depth,
            "device": input.target.device(),
            "os": input.target.os(),
            "priority": 1,
        })])
        .send()
        .await?
        .error_for_status()?;
    let bytes = capped_stub_json(response, 64 * 1024).await?;
    let receipt: Value = serde_json::from_slice(&bytes)?;
    ensure!(
        receipt["status_code"].as_i64() == Some(20000)
            && receipt["tasks"][0]["status_code"].as_i64() == Some(20100),
        "DataForSEO stub POST response is not an accepted task"
    );
    let task_id = receipt["tasks"][0]["id"]
        .as_str()
        .context("missing DataForSEO stub task ID")?;
    ensure!(stub_task_id(task_id), "unexpected non-stub task ID");
    Ok(task_id.to_owned())
}

fn typed_stub_hits(value: &Value, depth: u32) -> Result<Vec<DataForSeoOrganicHitV1>> {
    let mut organic = Vec::new();
    let mut seen_ranks = std::collections::BTreeSet::new();
    let results = value["tasks"][0]["result"]
        .as_array()
        .context("DataForSEO completed stub has no result array")?;
    for result in results {
        if let Some(items) = result["items"].as_array() {
            for item in items {
                if item["type"].as_str() != Some("organic") {
                    continue;
                }
                let rank = item["rank_absolute"]
                    .as_u64()
                    .or_else(|| item["rank_group"].as_u64())
                    .and_then(|rank| u32::try_from(rank).ok())
                    .context("DataForSEO stub organic rank missing")?;
                ensure!(
                    rank > 0 && rank <= depth,
                    "DataForSEO stub rank exceeds query depth"
                );
                ensure!(seen_ranks.insert(rank), "DataForSEO stub duplicate rank");
                let title = item["title"]
                    .as_str()
                    .context("DataForSEO stub title missing")?;
                let source_url = item["url"].as_str().context("stub URL missing")?;
                let source = Url::parse(source_url)?;
                ensure!(
                    source.scheme() == "https"
                        && source.username().is_empty()
                        && source.password().is_none()
                        && source.host_str().is_some(),
                    "stub SERP URL must be direct HTTPS without credentials"
                );
                let domain = source.host_str().unwrap_or_default().to_ascii_lowercase();
                let snippet = item["description"].as_str().unwrap_or_default();
                ensure!(
                    title.len() <= 4_096
                        && snippet.len() <= 8_192
                        && source_url.len() <= 2_048
                        && domain.len() <= 256,
                    "stub SERP organic fields exceed typed output bounds"
                );
                organic.push(DataForSeoOrganicHitV1 {
                    rank,
                    title: title.to_owned(),
                    source_url: source_url.to_owned(),
                    domain_norm: domain,
                    snippet: snippet.to_owned(),
                });
            }
        }
    }
    ensure!(
        organic.len() <= usize::try_from(depth)?,
        "stub results exceed depth"
    );
    Ok(organic)
}

async fn stub_task_get(
    url: &Url,
    task_id: &str,
    depth: u32,
) -> Result<(Vec<u8>, Vec<DataForSeoOrganicHitV1>)> {
    ensure!(stub_task_id(task_id), "invalid persisted stub task ID");
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()?;
    let path = format!("v3/serp/google/organic/task_get/advanced/{task_id}");
    let response = client
        .get(url.join(&path)?)
        .send()
        .await?
        .error_for_status()?;
    let bytes = capped_stub_json(response, 512 * 1024).await?;
    let value: Value = serde_json::from_slice(&bytes)?;
    ensure!(
        value["status_code"].as_i64() == Some(20000)
            && value["tasks"][0]["status_code"].as_i64() == Some(20000)
            && value["tasks"][0]["result"].is_array(),
        "DataForSEO stub GET did not return a completed task"
    );
    let hits = typed_stub_hits(&value, depth)?;
    Ok((bytes, hits))
}

struct InstalledAuthority {
    client: Client,
    namespace: String,
    build_id: String,
    runtime: tokio::sync::OnceCell<PaidRuntime>,
}

struct DataForSeoActivities {
    pool: Arc<PgPool>,
    paid: Option<PaidRuntime>,
    installed: Option<InstalledAuthority>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OwnerMode {
    Stub,
    Paid,
}

impl OwnerMode {
    fn from_flags(stub: bool, paid: bool) -> Result<Self> {
        match (stub, paid) {
            (true, false) => Ok(Self::Stub),
            (false, true) => Ok(Self::Paid),
            _ => anyhow::bail!("enable exactly one isolated DataForSEO owner mode"),
        }
    }

    fn activity_queue(self) -> &'static str {
        match self {
            Self::Stub => DATAFORSEO_ACTIVITY_QUEUE_V1,
            Self::Paid => PAID_ACTIVITY_QUEUE,
        }
    }

    fn lookup_sql(self) -> &'static str {
        match self {
            Self::Stub => {
                "SELECT pipeline.lookup_dataforseo_owner_admission_v1(
                    $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)"
            }
            Self::Paid => {
                "SELECT pipeline.lookup_dataforseo_paid_owner_admission_v2(
                    $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)"
            }
        }
    }
}

fn checked_activity_identity(
    ctx: &ActivityContext,
    invocation: &OwnerInvocationV1,
    mode: OwnerMode,
) -> Result<(String, String)> {
    CheckedRequest::decode(invocation)?.ensure_mode(mode)?;
    let info = ctx.info();
    let workflow_id = info
        .workflow_id
        .clone()
        .context("missing DataForSEO child Workflow ID")?;
    let run_id = info
        .workflow_run_id
        .clone()
        .context("missing DataForSEO server Run ID")?;
    ensure!(
        info.workflow_type.as_deref() == Some(OWNER_OPERATION_CHILD_TYPE_V1)
            && info.task_queue == mode.activity_queue()
            && invocation.parent.workflow_id
                == operation_dag_parent_workflow_id_v2(&invocation.checked_dispatch.scope.run_id)
            && workflow_id
                == owner_child_workflow_id_v2(&invocation.checked_dispatch.execution_key),
        "DataForSEO Activity does not belong to admitted V2 owner Child"
    );
    Ok((workflow_id, run_id))
}

impl DataForSeoActivities {
    /// All 12 fields are compared by the independently issued SQL admission.
    /// A user cannot mint admission by choosing an arbitrary tenant or UUID.
    async fn admitted_id(
        &self,
        ctx: &ActivityContext,
        invocation: &OwnerInvocationV1,
        mode: OwnerMode,
    ) -> Result<Option<Uuid>> {
        let (child_id, child_run_id) = checked_activity_identity(ctx, invocation, mode)?;
        let dispatch = &invocation.checked_dispatch;
        let input = CheckedRequest::decode(invocation)?;
        input.ensure_mode(mode)?;
        let business_run = Uuid::parse_str(&dispatch.scope.run_id)?;
        let cap = i64::try_from(input.cost_cap())?;
        let hash = blake3::hash(&invocation.command_bytes).to_hex().to_string();
        let admission: Option<Uuid> = sqlx::query_scalar(mode.lookup_sql())
            .bind(&dispatch.scope.tenant_id)
            .bind(business_run)
            .bind(dispatch.plan_hash.as_str())
            .bind(dispatch.instance.as_str())
            .bind(&invocation.parent.workflow_id)
            .bind(&invocation.parent.run_id)
            .bind(&child_id)
            .bind(&child_run_id)
            .bind(&dispatch.execution_key)
            .bind(hash)
            .bind(&dispatch.input_hash)
            .bind(cap)
            .fetch_one(&*self.pool)
            .await?;
        Ok(admission)
    }
}

fn paid_activity_error(error: PaidFailure) -> ActivityError {
    use operation_protocol::owner_failure_diagnostic::PublicOwnerFailure;

    let message = error.temporal_message();
    if error.retryable() {
        ActivityError::application(ApplicationFailure::new(std::io::Error::other(message)))
    } else {
        non_retryable(message)
    }
}

#[activities]
impl DataForSeoActivities {
    #[activity]
    async fn materialize_installed_paid_v1(
        self: Arc<Self>,
        ctx: ActivityContext,
        invocation: OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        let authority = self
            .installed
            .as_ref()
            .ok_or_else(|| non_retryable("installed paid Activity forbidden on fixture owner"))?;
        let demand = is_demand_operation(&invocation.checked_dispatch.operation);
        let research = is_research_operation(&invocation.checked_dispatch.operation);
        let (child_id, child_run) =
            checked_activity_identity(&ctx, &invocation, OwnerMode::Paid)
                .map_err(|_| paid_activity_error(PaidFailure::AdmissionDenied))?;
        let admission = operator::admit_installed(
            &authority.client,
            &authority.namespace,
            &authority.build_id,
            &self.pool,
            &invocation,
            child_id,
            child_run,
        )
        .await
        .map_err(|error| match error.downcast::<sqlx::Error>() {
            Ok(sql) => paid_activity_error(paid_runtime::paid_failure_from_sql(sql)),
            Err(error) => {
                eprintln!("DataForSEO exact History admission denied: {error:#}");
                paid_activity_error(PaidFailure::AdmissionDenied)
            }
        })?;
        // Never load provider credentials before the exact policy and spend
        // gate. Missing configuration is a typed failure, not a fake result.
        let paid = authority
            .runtime
            .get_or_try_init(|| async { build_paid_runtime(&self.pool) })
            .await
            .map_err(|error| {
                eprintln!("DataForSEO provider configuration unavailable: {error:#}");
                paid_activity_error(PaidFailure::ProviderUnavailable)
            })?;
        let result = if demand {
            paid.execute_demand(admission, &invocation).await
        } else if research {
            let quote = research_quote(&invocation.checked_dispatch.operation)
                .map_err(|_| paid_activity_error(PaidFailure::BudgetDenied))?;
            paid.execute_research(admission, &invocation, quote).await
        } else {
            paid.execute(admission, &invocation).await
        };
        result.map_err(paid_activity_error)
    }

    #[activity]
    async fn check_paid_operator_admission_v2(
        self: Arc<Self>,
        ctx: ActivityContext,
        invocation: OwnerInvocationV1,
    ) -> Result<bool, ActivityError> {
        if self.paid.is_none() || self.installed.is_some() {
            return Err(non_retryable("legacy paid admission is fixture-only"));
        }
        self.admitted_id(&ctx, &invocation, OwnerMode::Paid)
            .await
            .map(|value| value.is_some())
            .map_err(admission_probe_error)
    }

    #[activity]
    async fn materialize_admitted_paid_v2(
        self: Arc<Self>,
        ctx: ActivityContext,
        invocation: OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        if self.installed.is_some() {
            return Err(non_retryable("legacy paid Activity is fixture-only"));
        }
        let paid = self
            .paid
            .as_ref()
            .ok_or_else(|| non_retryable("paid Activity forbidden on fixture owner"))?;
        let admission = self
            .admitted_id(&ctx, &invocation, OwnerMode::Paid)
            .await
            .map_err(admission_probe_error)?
            .ok_or_else(|| paid_activity_error(PaidFailure::AdmissionDenied))?;
        let demand = is_demand_operation(&invocation.checked_dispatch.operation);
        let result = if demand {
            paid.execute_demand(admission, &invocation).await
        } else {
            paid.execute(admission, &invocation).await
        };
        result.map_err(paid_activity_error)
    }

    #[activity]
    async fn check_operator_admission_v1(
        self: Arc<Self>,
        ctx: ActivityContext,
        invocation: OwnerInvocationV1,
    ) -> Result<bool, ActivityError> {
        tokio::time::sleep(Duration::from_secs(1)).await;
        if self.paid.is_some() || self.installed.is_some() {
            return Err(non_retryable("fixture Activity forbidden on paid owner"));
        }
        self.admitted_id(&ctx, &invocation, OwnerMode::Stub)
            .await
            .map(|value| value.is_some())
            .map_err(admission_probe_error)
    }

    #[activity]
    async fn materialize_admitted_stub_v1(
        self: Arc<Self>,
        ctx: ActivityContext,
        invocation: OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        if self.paid.is_some() || self.installed.is_some() {
            return Err(non_retryable("fixture Activity forbidden on paid owner"));
        }
        let admission = self
            .admitted_id(&ctx, &invocation, OwnerMode::Stub)
            .await
            .map_err(admission_probe_error)?
            .ok_or_else(|| non_retryable("missing independently issued DataForSEO admission"))?;
        let dispatch_key = &invocation.checked_dispatch.execution_key;
        let input = verify_dataforseo_owner_invocation(&invocation).map_err(non_retryable)?;
        let cap = i64::try_from(input.max_cost_usd_micros).map_err(non_retryable)?;
        // SQL transaction claims the exact event BEFORE any effect. A crash
        // before confirm leaves 'uncertain': no automatic second attempt.
        let state: String =
            sqlx::query_scalar("SELECT pipeline.begin_dataforseo_owner_v1($1,$2,$3,$4)")
                .bind(admission)
                .bind(&invocation.command_bytes)
                .bind(dispatch_key)
                .bind(cap)
                .fetch_one(&*self.pool)
                .await
                .map_err(non_retryable)?;
        match state.as_str() {
            "started" => {
                // A paid POST path does NOT exist. A real local stub POST
                // starts only after the durable SQL pre-claim committed.
                let endpoint = stub_endpoint().map_err(non_retryable)?;
                let task_id = stub_task_post(&endpoint, &input)
                    .await
                    .map_err(non_retryable)?;
                let recorded: bool = sqlx::query_scalar(
                    "SELECT pipeline.record_stub_dataforseo_task_v1($1,$2,$3,$4)",
                )
                .bind(admission)
                .bind(&invocation.command_bytes)
                .bind(dispatch_key)
                .bind(&task_id)
                .fetch_one(&*self.pool)
                .await
                .map_err(non_retryable)?;
                if !recorded {
                    return Err(non_retryable(
                        "DataForSEO stub task ID was not durably recorded",
                    ));
                }
                self.complete_posted_stub(&invocation, admission, &input, &task_id)
                    .await
            }
            "posted" => {
                let task_id: Option<String> =
                    sqlx::query_scalar("SELECT pipeline.lookup_stub_dataforseo_task_v1($1,$2,$3)")
                        .bind(admission)
                        .bind(&invocation.command_bytes)
                        .bind(dispatch_key)
                        .fetch_one(&*self.pool)
                        .await
                        .map_err(non_retryable)?;
                let task_id =
                    task_id.ok_or_else(|| non_retryable("missing posted stub task ID"))?;
                self.complete_posted_stub(&invocation, admission, &input, &task_id)
                    .await
            }
            "confirmed" => {
                let bytes: Option<Vec<u8>> = sqlx::query_scalar(
                    "SELECT pipeline.read_confirmed_dataforseo_owner_receipt_v1($1,$2,$3)",
                )
                .bind(admission)
                .bind(&invocation.command_bytes)
                .bind(dispatch_key)
                .fetch_one(&*self.pool)
                .await
                .map_err(non_retryable)?;
                let bytes = bytes.ok_or_else(|| non_retryable("missing durable owner receipt"))?;
                let result: OwnerResultV1 =
                    serde_json::from_slice(&bytes).map_err(non_retryable)?;
                let output_payload = result
                    .outputs
                    .get(&PortId::from(OUTPUT_PORT))
                    .map(|output| &output.payload);
                if result.dispatch_execution_key != *dispatch_key
                    || output_payload != Some(&result.receipt_bytes)
                {
                    return Err(non_retryable(
                        "durable DataForSEO owner receipt does not match dispatch",
                    ));
                }
                Ok(result)
            }
            "uncertain" => Err(non_retryable(
                "DataForSEO attempt state is uncertain; explicit operator reconciliation required",
            )),
            _ => Err(non_retryable("unknown DataForSEO SQL attempt state")),
        }
    }
}

impl DataForSeoActivities {
    async fn complete_posted_stub(
        &self,
        invocation: &OwnerInvocationV1,
        admission: Uuid,
        input: &DataForSeoGoogleOrganicSearchInputV2,
        task_id: &str,
    ) -> Result<OwnerResultV1, ActivityError> {
        let (response_bytes, hits) = stub_task_get(
            &stub_endpoint().map_err(non_retryable)?,
            task_id,
            input.depth,
        )
        .await
        .map_err(posted_stub_get_error)?;
        let result = offline_fixture_result(invocation, input, task_id, &response_bytes, hits)
            .map_err(non_retryable)?;
        let encoded = serde_json::to_vec(&result).map_err(non_retryable)?;
        let output = result
            .outputs
            .get(&PortId::from(OUTPUT_PORT))
            .ok_or_else(|| non_retryable("missing typed DataForSEO fixture output"))?;
        let confirmed: bool = sqlx::query_scalar(
            "SELECT pipeline.confirm_dataforseo_owner_v1(
                        $1,$2,$3,$4,$5,$6,$7)",
        )
        .bind(admission)
        .bind(&invocation.command_bytes)
        .bind(&invocation.checked_dispatch.execution_key)
        .bind(task_id)
        .bind(&output.payload)
        .bind(&encoded)
        .bind(0_i64)
        .fetch_one(&*self.pool)
        .await
        .map_err(non_retryable)?;
        if !confirmed {
            return Err(non_retryable(
                "DataForSEO stub receipt not durably confirmed",
            ));
        }
        Ok(result)
    }
}

fn database_secret_file() -> Result<String> {
    let filename = std::env::var("DATAFORSEO_OWNER_DATABASE_URL_FILE")
        .context("DataForSEO owner requires isolated PostgreSQL secret file")?;
    let path = Path::new(&filename);
    ensure!(path.is_absolute(), "database secret path must be absolute");
    let meta = std::fs::symlink_metadata(path)?;
    ensure!(
        meta.file_type().is_file(),
        "database secret must not be symlink"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            meta.permissions().mode() & 0o077 == 0,
            "secret must be 0600/0400"
        );
    }
    let value = std::fs::read_to_string(path)?
        .trim_end_matches(['\r', '\n'])
        .to_owned();
    ensure!(
        !value.is_empty() && value.trim() == value,
        "malformed DB secret"
    );
    Ok(value)
}

async fn assert_isolated_worker_role(pool: &PgPool) -> Result<()> {
    let row = sqlx::query(
        "SELECT r.rolsuper,r.rolbypassrls,
                pipeline.current_session_tenant_v1() AS tenant,
                has_table_privilege(session_user,'pipeline.dataforseo_owner_admissions_v1','INSERT') AS can_issue,
                has_table_privilege(session_user,'pipeline.dataforseo_owner_admissions_v1','SELECT') AS can_read,
                has_function_privilege(session_user,
                    'pipeline.lookup_dataforseo_owner_admission_v1(text,uuid,text,text,text,text,text,text,text,text,text,bigint)','EXECUTE') AS lookup_allowed,
                has_function_privilege(session_user,
                    'pipeline.begin_dataforseo_owner_v1(uuid,bytea,text,bigint)','EXECUTE') AS begin_allowed,
                has_function_privilege(session_user,
                    'pipeline.confirm_dataforseo_owner_v1(uuid,bytea,text,text,bytea,bytea,bigint)','EXECUTE') AS confirm_allowed,
                has_function_privilege(session_user,
                    'pipeline.record_stub_dataforseo_task_v1(uuid,bytea,text,text)','EXECUTE') AS record_allowed,
                has_function_privilege(session_user,
                    'pipeline.lookup_stub_dataforseo_task_v1(uuid,bytea,text)','EXECUTE') AS posted_allowed,
                has_function_privilege(session_user,
                    'pipeline.read_confirmed_dataforseo_owner_receipt_v1(uuid,bytea,text)','EXECUTE') AS receipt_allowed
           FROM pg_roles r WHERE r.rolname=session_user",
    )
    .fetch_one(pool)
    .await?;
    ensure!(
        !row.try_get::<bool, _>("rolsuper")?
            && !row.try_get::<bool, _>("rolbypassrls")?
            && !row.try_get::<bool, _>("can_issue")?
            && !row.try_get::<bool, _>("can_read")?
            && row.try_get::<bool, _>("lookup_allowed")?
            && row.try_get::<bool, _>("begin_allowed")?
            && row.try_get::<bool, _>("confirm_allowed")?
            && row.try_get::<bool, _>("record_allowed")?
            && row.try_get::<bool, _>("posted_allowed")?
            && row.try_get::<bool, _>("receipt_allowed")?
            && row.try_get::<Option<String>, _>("tenant")?.as_deref()
                == Some(std::env::var("DATAFORSEO_OWNER_TENANT_ID")?.as_str()),
        "DataForSEO worker must have tenant-bound function-only permissions"
    );
    Ok(())
}

async fn assert_isolated_paid_worker_role(pool: &PgPool, installed: bool) -> Result<()> {
    let tenant = std::env::var("DATAFORSEO_OWNER_TENANT_ID")?;
    let row = sqlx::query(
        "SELECT session_user=current_user AND r.rolcanlogin AND NOT r.rolinherit
                AND NOT (r.rolsuper OR r.rolbypassrls OR r.rolcreaterole
                         OR r.rolcreatedb OR r.rolreplication)
                AND NOT EXISTS (SELECT 1 FROM pg_auth_members m WHERE m.member=r.oid)
                AS isolated,
                pipeline.current_session_tenant_v1() AS tenant,
                has_function_privilege(session_user,
                    'pipeline.lookup_dataforseo_paid_owner_admission_v2(text,uuid,text,text,text,text,text,text,text,text,text,bigint)','EXECUTE') AS lookup_allowed,
                coalesce(has_function_privilege(session_user,to_regprocedure(
                    'pipeline.admit_dataforseo_installed_v1(uuid,text,bytea,text,bytea,bigint,bytea,text)'),'EXECUTE'),false) AS installed_allowed,
                has_function_privilege(session_user,
                    'pipeline.begin_dataforseo_paid_owner_v2(uuid,bytea,text,bigint)','EXECUTE') AS begin_allowed,
                has_function_privilege(session_user,
                    'pipeline.record_dataforseo_paid_task_v2(uuid,bytea,text,text,bytea,bigint)','EXECUTE') AS record_allowed,
                has_function_privilege(session_user,
                    'pipeline.read_dataforseo_paid_evidence_v2(uuid,bytea,text)','EXECUTE') AS read_allowed,
                has_function_privilege(session_user,
                    'pipeline.confirm_dataforseo_paid_owner_v2(uuid,bytea,text,text,bytea,bytea,bytea,bigint)','EXECUTE') AS confirm_allowed
           FROM pg_roles r WHERE r.rolname=session_user",
    )
    .fetch_one(pool)
    .await?;
    ensure!(
        row.try_get::<bool, _>("isolated")?
            && row.try_get::<Option<String>, _>("tenant")?.as_deref() == Some(tenant.as_str())
            && row.try_get::<bool, _>("lookup_allowed")? != installed
            && row.try_get::<bool, _>("installed_allowed")? == installed
            && row.try_get::<bool, _>("begin_allowed")?
            && row.try_get::<bool, _>("record_allowed")?
            && row.try_get::<bool, _>("read_allowed")?
            && row.try_get::<bool, _>("confirm_allowed")?,
        "paid DataForSEO requires isolated tenant-bound function-only login"
    );
    let forbidden: bool = sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT 1 FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
            WHERE n.nspname='pipeline' AND c.relkind IN ('r','p','v','m','f')
              AND (has_any_column_privilege(session_user,c.oid,'SELECT')
                OR has_any_column_privilege(session_user,c.oid,'INSERT')
                OR has_any_column_privilege(session_user,c.oid,'UPDATE')
                OR has_table_privilege(session_user,c.oid,'DELETE')
                OR has_table_privilege(session_user,c.oid,'TRUNCATE'))
        ) OR EXISTS (
            SELECT 1 FROM pg_proc p JOIN pg_namespace n ON n.oid=p.pronamespace
            WHERE n.nspname='pipeline'
              AND p.proname IN ('begin_dataforseo_owner_v1','record_stub_dataforseo_task_v1',
                'confirm_dataforseo_owner_v1','lookup_dataforseo_owner_admission_v1')
              AND has_function_privilege(session_user,p.oid,'EXECUTE')
        )",
    )
    .fetch_one(pool)
    .await?;
    ensure!(
        !forbidden,
        "paid DataForSEO login has foreign ledger capabilities"
    );
    Ok(())
}

async fn connect_client(endpoint: &str, namespace: &str) -> Result<Client> {
    let options = ConnectionOptions::new(Url::parse(endpoint)?)
        .identity(format!("alegria-dataforseo-owner:{}", std::process::id()))
        .build();
    let connection = Connection::connect(options).await?;
    Client::new(connection, ClientOptions::new(namespace).build())
        .map_err(|error| anyhow::anyhow!("{error}"))
}

// Operator-owned available period and separate verified method tariffs.
// Missing method tariff disables only new sends of that method, never a read.
fn demand_settings() -> Result<Option<DemandSettings>> {
    use dataforseo_contracts::demand_wire::{
        LIVE_TASK_MIN_USD_MICROS, STANDARD_TASK_MIN_USD_MICROS,
    };
    use dataforseo_contracts::MAX_REQUEST_COST_USD_MICROS;

    fn quote(name: &str, minimum: u64) -> Result<Option<u64>> {
        match std::env::var(name) {
            Err(std::env::VarError::NotPresent) => Ok(None),
            Ok(value) => {
                let value = value.parse::<u64>()?;
                ensure!(
                    (minimum..=MAX_REQUEST_COST_USD_MICROS).contains(&value),
                    "invalid operator-owned DataForSEO Demand tariff: {name}"
                );
                Ok(Some(value))
            }
            Err(error) => Err(error.into()),
        }
    }

    let standard_quote = quote(
        "DATAFORSEO_DEMAND_STANDARD_TASK_CEILING_USD_MICROS",
        STANDARD_TASK_MIN_USD_MICROS,
    )?;
    let live_quote = quote(
        "DATAFORSEO_DEMAND_LIVE_TASK_CEILING_USD_MICROS",
        LIVE_TASK_MIN_USD_MICROS,
    )?;
    match std::env::var("DATAFORSEO_DEMAND_AVAILABLE_PERIOD_JSON") {
        Err(std::env::VarError::NotPresent) if standard_quote.is_none() && live_quote.is_none() => {
            Ok(None)
        }
        Ok(period) => {
            let available: DemandPeriodV1 = serde_json::from_str(&period)?;
            ensure!(
                available.from.valid()
                    && available.through.valid()
                    && available.from <= available.through
                    && (standard_quote.is_some() || live_quote.is_some()),
                "invalid operator-owned DataForSEO Demand availability or missing tariffs"
            );
            Ok(Some(DemandSettings {
                available,
                standard_quote,
                live_quote,
            }))
        }
        _ => anyhow::bail!("DataForSEO Demand tariffs require confirmed availability"),
    }
}

fn research_quote(operation: &operation_protocol::OperationRef) -> Result<Option<u64>> {
    let name = if operation == &DiscoverCompetitorDomainsV1::contract().reference {
        "DATAFORSEO_COMPETITORS_TASK_CEILING_USD_MICROS"
    } else if operation == &ReadBacklinksSummaryV1::contract().reference {
        "DATAFORSEO_BACKLINKS_TASK_CEILING_USD_MICROS"
    } else {
        anyhow::bail!("unknown DataForSEO research tariff");
    };
    match std::env::var(name) {
        Err(std::env::VarError::NotPresent) => Ok(None),
        Ok(value) => {
            let quote = value.parse::<u64>()?;
            ensure!(
                (1..=dataforseo_contracts::MAX_REQUEST_COST_USD_MICROS).contains(&quote),
                "invalid operator-owned DataForSEO research tariff"
            );
            Ok(Some(quote))
        }
        Err(error) => Err(error.into()),
    }
}

fn build_paid_runtime(pool: &PgPool) -> Result<PaidRuntime> {
    let settings = access::Settings::from_env()?;
    let tariff = settings
        .tariff
        .context("paid DataForSEO requires trusted positive Standard tariff ceiling")?;
    let provider = LiveDataForSeoHttp::new(settings.credentials)?;
    Ok(PaidRuntime::new(
        pool.clone(),
        provider,
        tariff,
        settings.max_request_usd_micros,
        demand_settings()?,
    ))
}

async fn run_worker() -> Result<()> {
    let mode = OwnerMode::from_flags(
        std::env::var("ALEGRIA_ENABLE_DATAFORSEO_STUB_OWNER_V1").as_deref() == Ok("true"),
        std::env::var("ALEGRIA_ENABLE_DATAFORSEO_PAID_OWNER_V2").as_deref() == Ok("true"),
    )?;
    let legacy_fixture =
        std::env::var("ALEGRIA_DATAFORSEO_LOCAL_LEGACY_ACCEPTANCE").as_deref() == Ok("true");
    let endpoint = std::env::var("TEMPORAL_URL")?;
    let namespace = std::env::var("TEMPORAL_NAMESPACE")?;
    ensure!(
        !endpoint.is_empty() && !namespace.is_empty(),
        "explicit Temporal context required"
    );
    if legacy_fixture {
        ensure!(
            mode == OwnerMode::Paid && Url::parse(&endpoint)?.host_str() == Some("127.0.0.1"),
            "legacy paid acceptance requires isolated local test Temporal"
        );
    }
    let installed = mode == OwnerMode::Paid && !legacy_fixture;
    let build_id = if installed {
        let build = std::env::var("WORKER_BUILD_ID")?;
        verify_installed_catalog(&build)?;
        Some(build)
    } else {
        None
    };
    let pool = PgPool::connect(&database_secret_file()?).await?;
    let paid = match mode {
        OwnerMode::Stub => {
            stub_endpoint()?;
            assert_isolated_worker_role(&pool).await?;
            None
        }
        OwnerMode::Paid => {
            assert_isolated_paid_worker_role(&pool, installed).await?;
            if installed {
                None
            } else {
                Some(build_paid_runtime(&pool)?)
            }
        }
    };
    let runtime = Runtime::from_current_tokio(
        RuntimeOptions::builder()
            .build()
            .map_err(|error| anyhow::anyhow!("{error}"))?,
    )?;
    let client = connect_client(&endpoint, &namespace).await?;
    let mut command_options = WorkerOptions::new(DATAFORSEO_OWNER_QUEUE_V1).build();
    command_options.register_workflow::<AlegriaOwnerValidateV1Workflow>()?;
    if installed {
        command_options.register_workflow::<InstalledDataForSeoWorkflow>()?;
    } else {
        command_options.register_workflow::<AlegriaOwnerOperationV1Workflow>()?;
    }
    let mut command = Worker::new(&runtime, client.clone(), command_options)
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    let activities = WorkerOptions::new(mode.activity_queue())
        .register_activities(DataForSeoActivities {
            pool: Arc::new(pool),
            paid,
            installed: build_id.map(|build_id| InstalledAuthority {
                client: client.clone(),
                namespace,
                build_id,
                runtime: tokio::sync::OnceCell::new(),
            }),
        })
        .build();
    let mut effect =
        Worker::new(&runtime, client, activities).map_err(|error| anyhow::anyhow!("{error}"))?;
    tokio::try_join!(command.run(), effect.run())?;
    Ok(())
}

async fn replay_history(path: &Path, installed: bool) -> Result<()> {
    let history = WorkflowHistory::from_json(&std::fs::read(path)?)
        .map_err(|error| anyhow::anyhow!("invalid DataForSEO owner History: {error}"))?;
    let mut options = WorkflowReplayerOptions::new()
        .namespace("default".to_owned())
        .task_queue(DATAFORSEO_OWNER_QUEUE_V1.to_owned())
        .build();
    options.register_workflow::<AlegriaOwnerValidateV1Workflow>()?;
    if installed {
        options.register_workflow::<InstalledDataForSeoWorkflow>()?;
    } else {
        options.register_workflow::<AlegriaOwnerOperationV1Workflow>()?;
    }
    WorkflowReplayer::new(options)
        .map_err(|error| anyhow::anyhow!("{error}"))?
        .replay_workflow(history)
        .await
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    Ok(())
}

fn export_catalog(build: &str) -> Result<String> {
    ensure!(
        build.len() == 40
            && build.bytes().all(|byte| byte.is_ascii_hexdigit())
            && build.bytes().any(|byte| byte != b'0'),
        "DataForSEO owner requires immutable build SHA"
    );
    let mut entries = Vec::new();
    for (contract, owner_schema, input_port, scope_path) in [
        (
            DataForSeoGoogleOrganicSearchV2::contract(),
            dataforseo_contracts::dataforseo_owner_schema_v3()?,
            INPUT_PORT,
            &["scope"][..],
        ),
        (
            DiscoverKeywordIdeasV1::contract(),
            dataforseo_contracts::demand::keyword_ideas_schema_v3()?,
            "input",
            &["target", "scope"][..],
        ),
        (
            QueryKeywordMetricsV1::contract(),
            dataforseo_contracts::demand::keyword_metrics_schema_v3()?,
            "input",
            &["target", "scope"][..],
        ),
        (
            DiscoverCompetitorDomainsV1::contract(),
            dataforseo_contracts::research::competitor_domains_schema_v3()?,
            "input",
            &["scope"][..],
        ),
        (
            ReadBacklinksSummaryV1::contract(),
            dataforseo_contracts::research::backlinks_summary_schema_v3()?,
            "input",
            &["scope"][..],
        ),
    ] {
        let route = operation_protocol::PinnedOwnerRouteV1 {
            operation: contract.reference.clone(),
            owner: contract.owner.clone(),
            contract_hash: contract.fingerprint()?,
            workflow_type: OWNER_OPERATION_CHILD_TYPE_V1.into(),
            task_queue: DATAFORSEO_OWNER_QUEUE_V1.into(),
            build_id: build.into(),
        };
        let parameters: Value = serde_json::from_slice(
            &owner_schema.schema.inputs[&PortId::from(input_port)].descriptor_bytes,
        )?;
        entries.push(json!({
            "contract": contract,
            "route": route,
            "parameter_schema": parameters,
            "owner_schema": owner_schema,
            "native_effect_admission": "local_policy_v1",
            "native_command_input_port": input_port,
            "native_command_scope_path": scope_path,
        }));
    }
    Ok(serde_json::to_string(&json!({
        "schema_revision": 3,
        "entries": entries,
    }))?)
}

fn verify_installed_catalog(build: &str) -> Result<()> {
    let path = std::env::var("TEMPORAL_OPERATION_DAG_CATALOG_PATH")?;
    let bundle = trusted_owner_catalog::load_trusted_owner_bundle(Path::new(&path))?;
    let expected: Value = serde_json::from_str(&export_catalog(build)?)?;
    for entry in expected["entries"]
        .as_array()
        .context("DataForSEO compiled catalog entries missing")?
    {
        let contract: operation_protocol::OperationContract =
            serde_json::from_value(entry["contract"].clone())?;
        let route: operation_protocol::PinnedOwnerRouteV1 =
            serde_json::from_value(entry["route"].clone())?;
        let schema: operation_protocol::PinnedOwnerOperationSchemaV3 =
            serde_json::from_value(entry["owner_schema"].clone())?;
        let command_port: PortId =
            serde_json::from_value(entry["native_command_input_port"].clone())?;
        let scope_path: Vec<String> =
            serde_json::from_value(entry["native_command_scope_path"].clone())?;
        ensure!(
            bundle.routes.native_command_input(&contract.reference) == Some(&command_port)
                && bundle.routes.native_command_scope_path(&contract.reference)
                    == Some(scope_path.as_slice())
                && bundle.routes.catalog().contract(&contract.reference) == Some(&contract)
                && bundle.routes.trusted_snapshot_for([&contract.reference])? == vec![route]
                && bundle.native_start_mode(&contract.reference)
                    == Some(trusted_owner_catalog::NativeStartModeV1::InstalledPolicy),
            "installed DataForSEO owner route mismatch"
        );
        bundle.verify_caller_schema(&contract.reference, &schema)?;
    }
    Ok(())
}

/// Operator-local typed result readback. The SQL function independently
/// checks the authenticated tenant, exact command and dispatch; the reference
/// alone is not authority. No provider credentials are read on this path.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct DemandReadCommandV1 {
    schema_revision: u16,
    invocation: OwnerInvocationV1,
    archive: DemandArchiveRefV1,
    page: DemandPageRequestV1,
}

async fn read_demand_result(path: &Path) -> Result<()> {
    let bytes = std::fs::read(path)?;
    ensure!(
        !bytes.is_empty() && bytes.len() <= 2 * 1024 * 1024,
        "bounded DataForSEO Demand read request required"
    );
    let command: DemandReadCommandV1 = serde_json::from_slice(&bytes)?;
    ensure!(
        command.schema_revision == SCHEMA_REVISION,
        "unsupported DataForSEO Demand read revision"
    );
    DemandTaskRequest::from_invocation(&command.invocation)?;
    let pool = PgPool::connect(&database_secret_file()?).await?;
    let result =
        paid_runtime::read_demand_page(&pool, &command.invocation, &command.archive, command.page)
            .await?;
    println!("{}", serde_json::to_string(&result)?);
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    if let Some(arg) = args.next() {
        if arg == "--check-access" {
            let live = match args.next() {
                None => false,
                Some(flag) if flag == "--live" && args.next().is_none() => true,
                _ => anyhow::bail!("usage: temporal_dataforseo --check-access [--live]"),
            };
            match access::check(live).await {
                Ok(report) => println!("{}", serde_json::to_string(&report)?),
                Err(error) => {
                    let (code, next_step) = error.diagnostic();
                    println!(
                        "{}",
                        json!({"status":"error","code":code,"next_step":next_step})
                    );
                    std::process::exit(2);
                }
            }
            return Ok(());
        }
        if arg == "--export-trusted-catalog-v3" {
            ensure!(
                args.next().is_none(),
                "unexpected DataForSEO catalog arguments"
            );
            println!("{}", export_catalog(&std::env::var("WORKER_BUILD_ID")?)?);
            return Ok(());
        }
        ensure!(
            arg == "--replay-history"
                || arg == "--replay-fixture-history"
                || arg == "--issue-stub-admission"
                || arg == "--issue-paid-admission"
                || arg == "--read-demand-result",
            "unknown DataForSEO owner command"
        );
        let file = args
            .next()
            .context("DataForSEO command requires one file")?;
        ensure!(args.next().is_none(), "unexpected replay arguments");
        if arg == "--read-demand-result" {
            read_demand_result(Path::new(&file)).await?;
        } else if arg == "--issue-stub-admission" {
            operator::issue_from_file(Path::new(&file)).await?;
            println!("CI_TEMPORAL_DATAFORSEO_OPERATOR_ISSUED=PASS");
        } else if arg == "--issue-paid-admission" {
            operator::issue_paid_from_file(Path::new(&file)).await?;
            println!("CI_TEMPORAL_DATAFORSEO_PAID_OPERATOR_ISSUED=PASS");
        } else {
            replay_history(Path::new(&file), arg == "--replay-history").await?;
            println!("CI_TEMPORAL_DATAFORSEO_OWNER_REPLAY=PASS");
        }
        return Ok(());
    }
    run_worker().await
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::io::{Read, Write};

    pub(super) fn read_fixture_request(socket: &mut std::net::TcpStream) -> String {
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut request = Vec::new();
        let mut buffer = [0_u8; 2048];
        let header_end = loop {
            let n = socket.read(&mut buffer).expect("read fixture request");
            assert!(n > 0, "stub HTTP request must have headers");
            request.extend_from_slice(&buffer[..n]);
            assert!(request.len() < 8192, "unexpected oversized fixture request");
            if let Some(end) = request.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
                break end + 4;
            }
        };
        let headers = String::from_utf8_lossy(&request[..header_end]);
        let content_length = headers
            .lines()
            .find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .and_then(|value| value.trim().parse::<usize>().ok())
            })
            .unwrap_or(0);
        while request.len() - header_end < content_length {
            let n = socket.read(&mut buffer).expect("read fixture request body");
            assert!(n > 0, "incomplete fixture request body");
            request.extend_from_slice(&buffer[..n]);
            assert!(
                request.len() < 8192,
                "unexpected oversized fixture request body"
            );
        }
        String::from_utf8(request).expect("fixture HTTP request is UTF-8")
    }

    #[test]
    fn installed_catalog_declares_all_five_paid_operations() {
        let catalog: Value =
            serde_json::from_str(&export_catalog(&"a".repeat(40)).unwrap()).unwrap();
        let entries = catalog["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 5);
        assert!(entries
            .iter()
            .all(|entry| entry["native_effect_admission"] == "local_policy_v1"));
    }

    #[tokio::test]
    async fn physical_stub_post_then_retry_get_never_posts_twice() {
        // Exercises real loopback POST/GET bytes, including a transient GET
        // failure. This is intentionally NOT a Temporal/SQL admission test;
        // those boundaries have independent physical suites.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let serving = std::thread::spawn(move || {
            let post_response =
                r#"{"status_code":20000,"tasks":[{"status_code":20100,"id":"stub-serp-7"}]}"#;
            let get_response = r#"{"status_code":20000,"tasks":[{"status_code":20000,"result":[{"items":[{"type":"organic","rank_absolute":1,"title":"Fixture page","url":"https://example.org/kitchens","description":"Fixture only"}]}]}]}"#;
            let mut observed = Vec::new();
            for (status, body) in [
                ("200 OK", post_response),
                ("503 Service Unavailable", ""),
                ("200 OK", get_response),
            ] {
                let (mut socket, peer) = listener.accept().unwrap();
                assert!(peer.ip().is_loopback(), "only loopback fixture accepted");
                observed.push(read_fixture_request(&mut socket));
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(response.as_bytes()).unwrap();
            }
            observed
        });

        let input = DataForSeoGoogleOrganicSearchInputV2 {
            schema_revision: SERP_SCHEMA_REVISION,
            scope: operation_protocol::RunScope {
                tenant_id: "fixture-tenant".into(),
                run_id: "123e4567-e89b-42d3-a456-426614174000".into(),
            },
            keyword: "custom kitchens customer problems".into(),
            language_code: "en".into(),
            location_code: 2840,
            depth: 5,
            target: dataforseo_contracts::serp_target::SerpTarget::Desktop(
                dataforseo_contracts::serp_target::DesktopOs::Windows,
            ),
            max_cost_usd_micros: 100_000,
        };
        let endpoint = Url::parse(&format!("http://{address}/")).unwrap();
        validate_stub_url(&endpoint).unwrap();
        let task_id = stub_task_post(&endpoint, &input)
            .await
            .expect("fixture accepts one POST");
        assert_eq!(task_id, "stub-serp-7");

        let first_get = stub_task_get(&endpoint, &task_id, input.depth)
            .await
            .expect_err("first GET is transiently unavailable");
        assert!(
            retryable_posted_get(&first_get),
            "only the posted GET is retryable after the durable task ID"
        );
        let (response_bytes, hits) = stub_task_get(&endpoint, &task_id, input.depth)
            .await
            .expect("GET-only resume recovers the fixture");
        assert!(!response_bytes.is_empty());
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].source_url, "https://example.org/kitchens");

        let requests = serving.join().expect("fixture server completed");
        assert_eq!(requests.len(), 3);
        assert_eq!(
            requests
                .iter()
                .filter(|request| request.starts_with("POST "))
                .count(),
            1,
            "GET recovery must never duplicate the task-creating POST"
        );
        assert!(requests[0].starts_with("POST /v3/serp/google/organic/task_post HTTP/1.1"));
        assert!(requests[0].contains("custom kitchens customer problems"));
        for request in &requests[1..] {
            assert!(request
                .starts_with("GET /v3/serp/google/organic/task_get/advanced/stub-serp-7 HTTP/1.1"));
        }
        for request in requests {
            assert!(
                !request.to_ascii_lowercase().contains("authorization:"),
                "offline stub must never send provider credentials"
            );
        }
    }

    #[tokio::test]
    async fn accepted_stub_post_with_lost_response_is_ambiguous_not_replayed() {
        // A server may have accepted task creation while the reply is lost.
        // The Activity's surrounding SQL preclaim must remain `uncertain`;
        // the HTTP function itself must not retry this unsafe POST.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let serving = std::thread::spawn(move || {
            let (mut socket, peer) = listener.accept().unwrap();
            assert!(peer.ip().is_loopback());
            let request = read_fixture_request(&mut socket);
            socket
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 4096\r\nConnection: close\r\n\r\n{\"status_code\":20000",
                )
                .unwrap();
            request
        });
        let input = DataForSeoGoogleOrganicSearchInputV2 {
            schema_revision: SERP_SCHEMA_REVISION,
            scope: operation_protocol::RunScope {
                tenant_id: "fixture-tenant".into(),
                run_id: "123e4567-e89b-42d3-a456-426614174000".into(),
            },
            keyword: "made-to-order kitchens".into(),
            language_code: "en".into(),
            location_code: 2840,
            depth: 5,
            target: dataforseo_contracts::serp_target::SerpTarget::Desktop(
                dataforseo_contracts::serp_target::DesktopOs::Windows,
            ),
            max_cost_usd_micros: 100_000,
        };
        let endpoint = Url::parse(&format!("http://{address}/")).unwrap();
        let _lost_reply = stub_task_post(&endpoint, &input)
            .await
            .expect_err("lost POST receipt is an unknown outcome, not success");
        // The actual error variant is transport-version dependent. The
        // important invariant is fail-closed: no task ID and no second POST.
        let request = serving.join().unwrap();
        assert!(request.starts_with("POST /v3/serp/google/organic/task_post HTTP/1.1"));
        assert!(request.contains("made-to-order kitchens"));
        assert!(!request.to_ascii_lowercase().contains("authorization:"));
    }

    async fn stub_get_status_error(status: &str) -> anyhow::Error {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")
            .expect("bind disposable local-only GET test listener");
        let address = listener.local_addr().unwrap();
        let response =
            format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        let serving = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            assert!(read_fixture_request(&mut socket).starts_with("GET /v3/serp/"));
            socket.write_all(response.as_bytes()).unwrap();
        });
        let url = format!("http://{address}/v3/serp/google/organic/task_get/advanced/stub-serp-1");
        let error = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap()
            .get(url)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .expect_err("test server must return an HTTP status error");
        serving.join().unwrap();
        error.into()
    }

    #[tokio::test]
    async fn only_transient_posted_task_get_failures_may_retry() {
        for status in ["429 Too Many Requests", "503 Service Unavailable"] {
            let error = stub_get_status_error(status).await;
            assert!(
                retryable_posted_get(&error),
                "{status} must allow GET-only retry"
            );
        }
        for status in ["400 Bad Request", "401 Unauthorized", "404 Not Found"] {
            let error = stub_get_status_error(status).await;
            assert!(
                !retryable_posted_get(&error),
                "{status} must not mask a permanent provider error"
            );
        }
        let malformed: anyhow::Error = serde_json::from_slice::<Value>(b"not-json")
            .expect_err("malformed response")
            .into();
        assert!(
            !retryable_posted_get(&malformed),
            "invalid content cannot cause unlimited GET retries"
        );
    }

    #[tokio::test]
    async fn interrupted_posted_task_get_body_may_retry_without_new_post() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let serving = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            assert!(read_fixture_request(&mut socket).starts_with("GET /v3/serp/"));
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\n{}")
                .unwrap();
        });
        let url = format!("http://{address}/v3/serp/google/organic/task_get/advanced/stub-serp-1");
        let error = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(url)
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .expect_err("incomplete GET response body must fail");
        serving.join().unwrap();
        assert!(
            retryable_posted_get(&error.into()),
            "incomplete GET bytes may be retried read-only, regardless of transport error category"
        );
    }

    #[test]
    fn stub_network_path_rejects_live_endpoint_or_redirect_targets() {
        for rejected in [
            "https://api.dataforseo.com/",
            "http://api.dataforseo.com:80/",
            "http://localhost:1234/",
            "http://10.0.0.1:1234/",
            "http://127.0.0.1:1234/other",
            "http://user:pass@127.0.0.1:1234/",
            "http://127.0.0.1:1234/?provider=real",
        ] {
            assert!(
                validate_stub_url(&Url::parse(rejected).unwrap()).is_err(),
                "{rejected}"
            );
        }
        assert!(validate_stub_url(&Url::parse("http://127.0.0.1:1234/").unwrap()).is_ok());
    }

    #[test]
    fn typed_stub_items_preserve_structural_discovery_but_not_authenticity() {
        let input = json!({"tasks":[{"result":[{"items":[{
            "type":"organic", "rank_absolute":1, "title":"Fixture page",
            "url":"https://example.org/resource", "description":"Fixture snippet"
        }]}]}]});
        let hits = typed_stub_hits(&input, 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].domain_norm, "example.org");
        assert!(typed_stub_hits(&input, 0).is_err());
    }

    #[test]
    fn fixture_is_never_labeled_as_real_provider_source() {
        let serde = serde_json::to_string(&DataForSeoSourceStatusV1::StubFixtureOnly).unwrap();
        assert_eq!(serde, "\"stub_fixture_only\"");
        assert_ne!(serde, "\"serp_discovery_only\"");
    }

    #[test]
    fn fixture_and_paid_activity_lanes_are_distinct() {
        assert!(OwnerMode::from_flags(false, false).is_err());
        assert!(OwnerMode::from_flags(true, true).is_err());
        assert_eq!(OwnerMode::from_flags(true, false).unwrap(), OwnerMode::Stub);
        assert_eq!(OwnerMode::from_flags(false, true).unwrap(), OwnerMode::Paid);
        assert_ne!(
            OwnerMode::Stub.activity_queue(),
            OwnerMode::Paid.activity_queue()
        );
        assert_ne!(OwnerMode::Stub.lookup_sql(), OwnerMode::Paid.lookup_sql());
        assert_eq!(
            paid_activity_options(true).task_queue.as_deref(),
            Some(PAID_ACTIVITY_QUEUE)
        );
        assert_eq!(
            demand_activity_options().task_queue.as_deref(),
            Some(PAID_ACTIVITY_QUEUE)
        );
        assert_ne!(DATAFORSEO_OWNER_QUEUE_V1, INPUT_PORT);
        assert!(DATAFORSEO_ACTIVITY_QUEUE_V1.contains("dataforseo"));
        assert_eq!(
            operation_protocol::OWNER_VALIDATION_CHILD_TYPE_V1,
            "AlegriaOwnerValidateV1Workflow"
        );
    }
}
