//! Native Temporal Schedule adapter in the existing authenticated command
//! process. The default orchestrator remains provider- and SQL-free. The
//! private Schedule worker receives only sealed definitions, attests each
//! firing from Temporal, and calls the ordinary policy-bound execution.
use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{ensure, Context, Result};
use futures_util::StreamExt;
use operation_protocol::{
    operation_dag_parent_workflow_id_v2, owner_content_hash,
    scheduled_recipe::{
        InstalledScheduleV1, ScheduleTimingV1, ScheduledRecipeV1, SignedScheduleV1,
    },
    InlinePureRecipe, InlinePureSource, OperationDagReceiptV1, OperationDagRunV6,
    OperationInstanceId, OperationRef, PortId, DAG_MAX_INPUT_BYTES, OPERATION_DAG_PARENT_QUEUE_V2,
    OPERATION_DAG_PARENT_TYPE_V2,
};
use serde::{Deserialize, Serialize};
use temporalio_client::{
    grpc::WorkflowService,
    schedules::{
        CreateScheduleOptions, ScheduleAction, ScheduleDescription, ScheduleDescriptionAction,
        ScheduleIntervalSpec, ScheduleOverlapPolicy, ScheduleSpec,
    },
    Client, UntypedWorkflow, WorkflowExecutionInfo, WorkflowFetchHistoryOptions,
};
use temporalio_common::{
    data_converters::{PayloadConverter, RawValue},
    protos::temporal::api::{
        enums::v1::ScheduleOverlapPolicy as ProtoScheduleOverlapPolicy,
        history::v1::history_event::Attributes, schedule::v1::schedule_action::Action,
        workflowservice::v1::UpdateScheduleRequest,
    },
    WorkflowDefinition,
};
use temporalio_macros::{activities, workflow, workflow_methods};
use temporalio_sdk::{
    activities::{ActivityContext, ActivityError},
    runtime::RuntimeOptions,
    ActivityOptions, ApplicationFailure, ChildWorkflowOptions, ParentClosePolicy, Runtime, Worker,
    WorkerOptions, WorkflowContext, WorkflowContextView, WorkflowIdReusePolicy, WorkflowResult,
    WorkflowTermination,
};
use tokio::time::timeout;

use crate::{
    direct_pure,
    native_policy::NativePolicy,
    pure_application::{self, PureRequest, RequestId, TenantId},
};

pub(super) const QUEUE: &str = "alegria-native-schedule-v1";
const WORKFLOW: &str = "AlegriaScheduledRecipeV1Workflow";

fn at(seconds: i64) -> Result<SystemTime> {
    let seconds = u64::try_from(seconds)?;
    UNIX_EPOCH
        .checked_add(Duration::from_secs(seconds))
        .context("schedule timestamp out of range")
}

fn seconds(time: SystemTime) -> Result<i64> {
    let duration = time.duration_since(UNIX_EPOCH)?;
    ensure!(duration.subsec_nanos() == 0, "unexpected schedule jitter");
    Ok(i64::try_from(duration.as_secs())?)
}

fn spec(timing: &ScheduleTimingV1) -> Result<ScheduleSpec> {
    timing.validate()?;
    Ok(match timing {
        ScheduleTimingV1::Once { at_utc_seconds } => {
            // A closed one-second-resolution time window contains exactly
            // one matching instant; this is not a recurring cadence.
            let instant = at(*at_utc_seconds)?;
            ScheduleSpec::builder()
                .intervals(vec![ScheduleIntervalSpec::new(
                    Duration::from_secs(1),
                    None,
                )])
                .start_time(instant)
                .end_time(instant)
                .build()
        }
        ScheduleTimingV1::Interval {
            first_at_utc_seconds,
            every_seconds,
            last_at_utc_seconds,
        } => {
            let every = Duration::from_secs(u64::try_from(*every_seconds)?);
            let phase = Duration::from_secs(u64::try_from(*first_at_utc_seconds % *every_seconds)?);
            ScheduleSpec::builder()
                .intervals(vec![ScheduleIntervalSpec::new(every, Some(phase))])
                .start_time(at(*first_at_utc_seconds)?)
                .maybe_end_time(last_at_utc_seconds.map(at).transpose()?)
                .build()
        }
        ScheduleTimingV1::Calendar {
            cron,
            time_zone,
            not_before_utc_seconds,
            not_after_utc_seconds,
        } => {
            // Timezone has a single authoritative field. Do not let a
            // cron TZ override or @every silently change its meaning.
            ensure!(
                (5..=7).contains(&cron.split_ascii_whitespace().count())
                    && !cron.contains('=')
                    && !cron.contains('@'),
                "calendar requires a plain five-to-seven-field cron expression"
            );
            ScheduleSpec::builder()
                .cron_strings(vec![cron.clone()])
                .timezone_name(time_zone.clone())
                .start_time(at(*not_before_utc_seconds)?)
                .maybe_end_time(not_after_utc_seconds.map(at).transpose()?)
                .build()
        }
    })
}

fn schedule_id(tenant: &TenantId, request: &RequestId, policy: &NativePolicy) -> Result<String> {
    let (context, principal) = policy.schedule_identity()?;
    let scope = serde_json::to_vec(&(tenant.as_str(), context, principal))?;
    Ok(format!(
        "alegria-schedule-v1-{}-{}",
        owner_content_hash(&scope),
        request.as_str()
    ))
}

fn decode_definition(bytes: &[u8]) -> Result<SignedScheduleV1> {
    ensure!(
        !bytes.is_empty() && bytes.len() <= DAG_MAX_INPUT_BYTES,
        "schedule payload exceeds input budget"
    );
    let value = operation_protocol::decode_unique_schema_json(bytes)?;
    Ok(SignedScheduleV1::deserialize(value)?)
}

fn verify_definition(
    signed: &SignedScheduleV1,
    tenant: &TenantId,
    request: &RequestId,
    policy: &NativePolicy,
    key: &[u8; 32],
) -> Result<()> {
    signed.verify(key).map_err(anyhow::Error::msg)?;
    let (context, principal) = policy.schedule_identity()?;
    let definition = &signed.definition;
    ensure!(
        definition.request_id == request.as_str()
            && definition.tenant_id == tenant.as_str()
            && definition.context_key == context
            && definition.principal_id == principal,
        "schedule installation identity differs"
    );
    Ok(())
}

// The server must retain the explicitly selected non-overlap policy.
fn require_skip_policy(policy: Option<i32>) -> Result<()> {
    ensure!(
        policy == Some(ProtoScheduleOverlapPolicy::Skip as i32),
        "schedule overlap policy differs"
    );
    Ok(())
}

fn verify_overlap_policy(description: &ScheduleDescription) -> Result<()> {
    let policy = description
        .raw()
        .schedule
        .as_ref()
        .and_then(|schedule| schedule.policies.as_ref())
        .map(|policies| policies.overlap_policy);
    require_skip_policy(policy)
}

fn read_definition(
    description: &ScheduleDescription,
    id: &str,
    tenant: &TenantId,
    request: &RequestId,
    policy: &NativePolicy,
    key: &[u8; 32],
) -> Result<SignedScheduleV1> {
    let ScheduleDescriptionAction::StartWorkflow(action) = description.action() else {
        anyhow::bail!("unexpected schedule action");
    };
    ensure!(
        action.workflow_type() == WORKFLOW
            && action.task_queue() == QUEUE
            && action.workflow_id() == id,
        "schedule workflow route differs"
    );
    let args = action.raw_args().context("schedule action input missing")?;
    let [arg] = args else {
        anyhow::bail!("schedule action requires exactly one input");
    };
    let signed = decode_definition(&arg.data)?;
    verify_definition(&signed, tenant, request, policy, key)?;
    Ok(signed)
}

#[derive(Serialize)]
pub(super) struct ScheduleObservation {
    kind: &'static str,
    request_id: String,
    schedule_id: String,
    timing: ScheduleTimingV1,
    step_count: usize,
    steps: Vec<ScheduledStepView>,
    recipe_content_hash: String,
    overlap_policy_verified: bool,
    paused: bool,
    action_count: i64,
    overlap_skipped: i64,
    missed_catchup_window: i64,
    future_action_times_utc_seconds: Vec<i64>,
    recent_occurrences: Vec<Occurrence>,
}

/// Read-only projection of the signed recipe; never expose literal payloads.
#[derive(Debug, PartialEq, Eq, Serialize)]
struct ScheduledStepView {
    id: OperationInstanceId,
    operation: OperationRef,
    after: Vec<OperationInstanceId>,
    inputs: Vec<ScheduledInputView>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
struct ScheduledInputView {
    port: PortId,
    source: ScheduledSourceView,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum ScheduledSourceView {
    Literal,
    Produced {
        step: OperationInstanceId,
        port: PortId,
    },
}

fn recipe_steps(recipe: &InlinePureRecipe) -> Vec<ScheduledStepView> {
    recipe
        .steps
        .iter()
        .map(|step| ScheduledStepView {
            id: step.id.clone(),
            operation: step.operation.clone(),
            after: step.after.iter().cloned().collect(),
            inputs: step
                .inputs
                .iter()
                .map(|(port, source)| ScheduledInputView {
                    port: port.clone(),
                    source: match source {
                        InlinePureSource::Literal { .. } => ScheduledSourceView::Literal,
                        InlinePureSource::Produced { step, port } => {
                            ScheduledSourceView::Produced {
                                step: step.clone(),
                                port: port.clone(),
                            }
                        }
                    },
                })
                .collect(),
        })
        .collect()
}

#[derive(Serialize)]
struct Occurrence {
    request_id: String,
    launcher_workflow_id: String,
    nominal_utc_seconds: i64,
}

fn view(
    id: String,
    signed: SignedScheduleV1,
    description: &ScheduleDescription,
) -> Result<ScheduleObservation> {
    let mut recent_occurrences = Vec::new();
    for action in description.recent_actions() {
        let request = RequestId::parse(&action.run_id)?;
        // Historical occurrences belong to the definition in their own
        // immutable Start History, not necessarily today's timing.
        let nominal = seconds(action.schedule_time.context("nominal firing missing")?)?;
        ensure!(nominal > 0, "invalid historical nominal time");
        recent_occurrences.push(Occurrence {
            request_id: request.as_str().to_owned(),
            launcher_workflow_id: action.workflow_id,
            nominal_utc_seconds: nominal,
        });
    }
    let future_action_times_utc_seconds = description
        .future_action_times()
        .into_iter()
        .map(seconds)
        .collect::<Result<Vec<_>>>()?;
    for &nominal in &future_action_times_utc_seconds {
        signed
            .definition
            .recipe
            .timing
            .validate_nominal_time(nominal)?;
    }
    let definition = signed.definition;
    let recipe = &definition.recipe.recipe;
    let steps = recipe_steps(recipe);
    let recipe_content_hash = owner_content_hash(&serde_json::to_vec(recipe)?);
    Ok(ScheduleObservation {
        kind: "schedule",
        request_id: definition.request_id,
        schedule_id: id,
        timing: definition.recipe.timing,
        step_count: steps.len(),
        steps,
        recipe_content_hash,
        // Read and pause remain available even for a drifted server policy.
        // Create, resume, retime and firing already reject that drift.
        overlap_policy_verified: verify_overlap_policy(description).is_ok(),
        paused: description.paused(),
        action_count: description.action_count(),
        overlap_skipped: description.overlap_skipped(),
        missed_catchup_window: description.missed_catchup_window(),
        future_action_times_utc_seconds,
        recent_occurrences,
    })
}

pub(super) async fn observe(
    client: &Client,
    tenant: &TenantId,
    request: &RequestId,
    policy: &NativePolicy,
    key: &[u8; 32],
) -> Result<ScheduleObservation> {
    observe_expected(client, tenant, request, policy, key, None).await
}

async fn observe_expected(
    client: &Client,
    tenant: &TenantId,
    request: &RequestId,
    policy: &NativePolicy,
    key: &[u8; 32],
    expected_signature: Option<&str>,
) -> Result<ScheduleObservation> {
    let id = schedule_id(tenant, request, policy)?;
    let description = timeout(
        Duration::from_secs(15),
        client
            .get_schedule_handle(id.clone())
            .describe(Default::default()),
    )
    .await??;
    let signed = read_definition(&description, &id, tenant, request, policy, key)?;
    require_expected_signature(&signed, expected_signature)?;
    if expected_signature.is_some() {
        verify_overlap_policy(&description)?;
    }
    view(id, signed, &description)
}

fn require_expected_signature(observed: &SignedScheduleV1, expected: Option<&str>) -> Result<()> {
    ensure!(
        expected.is_none_or(|expected| expected == observed.signature_hex.as_str()),
        "schedule definition readback differs"
    );
    Ok(())
}

pub(super) async fn create(
    client: &Client,
    tenant: &TenantId,
    request: &RequestId,
    policy: &NativePolicy,
    key: &[u8; 32],
    timing: ScheduleTimingV1,
    recipe: InlinePureRecipe,
    step_count: usize,
) -> Result<ScheduleObservation> {
    ensure!(recipe.steps.len() == step_count, "prepared recipe differs");
    let spec = spec(&timing)?;
    let (context, principal) = policy.schedule_identity()?;
    let signed = InstalledScheduleV1 {
        request_id: request.as_str().into(),
        tenant_id: tenant.as_str().into(),
        context_key: context.into(),
        principal_id: principal.into(),
        recipe: ScheduledRecipeV1 { timing, recipe },
    }
    .seal(key)
    .map_err(anyhow::Error::msg)?;
    ensure!(
        serde_json::to_vec(&signed)?.len() <= DAG_MAX_INPUT_BYTES,
        "signed schedule exceeds input budget"
    );
    let id = schedule_id(tenant, request, policy)?;
    // No Start grant is created here. No immediate trigger, and no
    // provider-specific action or task queue is accepted from a caller.
    let action = ScheduleAction::start_workflow(
        UntypedWorkflow::new(WORKFLOW),
        RawValue::from_value(&signed, &PayloadConverter::serde_json()),
        QUEUE,
        id.clone(),
    );
    let options = CreateScheduleOptions::builder()
        .action(action)
        .spec(spec)
        .overlap_policy(ScheduleOverlapPolicy::Skip)
        .trigger_immediately(false)
        .build();
    timeout(
        Duration::from_secs(15),
        client.create_schedule(id.clone(), options),
    )
    .await??;
    let observed = observe_expected(
        client,
        tenant,
        request,
        policy,
        key,
        Some(&signed.signature_hex),
    )
    .await?;
    ensure!(
        observed.step_count == step_count && !observed.paused,
        "schedule readback differs"
    );
    Ok(observed)
}

pub(super) async fn pause(
    client: &Client,
    tenant: &TenantId,
    request: &RequestId,
    policy: &NativePolicy,
    key: &[u8; 32],
) -> Result<ScheduleObservation> {
    let observed = observe(client, tenant, request, policy, key).await?;
    if !observed.paused {
        timeout(
            Duration::from_secs(15),
            client
                .get_schedule_handle(observed.schedule_id.clone())
                .pause(
                    Some("Canceled by authenticated site architect"),
                    Default::default(),
                ),
        )
        .await??;
    }
    let observed = observe(client, tenant, request, policy, key).await?;
    ensure!(observed.paused, "schedule pause not independently observed");
    Ok(observed)
}

pub(super) async fn resume(
    client: &Client,
    tenant: &TenantId,
    request: &RequestId,
    policy: &NativePolicy,
    key: &[u8; 32],
) -> Result<ScheduleObservation> {
    let id = schedule_id(tenant, request, policy)?;
    let handle = client.get_schedule_handle(id.clone());
    let description =
        timeout(Duration::from_secs(15), handle.describe(Default::default())).await??;
    let signed = read_definition(&description, &id, tenant, request, policy, key)?;
    verify_overlap_policy(&description)?;
    // Revalidate the stored recipe against the installed catalog before
    // enabling future firings; this does not authorize or start a run.
    direct_pure::installed_application()?.prepare_scheduled_execution(
        request,
        request,
        &signed.definition.recipe.recipe,
    )?;
    if description.paused() {
        timeout(
            Duration::from_secs(15),
            handle.unpause(
                Some("Resumed by authenticated site architect"),
                Default::default(),
            ),
        )
        .await??;
    }
    let observed = observe_expected(
        client,
        tenant,
        request,
        policy,
        key,
        Some(&signed.signature_hex),
    )
    .await?;
    ensure!(
        !observed.paused,
        "schedule resume not independently observed"
    );
    Ok(observed)
}

/// Retiming is an explicit, paused and idle control operation. Preserve the
/// original action/history and use Temporal's conflict token: a blind SDK
/// replacement must never overwrite a concurrent resume or another edit.
pub(super) async fn update_timing(
    client: &Client,
    namespace: &str,
    tenant: &TenantId,
    request: &RequestId,
    policy: &NativePolicy,
    key: &[u8; 32],
    timing: ScheduleTimingV1,
) -> Result<ScheduleObservation> {
    let next_spec = spec(&timing)?;
    let id = schedule_id(tenant, request, policy)?;
    let handle = client.get_schedule_handle(id.clone());
    let description =
        timeout(Duration::from_secs(15), handle.describe(Default::default())).await??;
    let signed = read_definition(&description, &id, tenant, request, policy, key)?;
    verify_overlap_policy(&description)?;
    ensure!(
        description.paused()
            && description.raw().info.is_some()
            && description.running_actions().is_empty(),
        "schedule must be paused and idle before retiming"
    );
    let conflict_token = description.raw().conflict_token.clone();
    ensure!(
        !conflict_token.is_empty(),
        "schedule conflict token missing"
    );
    let previous_action_count = description.action_count();
    let mut definition = signed.definition;
    definition.recipe.timing = timing;
    direct_pure::installed_application()?.prepare_scheduled_execution(
        request,
        request,
        &definition.recipe.recipe,
    )?;
    let replacement = definition.seal(key).map_err(anyhow::Error::msg)?;
    let bytes = serde_json::to_vec(&replacement)?;
    ensure!(
        bytes.len() <= DAG_MAX_INPUT_BYTES,
        "signed schedule exceeds input budget"
    );
    // Reuse the SDK spec encoder; retain all other server fields, including
    // action route, pause state, policies, and existing payload metadata.
    let mut update = description.into_update();
    update.set_spec(next_spec);
    let mut schedule = update.into_raw();
    let Some(Action::StartWorkflow(action)) = schedule
        .action
        .as_mut()
        .and_then(|action| action.action.as_mut())
    else {
        anyhow::bail!("schedule action missing");
    };
    let inputs = action
        .input
        .as_mut()
        .context("schedule action input missing")?;
    let [input] = inputs.payloads.as_mut_slice() else {
        anyhow::bail!("schedule action requires exactly one input");
    };
    ensure!(
        input.metadata.get("encoding").map(Vec::as_slice) == Some(b"json/plain".as_slice()),
        "unsupported schedule payload encoding"
    );
    input.data = bytes;
    let update = UpdateScheduleRequest {
        namespace: namespace.to_owned(),
        schedule_id: id,
        schedule: Some(schedule),
        conflict_token,
        identity: "alegria-native-schedule".into(),
        request_id: RequestId::new().as_str().to_owned(),
        ..Default::default()
    };
    let mut client = client.clone();
    timeout(
        Duration::from_secs(15),
        WorkflowService::update_schedule(&mut client, tonic::Request::new(update)),
    )
    .await??;
    let observed = observe_expected(
        &client,
        tenant,
        request,
        policy,
        key,
        Some(&replacement.signature_hex),
    )
    .await?;
    ensure!(
        observed.paused && observed.action_count == previous_action_count,
        "schedule retiming readback differs"
    );
    Ok(observed)
}

struct ScheduleActivities {
    client: Client,
    policy: NativePolicy,
    key: [u8; 32],
}

fn terminal(error: impl std::fmt::Display) -> ActivityError {
    ActivityError::application(ApplicationFailure::non_retryable(std::io::Error::other(
        error.to_string(),
    )))
}

async fn attest_firing(
    activities: &ScheduleActivities,
    ctx: &ActivityContext,
    signed: &SignedScheduleV1,
    tenant: &TenantId,
) -> Result<(RequestId, i64)> {
    let request = RequestId::parse(&signed.definition.request_id)?;
    verify_definition(
        signed,
        tenant,
        &request,
        &activities.policy,
        &activities.key,
    )?;
    let info = ctx.info();
    ensure!(
        info.workflow_type.as_deref() == Some(WORKFLOW) && info.task_queue == QUEUE,
        "scheduled activity route differs"
    );
    let workflow_id = info
        .workflow_id
        .as_ref()
        .context("launcher workflow ID missing")?;
    let run_id = info
        .workflow_run_id
        .as_ref()
        .context("launcher server Run ID missing")?;
    let occurrence = RequestId::parse(run_id)?;
    let id = schedule_id(tenant, &request, &activities.policy)?;
    let description = timeout(
        Duration::from_secs(15),
        activities
            .client
            .get_schedule_handle(id.clone())
            .describe(Default::default()),
    )
    .await??;
    verify_overlap_policy(&description)?;
    let installed = read_definition(
        &description,
        &id,
        tenant,
        &request,
        &activities.policy,
        &activities.key,
    )?;
    ensure!(
        installed.signature_hex == signed.signature_hex,
        "scheduled definition differs from installed action"
    );
    let matches = description
        .recent_actions()
        .into_iter()
        .filter(|action| &action.workflow_id == workflow_id && &action.run_id == run_id)
        .collect::<Vec<_>>();
    let [action] = matches.as_slice() else {
        anyhow::bail!("exact Temporal Schedule occurrence not observed");
    };
    let nominal = seconds(action.schedule_time.context("nominal time missing")?)?;
    signed
        .definition
        .recipe
        .timing
        .validate_nominal_time(nominal)?;

    let handle = WorkflowExecutionInfo::builder()
        .namespace(info.namespace.clone())
        .workflow_id(workflow_id.clone())
        .run_id(run_id.clone())
        .build()
        .bind_untyped(activities.client.clone());
    let started = timeout(Duration::from_secs(15), async {
        let mut history = handle.fetch_history(WorkflowFetchHistoryOptions::builder().build());
        let event = history.next().await.context("launcher History empty")??;
        Ok::<_, anyhow::Error>(event)
    })
    .await??;
    let Some(Attributes::WorkflowExecutionStartedEventAttributes(start)) = started.attributes
    else {
        anyhow::bail!("launcher Start event missing");
    };
    ensure!(
        started.event_id == 1
            && start
                .workflow_type
                .as_ref()
                .is_some_and(|kind| kind.name == WORKFLOW)
            && start
                .task_queue
                .as_ref()
                .is_some_and(|queue| queue.name == QUEUE),
        "launcher History route differs"
    );
    let inputs = start.input.context("launcher Start input missing")?;
    let [input] = inputs.payloads.as_slice() else {
        anyhow::bail!("launcher Start requires one payload");
    };
    let observed = decode_definition(&input.data)?;
    verify_definition(
        &observed,
        tenant,
        &request,
        &activities.policy,
        &activities.key,
    )?;
    ensure!(
        observed.signature_hex == signed.signature_hex,
        "launcher Start input differs"
    );
    Ok((occurrence, nominal))
}

#[derive(Debug, Clone, Serialize, serde::Deserialize)]
struct ScheduledStartReceipt {
    schedule_request_id: String,
    request_id: String,
    nominal_utc_seconds: i64,
    parent_workflow_run_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ScheduledAdmission {
    nominal_utc_seconds: i64,
    run: OperationDagRunV6,
}

#[derive(Clone, Copy)]
struct ScheduledDagDefinition;

impl WorkflowDefinition for ScheduledDagDefinition {
    type Input = OperationDagRunV6;
    type Output = OperationDagReceiptV1;

    fn name(&self) -> &str {
        OPERATION_DAG_PARENT_TYPE_V2
    }
}

fn workflow_failure(error: impl std::fmt::Display) -> WorkflowTermination {
    WorkflowTermination::failed_application(ApplicationFailure::non_retryable(
        std::io::Error::other(error.to_string()),
    ))
}

#[activities]
impl ScheduleActivities {
    #[activity(name = "authorize_scheduled_recipe_v1")]
    async fn authorize_scheduled_recipe_v1(
        self: Arc<Self>,
        ctx: ActivityContext,
        signed: SignedScheduleV1,
    ) -> Result<ScheduledAdmission, ActivityError> {
        let tenant = direct_pure::installed_tenant().map_err(terminal)?;
        // A missing recent action may be transient while the server is
        // recording it. Retry only this read-only phase; an ambiguous
        // policy admission is terminal and never authorizes another Start.
        let (occurrence, nominal) =
            attest_firing(&self, &ctx, &signed, &tenant)
                .await
                .map_err(|error| {
                    ActivityError::application(ApplicationFailure::new(std::io::Error::other(
                        format!("schedule_history_unverified: {error}"),
                    )))
                })?;
        let application = direct_pure::installed_application().map_err(terminal)?;
        let schedule_id = RequestId::parse(&signed.definition.request_id).map_err(terminal)?;
        let prepared = application
            .prepare_scheduled_execution(
                &schedule_id,
                &occurrence,
                &signed.definition.recipe.recipe,
            )
            .map_err(terminal)?;
        let run = pure_application::authorize_scheduled(prepared, &self.policy)
            .await
            .map_err(terminal)?;
        Ok(ScheduledAdmission {
            nominal_utc_seconds: nominal,
            run,
        })
    }
}

#[workflow]
struct AlegriaScheduledRecipeV1Workflow {
    signed: SignedScheduleV1,
}

#[workflow_methods]
impl AlegriaScheduledRecipeV1Workflow {
    #[init]
    fn new(_ctx: &WorkflowContextView, signed: SignedScheduleV1) -> Self {
        Self { signed }
    }

    #[run]
    async fn run(ctx: &mut WorkflowContext<Self>) -> WorkflowResult<ScheduledStartReceipt> {
        let signed = ctx.state(|state| state.signed.clone());
        let mut options = ActivityOptions::schedule_to_close_timeout(Duration::from_secs(600));
        options.retry_policy = Some(
            temporalio_common::RetryPolicy::builder()
                .maximum_attempts(3)
                .build(),
        );
        let schedule_request_id = signed.definition.request_id.clone();
        let admitted = ctx
            .execute_activity(
                ScheduleActivities::authorize_scheduled_recipe_v1,
                signed,
                options,
            )
            .await?;
        let request_id = ctx.run_id().to_string();
        if admitted.run.plan.scope.run_id != request_id {
            return Err(workflow_failure("scheduled occurrence identity differs"));
        }
        let nominal_utc_seconds = admitted.nominal_utc_seconds;
        let plan_hash = admitted.run.plan.hash.clone();
        let child_options = ChildWorkflowOptions::builder()
            .workflow_id(operation_dag_parent_workflow_id_v2(&request_id))
            .task_queue(OPERATION_DAG_PARENT_QUEUE_V2.to_owned())
            .id_reuse_policy(WorkflowIdReusePolicy::RejectDuplicate)
            .parent_close_policy(ParentClosePolicy::Terminate)
            .build();
        // Keep the Schedule action open for the entire canonical DAG.
        // No MCP result timeout, polling loop, second executor or new cadence.
        let child = ctx
            .start_child_workflow(ScheduledDagDefinition, admitted.run, child_options)
            .await
            .map_err(workflow_failure)?;
        let parent_workflow_run_id = child.run_id.clone();
        let receipt = child.result().await.map_err(workflow_failure)?;
        if receipt.plan_hash != plan_hash || parent_workflow_run_id.is_empty() {
            return Err(workflow_failure(
                "scheduled DAG completion identity differs",
            ));
        }
        Ok(ScheduledStartReceipt {
            schedule_request_id,
            request_id,
            nominal_utc_seconds,
            parent_workflow_run_id,
        })
    }
}

pub(super) fn register_for_replay(
    options: &mut temporalio_sdk::workflow_replayer::WorkflowReplayerOptions,
) -> Result<()> {
    options.register_workflow::<AlegriaScheduledRecipeV1Workflow>()?;
    Ok(())
}

/// Poll the dedicated internal queue inside the already installed native
/// command process. No new daemon, periodic loop, or policy credential.
pub(super) async fn run_worker(policy: NativePolicy, key: [u8; 32]) -> Result<()> {
    let config = direct_pure::installed_temporal_config()?;
    let client = config.connect().await?;
    let options = RuntimeOptions::builder()
        .build()
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    let runtime = Runtime::from_current_tokio(options)?;
    let mut options = WorkerOptions::new(QUEUE)
        .register_activities(ScheduleActivities {
            client: client.clone(),
            policy,
            key,
        })
        .build();
    options.register_workflow::<AlegriaScheduledRecipeV1Workflow>()?;
    Worker::new(&runtime, client, options)
        .map_err(|error| anyhow::anyhow!("{error}"))?
        .run()
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_explicit_server_skip_policy_is_accepted() {
        assert!(require_skip_policy(Some(ProtoScheduleOverlapPolicy::Skip as i32)).is_ok());
        assert!(require_skip_policy(None).is_err());
        assert!(require_skip_policy(Some(ProtoScheduleOverlapPolicy::Unspecified as i32)).is_err());
        assert!(require_skip_policy(Some(ProtoScheduleOverlapPolicy::AllowAll as i32)).is_err());
    }

    #[test]
    fn creation_requires_the_exact_signed_definition() {
        let definition = InstalledScheduleV1 {
            request_id: "8bccca4f-a6e5-46f4-bcc1-3d5983d8d10a".into(),
            tenant_id: "tenant".into(),
            context_key: "site".into(),
            principal_id: "subject".into(),
            recipe: ScheduledRecipeV1 {
                timing: ScheduleTimingV1::Once {
                    at_utc_seconds: 1_800_000_001,
                },
                recipe: InlinePureRecipe { steps: vec![] },
            },
        };
        let expected = definition.clone().seal(&[7; 32]).unwrap();
        let mut changed = definition;
        changed.recipe.timing = ScheduleTimingV1::Once {
            at_utc_seconds: 1_800_000_002,
        };
        let other = changed.seal(&[7; 32]).unwrap();
        assert!(other.verify(&[7; 32]).is_ok());
        assert_eq!(
            expected.definition.recipe.recipe.steps.len(),
            other.definition.recipe.recipe.steps.len()
        );
        assert!(require_expected_signature(&expected, Some(&expected.signature_hex)).is_ok());
        assert!(require_expected_signature(&other, Some(&expected.signature_hex)).is_err());
        assert!(require_expected_signature(&other, None).is_ok());
    }

    #[test]
    fn schedule_readback_exposes_exact_steps_and_links_without_literal_payloads() {
        use operation_protocol::InlinePureRecipeStep;

        let operation = OperationRef {
            id: "fixture.operation".into(),
            revision: 1,
        };
        let recipe = InlinePureRecipe {
            steps: vec![
                InlinePureRecipeStep {
                    id: "first".into(),
                    operation: operation.clone(),
                    inputs: [(
                        "input".into(),
                        InlinePureSource::Literal {
                            payload: b"private input".to_vec(),
                        },
                    )]
                    .into(),
                    after: Default::default(),
                },
                InlinePureRecipeStep {
                    id: "second".into(),
                    operation,
                    inputs: [(
                        "input".into(),
                        InlinePureSource::Produced {
                            step: "first".into(),
                            port: "output".into(),
                        },
                    )]
                    .into(),
                    after: ["first".into()].into(),
                },
            ],
        };
        let steps = recipe_steps(&recipe);
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].inputs[0].source, ScheduledSourceView::Literal);
        assert_eq!(
            steps[1].inputs[0].source,
            ScheduledSourceView::Produced {
                step: "first".into(),
                port: "output".into(),
            }
        );
        assert_eq!(steps[1].after, vec![OperationInstanceId::from("first")]);
        let encoded = serde_json::to_string(&steps).unwrap();
        assert!(!encoded.contains("private input"));
        assert!(!encoded.contains("payload"));
    }

    #[test]
    fn caller_interval_is_anchored_to_the_first_instant() {
        let timing = ScheduleTimingV1::Interval {
            first_at_utc_seconds: 1_800_000_013,
            every_seconds: 37,
            last_at_utc_seconds: Some(1_800_000_087),
        };
        let spec = spec(&timing).unwrap();
        assert_eq!(spec.intervals.len(), 1);
        assert_eq!(spec.intervals[0].every, Duration::from_secs(37));
        assert_eq!(
            spec.intervals[0].offset,
            Some(Duration::from_secs(1_800_000_013 % 37))
        );
        assert_eq!(spec.start_time, Some(at(1_800_000_013).unwrap()));
        assert_eq!(spec.end_time, Some(at(1_800_000_087).unwrap()));
        assert!(spec.jitter.is_none());
    }

    #[test]
    fn one_shot_has_one_bounded_instant_and_calendar_has_explicit_zone() {
        let instant = at(1_800_000_001).unwrap();
        let once = spec(&ScheduleTimingV1::Once {
            at_utc_seconds: 1_800_000_001,
        })
        .unwrap();
        assert_eq!(once.start_time, Some(instant));
        assert_eq!(once.end_time, Some(instant));
        let calendar = spec(&ScheduleTimingV1::Calendar {
            cron: "15 9 * * MON-FRI".into(),
            time_zone: "Europe/Warsaw".into(),
            not_before_utc_seconds: 1_800_000_000,
            not_after_utc_seconds: None,
        })
        .unwrap();
        assert_eq!(calendar.cron_strings, vec!["15 9 * * MON-FRI"]);
        assert_eq!(calendar.timezone_name, "Europe/Warsaw");
        assert!(calendar.intervals.is_empty());
    }
}
