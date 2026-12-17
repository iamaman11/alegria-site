//! Experimental V3 native PostgreSQL effect owner. Not the pure DAG worker.
//!
//! Two distinct Task Queues in one opt-in binary:
//! - `alegria-pg-command-v3`: one explicit typed Workflow only;
//! - `alegria-pg-effects-v3`: one PostgreSQL Activity only.
//!
//! The Workflow's start payload never authorizes an effect. The PG Activity
//! cross-checks its *actual Temporal ActivityInfo* and operator-issued
//! immutable PostgreSQL admission, canonical run, full candidate fingerprint,
//! stale-run fence and committed receipt before reporting success.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use anyhow::{Context, Result};
use operation_protocol::{
    AdmittedArtifactV1, EffectChildInvocationV4, EffectChildResultV4, OwnerInvocationV1,
    OwnerResultV1, OwnerValidationRequestV1, OwnerValidationResultV1, PortId,
    OWNER_OPERATION_CHILD_TYPE_V1,
};
#[cfg(test)]
use postgres_store::truth_review_effect_v3::ReconcileTruthReviewsError;
use postgres_store::truth_review_effect_v3::{
    assert_unprivileged_pg_effect_role, execute_admitted_reconcile,
    execute_admitted_reconcile_owner_v1, execute_admitted_reconcile_v4,
    validate_pg_owner_invocation_v1, ReconcileTruthReviewsInput, ReconcileTruthReviewsReceipt,
    RetryClass, PG_EFFECT_TASK_QUEUE, PG_EFFECT_WORKFLOW_TYPE, PG_EFFECT_WORKFLOW_TYPE_V4,
    PG_EFFECT_WORKFLOW_TYPE_V5, PG_OWNER_TASK_QUEUE_V1,
};
use postgres_store::vector_projection_owner_v1::{
    confirmed_pg_vector_projection_owner_result, execute_pg_vector_projection_owner_v1,
    validate_pg_owner_v2_preflight, validate_pg_vector_projection_invocation_v1,
    PgVectorProjectionReceiptV1, OPERATION_ID as PG_VECTOR_PROJECTION_OPERATION_ID,
};
use projection_contracts::VectorProjectionV1;
use sqlx::PgPool;
use temporalio_client::{Client, ClientOptions, Connection, ConnectionOptions, WorkflowHistory};
use temporalio_macros::{activities, workflow, workflow_methods};
use temporalio_sdk::activities::{ActivityContext, ActivityError};
use temporalio_sdk::runtime::RuntimeOptions;
use temporalio_sdk::workflow_replayer::{WorkflowReplayer, WorkflowReplayerOptions};
use temporalio_sdk::{
    ActivityOptions, ApplicationFailure, Runtime, SyncWorkflowContext, Worker, WorkerOptions,
    WorkflowContext, WorkflowContextView, WorkflowResult,
};
use url::Url;

mod cms_content_owner;
mod cms_review_owner;
mod function_role;
mod knowledge_schema_owner;
mod manual_editorial_owner;
mod media_library_owner;
mod monitoring_owner;
mod operator;
mod operator_business_run_v1;
mod operator_dag_governance;
mod operator_dag_governance_v2;
mod operator_dag_read_v2;
mod operator_owner_v1;
mod operator_signed_ingress_v1;
mod operator_single_step_start_v2;
mod operator_v4;
mod operator_vector_projection_v1;
mod operator_vector_projection_v2;
mod pg_catalog;
mod raw_source_owner;
mod scoped_observation_owner;
mod serp_snapshot_owner;
mod site_design_owner;
mod site_plan_owner;
mod truth_review_request_owner;
mod truth_source_owner;
mod verified_support_owner;
mod verified_truth_commit_owner;

// Operator and worker connect directly through the already-linked Temporal SDK.
// Keep the independently compiled PG owner outside the SEO gateway closure.
async fn connect_client(temporal_url: &str, identity: String, namespace: &str) -> Result<Client> {
    let options = ConnectionOptions::new(Url::parse(temporal_url)?)
        .identity(identity)
        .build();
    let connection = Connection::connect(options).await?;
    Client::new(connection, ClientOptions::new(namespace).build())
        .map_err(|error| anyhow::anyhow!("{error}"))
}

fn worker_namespace(read: impl Fn(&str) -> Option<String>) -> Result<String> {
    let namespace = read("TEMPORAL_NAMESPACE").unwrap_or_else(|| "default".to_owned());
    anyhow::ensure!(
        !namespace.is_empty()
            && namespace.trim() == namespace
            && !namespace.chars().any(char::is_control),
        "TEMPORAL_NAMESPACE must be an exact nonempty name"
    );
    Ok(namespace)
}

/// Production can mount a Docker/Orchestrator secret as a private file;
/// credentials never have to appear in a process environment. Exactly one
/// distinct V3/V4 Worker DSN source is permitted; there is no DATABASE_URL
/// fallback. The operator has its own separately authorized credentials.
fn worker_database_url() -> Result<String> {
    let inline = std::env::var("PG_EFFECT_WORKER_DATABASE_URL").ok();
    let file_path = std::env::var("PG_EFFECT_WORKER_DATABASE_URL_FILE").ok();
    let url = match (inline, file_path) {
        (Some(_), Some(_)) => anyhow::bail!(
            "configure only one of PG_EFFECT_WORKER_DATABASE_URL or PG_EFFECT_WORKER_DATABASE_URL_FILE"
        ),
        (Some(url), None) => url,
        (None, Some(file_path)) => {
            let path = std::path::Path::new(&file_path);
            anyhow::ensure!(path.is_absolute(), "PG effect DSN secret path must be absolute");
            let metadata = std::fs::symlink_metadata(path)
                .with_context(|| format!("stat PG effect DSN secret {}", path.display()))?;
            anyhow::ensure!(metadata.file_type().is_file(), "PG effect DSN secret must be a regular file, not symlink");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                anyhow::ensure!(
                    metadata.permissions().mode() & 0o077 == 0,
                    "PG effect DSN secret must not be readable or writable by group/others (0600/0400)"
                );
            }
            std::fs::read_to_string(path)
                .with_context(|| format!("read PG effect DSN secret {}", path.display()))?
                .trim_end_matches(|c| c == '\r' || c == '\n')
                .to_owned()
        }
        (None, None) => anyhow::bail!(
            "PG effect Worker requires PG_EFFECT_WORKER_DATABASE_URL_FILE or PG_EFFECT_WORKER_DATABASE_URL"
        ),
    };
    anyhow::ensure!(
        !url.trim().is_empty() && url.trim() == url && !url.contains('\r') && !url.contains('\n'),
        "PG effect Worker DSN is blank or contains unsafe whitespace"
    );
    Ok(url)
}

// Required by Temporal proc-macro expansions.
use futures_util as _;
use temporalio_common as _;

const COMMAND_TASK_QUEUE: &str = "alegria-pg-command-v3";
// New typed-result owner child is isolated from the frozen V3/V4 History
// contracts and their existing Task Queue.
const V5_CHILD_COMMAND_TASK_QUEUE: &str = "alegria-pg-command-v5";

struct PgTruthReviewActivities {
    pool: Arc<PgPool>,
    truth_source: Option<truth_source_owner::TruthSourceReader>,
    manual_editorial: Option<manual_editorial_owner::ManualEditorialOwner>,
    review_request: Option<truth_review_request_owner::ReviewRequestOwner>,
    review_submit: Option<truth_review_request_owner::ReviewRequestOwner>,
    raw_source: Option<raw_source_owner::RawSourceOwner>,
    serp_snapshot: Option<serp_snapshot_owner::SerpSnapshotOwner>,
    site_plan: Option<site_plan_owner::SitePlanOwner>,
    cms_review: Option<cms_review_owner::CmsReviewOwner>,
    verified_support: Option<verified_support_owner::VerifiedSupportOwner>,
    scoped_observation: Option<scoped_observation_owner::ObservationOwner>,
    monitoring: Option<monitoring_owner::MonitoringOwner>,
    knowledge_schema: Option<Arc<knowledge_schema_owner::KnowledgeSchemaOwner>>,
    verified_commit: Option<verified_truth_commit_owner::VerifiedCommitOwner>,
}

#[activities]
impl PgTruthReviewActivities {
    #[activity(name = "execute_cms_review_owner_v1")]
    async fn execute_cms_review_owner_v1(
        self: Arc<Self>,
        ctx: ActivityContext,
        invocation: OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        let owner = self
            .cms_review
            .as_ref()
            .ok_or_else(|| activity_terminal("cms.review.owner_not_installed"))?;
        owner.execute(&ctx, &invocation).await
    }

    #[activity(name = "execute_truth_review_request_owner_v1")]
    async fn execute_truth_review_request_owner_v1(
        self: Arc<Self>,
        ctx: ActivityContext,
        invocation: OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        let owner = self
            .review_request
            .as_ref()
            .ok_or_else(|| activity_terminal("truth.review.request_owner_not_installed"))?;
        owner.execute(&ctx, &invocation).await
    }

    #[activity(name = "execute_truth_review_submit_owner_v1")]
    async fn execute_truth_review_submit_owner_v1(
        self: Arc<Self>,
        ctx: ActivityContext,
        invocation: OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        let owner = self
            .review_submit
            .as_ref()
            .ok_or_else(|| activity_terminal("truth.review.submit_owner_not_installed"))?;
        owner.submit(&ctx, &invocation).await
    }

    #[activity(name = "execute_raw_source_registration_owner_v1")]
    async fn execute_raw_source_registration_owner_v1(
        self: Arc<Self>,
        ctx: ActivityContext,
        invocation: OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        let owner = self
            .raw_source
            .as_ref()
            .ok_or_else(|| activity_terminal("raw_source.owner_not_installed"))?;
        owner.execute(&ctx, &invocation).await
    }

    #[activity(name = "read_scoped_observation_owner_v1")]
    async fn read_scoped_observation_owner_v1(
        self: Arc<Self>,
        ctx: ActivityContext,
        invocation: OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        let owner = self
            .scoped_observation
            .as_ref()
            .ok_or_else(|| activity_terminal("observation.owner_not_installed"))?;
        owner.read(&ctx, &invocation).await
    }

    #[activity(name = "execute_monitoring_owner_v1")]
    async fn execute_monitoring_owner_v1(
        self: Arc<Self>,
        ctx: ActivityContext,
        invocation: OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        let owner = self
            .monitoring
            .as_ref()
            .ok_or_else(|| activity_terminal("monitoring.owner_not_installed"))?;
        owner.execute(&ctx, &invocation).await
    }

    #[activity(name = "execute_knowledge_schema_owner_v1")]
    async fn execute_knowledge_schema_owner_v1(
        self: Arc<Self>,
        ctx: ActivityContext,
        invocation: OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        let owner = self
            .knowledge_schema
            .as_ref()
            .ok_or_else(|| activity_terminal("knowledge.schema.owner_not_installed"))?;
        owner.execute(&ctx, &invocation).await
    }

    #[activity(name = "read_verified_support_owner_v1")]
    async fn read_verified_support_owner_v1(
        self: Arc<Self>,
        ctx: ActivityContext,
        invocation: OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        let owner = self
            .verified_support
            .as_ref()
            .ok_or_else(|| activity_terminal("knowledge.verified_support.owner_not_installed"))?;
        owner.read(&ctx, &invocation).await
    }

    #[activity(name = "execute_serp_snapshot_owner_v1")]
    async fn execute_serp_snapshot_owner_v1(
        self: Arc<Self>,
        ctx: ActivityContext,
        invocation: OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        let owner = self
            .serp_snapshot
            .as_ref()
            .ok_or_else(|| activity_terminal("seo.serp_snapshot.owner_not_installed"))?;
        owner.execute(&ctx, &invocation).await
    }

    #[activity(name = "execute_site_plan_owner_v1")]
    async fn execute_site_plan_owner_v1(
        self: Arc<Self>,
        ctx: ActivityContext,
        invocation: OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        let owner = self
            .site_plan
            .as_ref()
            .ok_or_else(|| activity_terminal("planning.site_plan.owner_not_installed"))?;
        owner.execute(&ctx, &invocation).await
    }

    #[activity(name = "execute_verified_truth_commit_owner_v1")]
    async fn execute_verified_truth_commit_owner_v1(
        self: Arc<Self>,
        ctx: ActivityContext,
        invocation: OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        let owner = self
            .verified_commit
            .as_ref()
            .ok_or_else(|| activity_terminal("truth.verified.commit_owner_not_installed"))?;
        owner.execute(&ctx, &invocation).await
    }

    #[activity(name = "observe_truth_source_owner_v1")]
    async fn observe_truth_source_owner_v1(
        self: Arc<Self>,
        ctx: ActivityContext,
        invocation: OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        let reader = self
            .truth_source
            .as_ref()
            .ok_or_else(|| activity_terminal("truth_source.reader_not_installed"))?;
        reader.observe(&ctx, &invocation).await
    }

    #[activity(name = "complete_manual_editorial_owner_v1")]
    async fn complete_manual_editorial_owner_v1(
        self: Arc<Self>,
        ctx: ActivityContext,
        invocation: OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        let owner = self
            .manual_editorial
            .as_ref()
            .ok_or_else(|| activity_terminal("editorial.manual.owner_not_installed"))?;
        owner.complete(&ctx, &invocation).await
    }

    /// The vector is read from an immutable PG-owned source row under a
    /// separately admitted SQL transaction, never received from the DAG
    /// command or from any downstream provider.
    #[activity]
    pub(crate) async fn read_vector_projection_owner_v1(
        self: Arc<Self>,
        ctx: ActivityContext,
        invocation: OwnerInvocationV1,
    ) -> Result<(VectorProjectionV1, PgVectorProjectionReceiptV1), ActivityError> {
        let info = ctx.info();
        let workflow_id = info
            .workflow_id
            .as_deref()
            .ok_or_else(|| activity_terminal("vector producer lacks actual child Workflow ID"))?;
        let run_id = info
            .workflow_run_id
            .as_deref()
            .ok_or_else(|| activity_terminal("vector producer lacks actual child Run ID"))?;
        if info.workflow_type.as_deref() != Some(OWNER_OPERATION_CHILD_TYPE_V1)
            || info.task_queue != PG_EFFECT_TASK_QUEUE
        {
            return Err(activity_terminal(
                "vector producer invoked outside PG owner Workflow/Activity queue",
            ));
        }
        execute_pg_vector_projection_owner_v1(&self.pool, workflow_id, run_id, &invocation)
            .await
            .map_err(|error| match error {
                postgres_store::vector_projection_owner_v1::PgVectorProjectionError::Sql(_) => {
                    ActivityError::application(ApplicationFailure::new(std::io::Error::other(
                        error.to_string(),
                    )))
                }
                _ => activity_terminal(&error.to_string()),
            })
    }

    /// A generic DAG cannot schedule PostgreSQL writes by itself: the
    /// independent operator must attest the actual generic child History
    /// and issue revision 5 admission before this Activity may consume it.
    #[activity]
    pub(crate) async fn reconcile_truth_owner_v1(
        self: Arc<Self>,
        ctx: ActivityContext,
        invocation: OwnerInvocationV1,
    ) -> Result<ReconcileTruthReviewsReceipt, ActivityError> {
        let info = ctx.info();
        let workflow_id = info
            .workflow_id
            .as_deref()
            .ok_or_else(|| activity_terminal("PG owner needs server child Workflow ID"))?;
        let run_id = info
            .workflow_run_id
            .as_deref()
            .ok_or_else(|| activity_terminal("PG owner needs server child Workflow Run ID"))?;
        if info.workflow_type.as_deref() != Some(OWNER_OPERATION_CHILD_TYPE_V1)
            || info.task_queue != PG_EFFECT_TASK_QUEUE
        {
            return Err(activity_terminal(
                "PG generic Activity invoked outside exact owner Workflow/Activity queue",
            ));
        }
        execute_admitted_reconcile_owner_v1(&self.pool, workflow_id, run_id, &invocation)
            .await
            .map_err(|err| {
                let failure = match err.retry_class() {
                    RetryClass::Never => {
                        ApplicationFailure::non_retryable(std::io::Error::other(err.to_string()))
                    }
                    RetryClass::RetryWithSameAdmission => {
                        ApplicationFailure::new(std::io::Error::other(err.to_string()))
                    }
                };
                ActivityError::application(failure)
            })
    }

    /// Reconcile actual canonical source candidates, with one atomic PG
    /// transaction + receipt. An arbitrary direct Activity RPC is rejected:
    /// it has no admitted Workflow provenance or exact operation admission.
    #[activity]
    pub(crate) async fn reconcile_truth_candidate_reviews_v3(
        self: Arc<Self>,
        ctx: ActivityContext,
        input: ReconcileTruthReviewsInput,
    ) -> Result<ReconcileTruthReviewsReceipt, ActivityError> {
        let info = ctx.info();
        let actual_workflow_id = info.workflow_id.as_deref().ok_or_else(|| {
            activity_terminal("PG effect must originate from a Temporal Workflow")
        })?;
        let actual_workflow_run_id = info.workflow_run_id.as_deref().ok_or_else(|| {
            activity_terminal(
                "PG effect must originate from a specific Temporal Workflow execution",
            )
        })?;
        if info.workflow_type.as_deref() != Some(PG_EFFECT_WORKFLOW_TYPE)
            || info.task_queue != PG_EFFECT_TASK_QUEUE
        {
            return Err(activity_terminal(
                "PG effect Activity provenance is not its pinned V3 owner Workflow/Queue",
            ));
        }
        // No `workflow_id` is read from untrusted Activity input. It comes
        // from server-attested ActivityInfo and must match operator admission.
        execute_admitted_reconcile(
            &self.pool,
            actual_workflow_id,
            actual_workflow_run_id,
            &input,
        )
        .await
        .map_err(|err| {
            let failure = match err.retry_class() {
                RetryClass::Never => {
                    ApplicationFailure::non_retryable(std::io::Error::other(err.to_string()))
                }
                RetryClass::RetryWithSameAdmission => {
                    ApplicationFailure::new(std::io::Error::other(err.to_string()))
                }
            };
            ActivityError::application(failure)
        })
    }

    /// The server-attested V4 child workflow can consume only a V4 admission
    /// pinned to its exact child execution and checked parent dispatch.
    #[activity]
    pub(crate) async fn reconcile_truth_candidate_reviews_v4(
        self: Arc<Self>,
        ctx: ActivityContext,
        invocation: EffectChildInvocationV4,
    ) -> Result<ReconcileTruthReviewsReceipt, ActivityError> {
        let info = ctx.info();
        let workflow_id = info.workflow_id.as_deref().ok_or_else(|| {
            activity_terminal("V4 effect requires server-attested child Workflow ID")
        })?;
        let run_id = info.workflow_run_id.as_deref().ok_or_else(|| {
            activity_terminal("V4 effect requires server-attested child Workflow Run ID")
        })?;
        if !info.workflow_type.as_deref().is_some_and(|workflow_type| {
            workflow_type == PG_EFFECT_WORKFLOW_TYPE_V4
                || workflow_type == PG_EFFECT_WORKFLOW_TYPE_V5
        }) || info.task_queue != PG_EFFECT_TASK_QUEUE
        {
            return Err(activity_terminal(
                "V4/V5 Activity invoked outside exact registered PG child Workflow/Queue",
            ));
        }
        execute_admitted_reconcile_v4(&self.pool, workflow_id, run_id, &invocation)
            .await
            .map_err(|err| {
                let failure = match err.retry_class() {
                    RetryClass::Never => {
                        ApplicationFailure::non_retryable(std::io::Error::other(err.to_string()))
                    }
                    RetryClass::RetryWithSameAdmission => {
                        ApplicationFailure::new(std::io::Error::other(err.to_string()))
                    }
                };
                ActivityError::application(failure)
            })
    }
}

// Common SDK boundary for native PG owners. No business interpretation or
// permission is inferred from ActivityInfo: actual server History still
// independently proves every invocation and any Produced inputs.
async fn attest_pg_owner(
    ctx: &ActivityContext,
    client: &Client,
    namespace: &str,
    invocation: &OwnerInvocationV1,
    routes: &operation_protocol::TrustedRouteCatalog,
) -> Result<temporal_owner_history::ObservedProducers> {
    let info = ctx.info();
    anyhow::ensure!(
        info.workflow_type.as_deref() == Some(OWNER_OPERATION_CHILD_TYPE_V1)
            && info.task_queue == PG_EFFECT_TASK_QUEUE,
        "native PostgreSQL activity identity denied"
    );
    let execution = operation_protocol::TemporalExecutionIdentityV4 {
        workflow_id: info.workflow_id.clone().context("missing Workflow ID")?,
        run_id: info.workflow_run_id.clone().context("missing Run ID")?,
    };
    temporal_owner_history::attest_owner_invocation_with_producers(
        client,
        namespace,
        invocation,
        &execution,
        routes,
        &[],
    )
    .await
}

/// The same technical provenance gate serves all installed-policy PG owners.
/// External delivery has no extra database call. Subject DTO checks and
/// effect execution remain in the receiving owner.
async fn record_pg_produced_inputs(
    history_pool: &PgPool,
    invocation: &OwnerInvocationV1,
    proof: &temporal_owner_history::ObservedProducers,
) -> Result<(), postgres_store::produced_input::ProducedInputFailure> {
    use postgres_store::produced_input::{record, ProducedInputFailure};
    for port in invocation.bound_inputs.keys() {
        if let Some(evidence) = proof
            .verified_produced_input(invocation, port)
            .map_err(|_| ProducedInputFailure::Denied)?
        {
            record(
                history_pool,
                invocation,
                proof.parent_start_bytes(),
                port,
                evidence,
            )
            .await?;
        }
    }
    Ok(())
}

// Native-policy Start authorization and retry safety are orthogonal.
// A marked owner must use its actual contract instead of retrying an
// ambiguous at-most-once effect. This is intentionally not a new policy.
fn native_effect_maximum_attempts(policy: operation_protocol::IdempotencyPolicy) -> u32 {
    match policy {
        operation_protocol::IdempotencyPolicy::AtMostOnce => 1,
        operation_protocol::IdempotencyPolicy::Idempotent => 3,
        operation_protocol::IdempotencyPolicy::Pure => 1,
    }
}

fn activity_terminal(message: &str) -> ActivityError {
    ActivityError::application(ApplicationFailure::non_retryable(std::io::Error::other(
        message.to_string(),
    )))
}

#[workflow]
struct PgTruthReviewReconcileV3Workflow {
    immutable_command: ReconcileTruthReviewsInput,
    admission_signal_received: bool,
}

/// New history-visible type: V3 history cannot silently acquire a new
/// parent/child authorization interpretation during rolling deployment.
#[workflow]
struct PgTruthReviewReconcileV4Workflow {
    immutable_invocation: EffectChildInvocationV4,
    admission_signal_received: bool,
}

/// Dedicated typed child for the mixed-owner V6 parent. An old V4 History
/// must never be silently reinterpreted as an SDK-typed result.
#[workflow]
struct PgTruthReviewReconcileV5Workflow {
    immutable_invocation: EffectChildInvocationV4,
    admission_signal_received: bool,
}

/// ONE Temporal Workflow Type for all independent owners, with a distinct
/// PostgreSQL Task Queue. Only this PG Worker decodes the typed Truth command.
/// It is not a generic SQL execution service.
#[workflow]
struct AlegriaOwnerOperationV1Workflow {
    immutable_invocation: OwnerInvocationV1,
    admission_signal_received: bool,
}

/// Dedicated side-effect-free V2 parent preflight. It must decode every
/// concrete PG-owned domain input, not merely acknowledge a generic envelope.
/// No PostgreSQL, Qdrant or other network Activity is scheduled here.
#[workflow]
struct AlegriaOwnerValidateV1Workflow {
    immutable_request: OwnerValidationRequestV1,
}

#[workflow_methods]
impl AlegriaOwnerValidateV1Workflow {
    #[init]
    fn new(_ctx: &WorkflowContextView, request: OwnerValidationRequestV1) -> Self {
        Self {
            immutable_request: request,
        }
    }

    #[run]
    async fn run(ctx: &mut WorkflowContext<Self>) -> WorkflowResult<OwnerValidationResultV1> {
        let request = ctx.state(|state| state.immutable_request.clone());
        let validation = if request.operation.id.as_str() == manual_editorial_owner::OPERATION_ID {
            manual_editorial_owner::validate_preflight(&request)
        } else if matches!(
            request.operation.id.as_str(),
            truth_review_request_owner::OPERATION_ID | truth_review_request_owner::SUBMIT_ID
        ) {
            truth_review_request_owner::validate_preflight(&request)
        } else if request.operation.id.as_str() == verified_truth_commit_owner::OPERATION_ID {
            verified_truth_commit_owner::validate_preflight(&request)
        } else if knowledge_schema_owner::supports(&request.operation) {
            knowledge_schema_owner::validate_preflight(&request)
        } else if monitoring_owner::supports(&request.operation) {
            monitoring_owner::validate_preflight(&request)
        } else if scoped_observation_owner::supports(&request.operation) {
            scoped_observation_owner::validate_preflight(&request)
        } else if request.operation.id.as_str() == verified_support_owner::OPERATION_ID {
            verified_support_owner::validate_preflight(&request)
        } else if cms_review_owner::supports(&request.operation) {
            cms_review_owner::validate_preflight(&request)
        } else if request.operation.id.as_str() == site_plan_owner::OPERATION_ID {
            site_plan_owner::validate_preflight(&request)
        } else if request.operation.id.as_str() == serp_snapshot_owner::OPERATION_ID {
            serp_snapshot_owner::validate_preflight(&request)
        } else if request.operation.id.as_str() == raw_source_owner::OPERATION_ID {
            raw_source_owner::validate_preflight(&request)
        } else {
            validate_pg_owner_v2_preflight(&request)
        };
        validation.map_err(|error| {
            use dataforseo_contracts::SerpPersistFailureV2;
            use editorial_core::cms_review_contracts::CmsReviewFailureV1;
            use editorial_core::editorial_effect_contracts::EditorialEffectFailureV1;
            use operation_protocol::owner_failure_diagnostic::PublicOwnerFailure;
            use planning_contracts::monitoring::MonitoringFailureV1;
            use planning_contracts::SitePlanCommitFailureV1;
            use source_section_contracts::raw_source_registration::RawSourceRegistrationFailureV1;
            use truth_domain::knowledge_schema_store::KnowledgeSchemaFailureV1;
            use truth_domain::observation_contract::ObservationFailureV1;
            use truth_domain::review_write_contract::TruthReviewWriteFailureV1;
            use truth_domain::verified_commit_contract::VerifiedTruthCommitFailureV1;
            use truth_domain::verified_support_contract::KnowledgeFailureV1;

            let message = if let Some(failure) = error.downcast_ref::<SitePlanCommitFailureV1>() {
                failure.temporal_message()
            } else if let Some(failure) = error.downcast_ref::<KnowledgeSchemaFailureV1>() {
                failure.temporal_message()
            } else if let Some(failure) = error.downcast_ref::<MonitoringFailureV1>() {
                failure.temporal_message()
            } else if let Some(failure) = error.downcast_ref::<ObservationFailureV1>() {
                failure.temporal_message()
            } else if let Some(failure) = error.downcast_ref::<CmsReviewFailureV1>() {
                failure.temporal_message()
            } else if let Some(failure) = error.downcast_ref::<EditorialEffectFailureV1>() {
                failure.temporal_message()
            } else if let Some(failure) = error.downcast_ref::<RawSourceRegistrationFailureV1>() {
                failure.temporal_message()
            } else if let Some(failure) = error.downcast_ref::<SerpPersistFailureV2>() {
                failure.temporal_message()
            } else if let Some(failure) = error.downcast_ref::<TruthReviewWriteFailureV1>() {
                failure.temporal_message()
            } else if let Some(failure) = error.downcast_ref::<VerifiedTruthCommitFailureV1>() {
                failure.temporal_message()
            } else if let Some(failure) = error.downcast_ref::<KnowledgeFailureV1>() {
                failure.temporal_message()
            } else if let Some(failure) =
                error.downcast_ref::<knowledge_schema_owner::InvocationFailure>()
            {
                failure.temporal_message()
            } else {
                error.to_string()
            };
            temporalio_sdk::WorkflowTermination::failed_application(
                ApplicationFailure::non_retryable(std::io::Error::other(message)),
            )
        })
    }
}

#[workflow_methods]
impl AlegriaOwnerOperationV1Workflow {
    #[init]
    fn new(_ctx: &WorkflowContextView, invocation: OwnerInvocationV1) -> Self {
        Self {
            immutable_invocation: invocation,
            admission_signal_received: false,
        }
    }

    #[run]
    async fn run(ctx: &mut WorkflowContext<Self>) -> WorkflowResult<OwnerResultV1> {
        let invocation = ctx.state(|state| state.immutable_invocation.clone());
        if invocation.checked_dispatch.operation.id.as_str()
            == truth_review_request_owner::OPERATION_ID
        {
            truth_review_request_owner::prepare_invocation(&invocation).map_err(|failure| {
                use operation_protocol::owner_failure_diagnostic::PublicOwnerFailure;
                temporalio_sdk::WorkflowTermination::failed_application(
                    ApplicationFailure::non_retryable(std::io::Error::other(
                        failure.temporal_message(),
                    )),
                )
            })?;
            let mut options = ActivityOptions::schedule_to_close_timeout(Duration::from_secs(90));
            options.task_queue = Some(PG_EFFECT_TASK_QUEUE.to_string());
            options.retry_policy = Some(
                temporalio_common::RetryPolicy::builder()
                    .maximum_attempts(3)
                    .build(),
            );
            return Ok(ctx
                .execute_activity(
                    PgTruthReviewActivities::execute_truth_review_request_owner_v1,
                    invocation,
                    options,
                )
                .await?);
        }
        if invocation.checked_dispatch.operation.id.as_str()
            == truth_review_request_owner::SUBMIT_ID
        {
            truth_review_request_owner::prepare_submit_invocation(&invocation).map_err(
                |failure| {
                    use operation_protocol::owner_failure_diagnostic::PublicOwnerFailure;
                    temporalio_sdk::WorkflowTermination::failed_application(
                        ApplicationFailure::non_retryable(std::io::Error::other(
                            failure.temporal_message(),
                        )),
                    )
                },
            )?;
            let mut options = ActivityOptions::schedule_to_close_timeout(Duration::from_secs(90));
            options.task_queue = Some(PG_EFFECT_TASK_QUEUE.to_string());
            options.retry_policy = Some(
                temporalio_common::RetryPolicy::builder()
                    .maximum_attempts(3)
                    .build(),
            );
            return Ok(ctx
                .execute_activity(
                    PgTruthReviewActivities::execute_truth_review_submit_owner_v1,
                    invocation,
                    options,
                )
                .await?);
        }
        if scoped_observation_owner::supports(&invocation.checked_dispatch.operation) {
            scoped_observation_owner::prepare_invocation(&invocation).map_err(|failure| {
                use operation_protocol::owner_failure_diagnostic::PublicOwnerFailure;
                temporalio_sdk::WorkflowTermination::failed_application(
                    ApplicationFailure::non_retryable(std::io::Error::other(
                        failure.temporal_message(),
                    )),
                )
            })?;
            let mut options = ActivityOptions::schedule_to_close_timeout(Duration::from_secs(90));
            options.task_queue = Some(PG_EFFECT_TASK_QUEUE.to_string());
            options.retry_policy = Some(
                temporalio_common::RetryPolicy::builder()
                    .maximum_attempts(native_effect_maximum_attempts(
                        invocation.checked_dispatch.idempotency,
                    ))
                    .build(),
            );
            return Ok(ctx
                .execute_activity(
                    PgTruthReviewActivities::read_scoped_observation_owner_v1,
                    invocation,
                    options,
                )
                .await?);
        }
        if monitoring_owner::supports(&invocation.checked_dispatch.operation) {
            use operation_protocol::owner_failure_diagnostic::PublicOwnerFailure;
            monitoring_owner::prepare_invocation(&invocation).map_err(|failure| {
                temporalio_sdk::WorkflowTermination::failed_application(
                    ApplicationFailure::non_retryable(std::io::Error::other(
                        failure.temporal_message(),
                    )),
                )
            })?;
            let mut options = ActivityOptions::schedule_to_close_timeout(Duration::from_secs(90));
            options.task_queue = Some(PG_EFFECT_TASK_QUEUE.to_string());
            options.retry_policy = Some(
                temporalio_common::RetryPolicy::builder()
                    .maximum_attempts(native_effect_maximum_attempts(
                        invocation.checked_dispatch.idempotency,
                    ))
                    .build(),
            );
            return Ok(ctx
                .execute_activity(
                    PgTruthReviewActivities::execute_monitoring_owner_v1,
                    invocation,
                    options,
                )
                .await?);
        }
        if knowledge_schema_owner::supports(&invocation.checked_dispatch.operation) {
            knowledge_schema_owner::prepare_invocation(&invocation).map_err(|failure| {
                temporalio_sdk::WorkflowTermination::failed_application(
                    ApplicationFailure::non_retryable(std::io::Error::other(failure.to_string())),
                )
            })?;
            let mut options = ActivityOptions::schedule_to_close_timeout(Duration::from_secs(90));
            options.task_queue = Some(PG_EFFECT_TASK_QUEUE.to_string());
            options.retry_policy = Some(
                temporalio_common::RetryPolicy::builder()
                    .maximum_attempts(native_effect_maximum_attempts(
                        invocation.checked_dispatch.idempotency,
                    ))
                    .build(),
            );
            return Ok(ctx
                .execute_activity(
                    PgTruthReviewActivities::execute_knowledge_schema_owner_v1,
                    invocation,
                    options,
                )
                .await?);
        }
        if invocation.checked_dispatch.operation.id.as_str() == verified_support_owner::OPERATION_ID
        {
            verified_support_owner::prepare_invocation(&invocation).map_err(|failure| {
                use operation_protocol::owner_failure_diagnostic::PublicOwnerFailure;
                temporalio_sdk::WorkflowTermination::failed_application(
                    ApplicationFailure::non_retryable(std::io::Error::other(
                        failure.temporal_message(),
                    )),
                )
            })?;
            let mut options = ActivityOptions::schedule_to_close_timeout(Duration::from_secs(90));
            options.task_queue = Some(PG_EFFECT_TASK_QUEUE.to_string());
            options.retry_policy = Some(
                temporalio_common::RetryPolicy::builder()
                    .maximum_attempts(3)
                    .build(),
            );
            return Ok(ctx
                .execute_activity(
                    PgTruthReviewActivities::read_verified_support_owner_v1,
                    invocation,
                    options,
                )
                .await?);
        }
        if invocation.checked_dispatch.operation.id.as_str() == serp_snapshot_owner::OPERATION_ID {
            serp_snapshot_owner::prepare_invocation(&invocation).map_err(|failure| {
                use operation_protocol::owner_failure_diagnostic::PublicOwnerFailure;
                temporalio_sdk::WorkflowTermination::failed_application(
                    ApplicationFailure::non_retryable(std::io::Error::other(
                        failure.temporal_message(),
                    )),
                )
            })?;
            let mut options = ActivityOptions::schedule_to_close_timeout(Duration::from_secs(90));
            options.task_queue = Some(PG_EFFECT_TASK_QUEUE.to_string());
            options.retry_policy = Some(
                temporalio_common::RetryPolicy::builder()
                    .maximum_attempts(3)
                    .build(),
            );
            return Ok(ctx
                .execute_activity(
                    PgTruthReviewActivities::execute_serp_snapshot_owner_v1,
                    invocation,
                    options,
                )
                .await?);
        }
        if cms_review_owner::supports(&invocation.checked_dispatch.operation) {
            cms_review_owner::prepare_invocation(&invocation).map_err(|failure| {
                use operation_protocol::owner_failure_diagnostic::PublicOwnerFailure;
                temporalio_sdk::WorkflowTermination::failed_application(
                    ApplicationFailure::non_retryable(std::io::Error::other(
                        failure.temporal_message(),
                    )),
                )
            })?;
            let mut options = ActivityOptions::schedule_to_close_timeout(Duration::from_secs(90));
            options.task_queue = Some(PG_EFFECT_TASK_QUEUE.to_string());
            options.retry_policy = Some(
                temporalio_common::RetryPolicy::builder()
                    .maximum_attempts(3)
                    .build(),
            );
            return Ok(ctx
                .execute_activity(
                    PgTruthReviewActivities::execute_cms_review_owner_v1,
                    invocation,
                    options,
                )
                .await?);
        }
        if invocation.checked_dispatch.operation.id.as_str() == site_plan_owner::OPERATION_ID {
            site_plan_owner::prepare_invocation(&invocation).map_err(|failure| {
                temporalio_sdk::WorkflowTermination::failed_application(
                    ApplicationFailure::non_retryable(std::io::Error::other(failure.to_string())),
                )
            })?;
            let mut options = ActivityOptions::schedule_to_close_timeout(Duration::from_secs(90));
            options.task_queue = Some(PG_EFFECT_TASK_QUEUE.to_string());
            options.retry_policy = Some(
                temporalio_common::RetryPolicy::builder()
                    .maximum_attempts(3)
                    .build(),
            );
            return Ok(ctx
                .execute_activity(
                    PgTruthReviewActivities::execute_site_plan_owner_v1,
                    invocation,
                    options,
                )
                .await?);
        }
        if invocation.checked_dispatch.operation.id.as_str() == raw_source_owner::OPERATION_ID {
            raw_source_owner::prepare_invocation(&invocation).map_err(|failure| {
                use operation_protocol::owner_failure_diagnostic::PublicOwnerFailure;
                temporalio_sdk::WorkflowTermination::failed_application(
                    ApplicationFailure::non_retryable(std::io::Error::other(
                        failure.temporal_message(),
                    )),
                )
            })?;
            let mut options = ActivityOptions::schedule_to_close_timeout(Duration::from_secs(90));
            options.task_queue = Some(PG_EFFECT_TASK_QUEUE.to_string());
            options.retry_policy = Some(
                temporalio_common::RetryPolicy::builder()
                    .maximum_attempts(3)
                    .build(),
            );
            return Ok(ctx
                .execute_activity(
                    PgTruthReviewActivities::execute_raw_source_registration_owner_v1,
                    invocation,
                    options,
                )
                .await?);
        }
        if invocation.checked_dispatch.operation.id.as_str()
            == verified_truth_commit_owner::OPERATION_ID
        {
            verified_truth_commit_owner::prepare_invocation(&invocation).map_err(|failure| {
                use operation_protocol::owner_failure_diagnostic::PublicOwnerFailure;
                temporalio_sdk::WorkflowTermination::failed_application(
                    ApplicationFailure::non_retryable(std::io::Error::other(
                        failure.temporal_message(),
                    )),
                )
            })?;
            let mut options = ActivityOptions::schedule_to_close_timeout(Duration::from_secs(90));
            options.task_queue = Some(PG_EFFECT_TASK_QUEUE.to_string());
            options.retry_policy = Some(
                temporalio_common::RetryPolicy::builder()
                    .maximum_attempts(3)
                    .build(),
            );
            return Ok(ctx
                .execute_activity(
                    PgTruthReviewActivities::execute_verified_truth_commit_owner_v1,
                    invocation,
                    options,
                )
                .await?);
        }
        if invocation.checked_dispatch.operation.id.as_str() == manual_editorial_owner::OPERATION_ID
        {
            manual_editorial_owner::validate_invocation(&invocation).map_err(|error| {
                temporalio_sdk::WorkflowTermination::failed_application(
                    ApplicationFailure::non_retryable(std::io::Error::other(error.to_string())),
                )
            })?;
            let mut options = ActivityOptions::schedule_to_close_timeout(Duration::from_secs(300));
            options.task_queue = Some(PG_EFFECT_TASK_QUEUE.to_string());
            return Ok(ctx
                .execute_activity(
                    PgTruthReviewActivities::complete_manual_editorial_owner_v1,
                    invocation,
                    options,
                )
                .await?);
        }
        if invocation.checked_dispatch.operation.id.as_str()
            == truth_domain::source_observation_contract::OPERATION_ID
        {
            postgres_store::truth_source_observation::validate_truth_source_invocation(&invocation)
                .map_err(|failure| {
                    temporalio_sdk::WorkflowTermination::failed_application(
                        ApplicationFailure::non_retryable(std::io::Error::other(failure.code())),
                    )
                })?;
            let mut options = ActivityOptions::start_to_close_timeout(Duration::from_secs(30));
            options.task_queue = Some(PG_EFFECT_TASK_QUEUE.to_string());
            options.retry_policy = Some(
                temporalio_common::RetryPolicy::builder()
                    .maximum_attempts(1)
                    .build(),
            );
            return Ok(ctx
                .execute_activity(
                    PgTruthReviewActivities::observe_truth_source_owner_v1,
                    invocation,
                    options,
                )
                .await?);
        }
        if invocation.checked_dispatch.operation.id.as_str() == PG_VECTOR_PROJECTION_OPERATION_ID {
            validate_pg_vector_projection_invocation_v1(&invocation).map_err(|error| {
                temporalio_sdk::WorkflowTermination::failed_application(
                    ApplicationFailure::non_retryable(std::io::Error::other(error.to_string())),
                )
            })?;
            ctx.wait_condition(|state| state.admission_signal_received)
                .await?;
            let mut options = ActivityOptions::schedule_to_close_timeout(Duration::from_secs(300));
            options.task_queue = Some(PG_EFFECT_TASK_QUEUE.to_string());
            let (projection, receipt): (VectorProjectionV1, PgVectorProjectionReceiptV1) = ctx
                .start_activity(
                    PgTruthReviewActivities::read_vector_projection_owner_v1,
                    invocation.clone(),
                    options,
                )
                .await?;
            return confirmed_pg_vector_projection_owner_result(&invocation, projection, receipt)
                .map_err(|error| {
                    temporalio_sdk::WorkflowTermination::failed_application(
                        ApplicationFailure::non_retryable(std::io::Error::other(error.to_string())),
                    )
                });
        }
        validate_pg_owner_invocation_v1(&invocation).map_err(|error| {
            temporalio_sdk::WorkflowTermination::failed_application(
                ApplicationFailure::non_retryable(std::io::Error::other(error.to_string())),
            )
        })?;
        // Signal is deliberately NOT a capability. SQL independently checks
        // exact operator-issued rev5 admission and candidate snapshot.
        ctx.wait_condition(|state| state.admission_signal_received)
            .await?;
        let mut options = ActivityOptions::schedule_to_close_timeout(Duration::from_secs(300));
        options.task_queue = Some(PG_EFFECT_TASK_QUEUE.to_string());
        let receipt: ReconcileTruthReviewsReceipt = ctx
            .start_activity(
                PgTruthReviewActivities::reconcile_truth_owner_v1,
                invocation.clone(),
                options,
            )
            .await?;
        let receipt_bytes = serde_json::to_vec(&receipt).map_err(|error| {
            temporalio_sdk::WorkflowTermination::failed_application(
                ApplicationFailure::non_retryable(std::io::Error::other(error.to_string())),
            )
        })?;
        let output_contract = truth_domain::review_effect_contract::operation_contract();
        let output_port = PortId::from(truth_domain::review_effect_contract::OUTPUT_PORT);
        let output_schema = output_contract
            .outputs
            .get(&output_port)
            .cloned()
            .ok_or_else(|| {
                temporalio_sdk::WorkflowTermination::failed_application(
                    ApplicationFailure::non_retryable(std::io::Error::other(
                        "missing PG output schema",
                    )),
                )
            })?;
        Ok(OwnerResultV1 {
            dispatch_execution_key: invocation.checked_dispatch.execution_key,
            outputs: BTreeMap::from([(
                output_port,
                AdmittedArtifactV1 {
                    schema: output_schema,
                    scope: invocation.checked_dispatch.scope,
                    provenance: format!("pg.truth_review.receipt_v1:{}", receipt.receipt_id),
                    payload: receipt_bytes.clone(),
                },
            )]),
            receipt_bytes,
        })
    }

    #[signal(name = "operator_admission_ready_v5")]
    fn operator_admission_ready_v5(&mut self, _ctx: &mut SyncWorkflowContext<Self>) {
        self.admission_signal_received = true;
    }
}

#[workflow_methods]
impl PgTruthReviewReconcileV5Workflow {
    #[init]
    fn new(_ctx: &WorkflowContextView, invocation: EffectChildInvocationV4) -> Self {
        Self {
            immutable_invocation: invocation,
            admission_signal_received: false,
        }
    }

    #[run]
    async fn run(
        ctx: &mut WorkflowContext<Self>,
    ) -> WorkflowResult<EffectChildResultV4<ReconcileTruthReviewsReceipt>> {
        let invocation = ctx.state(|state| state.immutable_invocation.clone());
        invocation.verify_integrity().map_err(|error| {
            temporalio_sdk::WorkflowTermination::failed_application(
                ApplicationFailure::non_retryable(std::io::Error::other(error.to_string())),
            )
        })?;
        ctx.wait_condition(|state| state.admission_signal_received)
            .await?;
        let mut options = ActivityOptions::schedule_to_close_timeout(Duration::from_secs(300));
        options.task_queue = Some(PG_EFFECT_TASK_QUEUE.to_string());
        let receipt: ReconcileTruthReviewsReceipt = ctx
            .start_activity(
                PgTruthReviewActivities::reconcile_truth_candidate_reviews_v4,
                invocation.clone(),
                options,
            )
            .await?;
        Ok(EffectChildResultV4 {
            schema_revision: 4,
            dispatch_execution_key: invocation.checked_dispatch.execution_key,
            pg_receipt: receipt,
        })
    }

    #[signal(name = "operator_admission_ready_v4")]
    fn operator_admission_ready_v4(&mut self, _ctx: &mut SyncWorkflowContext<Self>) {
        // Signal wakes the Workflow. Independent PostgreSQL admission and
        // server-provenance checks still authorize the actual effect.
        self.admission_signal_received = true;
    }
}

#[workflow_methods]
impl PgTruthReviewReconcileV4Workflow {
    #[init]
    fn new(_ctx: &WorkflowContextView, invocation: EffectChildInvocationV4) -> Self {
        Self {
            immutable_invocation: invocation,
            admission_signal_received: false,
        }
    }

    #[run]
    async fn run(ctx: &mut WorkflowContext<Self>) -> WorkflowResult<String> {
        let invocation = ctx.state(|state| state.immutable_invocation.clone());
        invocation.verify_integrity().map_err(|error| {
            temporalio_sdk::WorkflowTermination::failed_application(
                ApplicationFailure::non_retryable(std::io::Error::other(error.to_string())),
            )
        })?;
        ctx.wait_condition(|state| state.admission_signal_received)
            .await?;
        let mut options = ActivityOptions::schedule_to_close_timeout(Duration::from_secs(300));
        options.task_queue = Some(PG_EFFECT_TASK_QUEUE.to_string());
        let receipt: ReconcileTruthReviewsReceipt = ctx
            .start_activity(
                PgTruthReviewActivities::reconcile_truth_candidate_reviews_v4,
                invocation.clone(),
                options,
            )
            .await?;
        // V4's durable SQL receipt execution_key equals the checked dispatch
        // key; V3 retains its older command/workflow-derived key namespace.
        // Preserve both V4 fields so the parent validates this exact link.
        serde_json::to_string(&EffectChildResultV4::<ReconcileTruthReviewsReceipt> {
            schema_revision: 4,
            dispatch_execution_key: invocation.checked_dispatch.execution_key,
            pg_receipt: receipt,
        })
        .map_err(|error| {
            temporalio_sdk::WorkflowTermination::failed_application(
                ApplicationFailure::non_retryable(std::io::Error::other(error.to_string())),
            )
        })
    }

    #[signal(name = "operator_admission_ready_v4")]
    fn operator_admission_ready_v4(&mut self, _ctx: &mut SyncWorkflowContext<Self>) {
        // An arbitrary Signal is not authority; only PG V4 admitted effect
        // consumption with exact server ActivityInfo can cross this gate.
        self.admission_signal_received = true;
    }
}

#[workflow_methods]
impl PgTruthReviewReconcileV3Workflow {
    #[init]
    fn new(_ctx: &WorkflowContextView, input: ReconcileTruthReviewsInput) -> Self {
        Self {
            immutable_command: input,
            admission_signal_received: false,
        }
    }

    #[run]
    async fn run(ctx: &mut WorkflowContext<Self>) -> WorkflowResult<String> {
        let input = ctx.state(|state| state.immutable_command.clone());
        // Operator starts the Workflow first, observes the server-generated
        // Workflow Run ID, issues a *distinct privileged PostgreSQL admission*,
        // then signals readiness. Without this gate the Activity could run
        // before the operator knew the Temporal Run ID and wrongly fail the
        // legitimate issuance path. Signals do NOT authorize anything.
        ctx.wait_condition(|state| state.admission_signal_received)
            .await?;
        // No arbitrary graph plan / allowed_effects is accepted here. The
        // trusted operator must separately insert an admission in PostgreSQL.
        // The Activity has the final authoritative veto even if this History
        // is replayed or the caller forges a fully sealed manifest.
        // Schedule-to-close caps the entire retry window (including queued
        // retries). No indefinitely retrying PostgreSQL effect in V3.
        let mut options = ActivityOptions::schedule_to_close_timeout(Duration::from_secs(300));
        options.task_queue = Some(PG_EFFECT_TASK_QUEUE.to_string());
        let receipt: ReconcileTruthReviewsReceipt = ctx
            .start_activity(
                PgTruthReviewActivities::reconcile_truth_candidate_reviews_v3,
                input,
                options,
            )
            .await?;
        serde_json::to_string(&receipt).map_err(|error| {
            temporalio_sdk::WorkflowTermination::failed_application(
                ApplicationFailure::non_retryable(std::io::Error::other(error.to_string())),
            )
        })
    }

    #[signal(name = "operator_admission_ready")]
    fn operator_admission_ready(&mut self, _ctx: &mut SyncWorkflowContext<Self>) {
        // Untrusted callers can signal this too. The Activity still refuses
        // without exact operator-issued admission from PostgreSQL.
        self.admission_signal_received = true;
    }
}

/// Replay an actual persisted Workflow History with the SDK, offline. Each
/// historical command queue registers *only* its own Workflow Types; the
/// generic owner/Validate Child cannot be reinterpreted on the old V3 queue.
/// No operator admission, PostgreSQL connection or Activity Worker exists in
/// this replay process: completed Activity outcomes come from History.
async fn replay_history_for_queue(path: &std::path::Path, queue: &str) -> Result<()> {
    let bytes = std::fs::read(path)
        .with_context(|| format!("read real PG Temporal history {}", path.display()))?;
    let history = WorkflowHistory::from_json(&bytes)
        .map_err(|error| anyhow::anyhow!("decode PG Temporal history: {error}"))?;
    let mut options = WorkflowReplayerOptions::new()
        .namespace("default".to_string())
        .task_queue(queue.to_string())
        .build();
    match queue {
        COMMAND_TASK_QUEUE => {
            options.register_workflow::<PgTruthReviewReconcileV3Workflow>()?;
            options.register_workflow::<PgTruthReviewReconcileV4Workflow>()?;
        }
        V5_CHILD_COMMAND_TASK_QUEUE => {
            options.register_workflow::<PgTruthReviewReconcileV5Workflow>()?;
        }
        PG_OWNER_TASK_QUEUE_V1 => {
            options.register_workflow::<AlegriaOwnerOperationV1Workflow>()?;
            options.register_workflow::<AlegriaOwnerValidateV1Workflow>()?;
        }
        _ => anyhow::bail!("PG offline History replay has an unknown command Task Queue"),
    }
    WorkflowReplayer::new(options)
        .map_err(|error| anyhow::anyhow!("construct PG Temporal replayer: {error}"))?
        .replay_workflow(history)
        .await
        .map_err(|error| anyhow::anyhow!("PG Temporal history replay failed: {error}"))?;
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    // A replay-only invocation is intentionally independent of runtime
    // credentials, live Temporal, and the experimental Worker enable flag.
    let mut args = std::env::args_os().skip(1);
    if let Some(argument) = args.next() {
        if argument == std::ffi::OsStr::new("--export-manual-editorial-catalog") {
            anyhow::ensure!(args.next().is_none(), "unexpected catalog arguments");
            let build_id = std::env::var("WORKER_BUILD_ID")?;
            println!(
                "{}",
                truth_source_owner::manual_editorial_catalog_document(&build_id)?
            );
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--export-truth-review-request-catalog") {
            anyhow::ensure!(args.next().is_none(), "unexpected catalog arguments");
            let build_id = std::env::var("WORKER_BUILD_ID")?;
            println!(
                "{}",
                truth_review_request_owner::catalog_document(&build_id)?
            );
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--export-truth-review-submit-catalog") {
            anyhow::ensure!(args.next().is_none(), "unexpected catalog arguments");
            let build_id = std::env::var("WORKER_BUILD_ID")?;
            println!(
                "{}",
                truth_review_request_owner::submit_catalog_document(&build_id)?
            );
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--export-verified-truth-commit-catalog") {
            anyhow::ensure!(args.next().is_none(), "unexpected catalog arguments");
            let build_id = std::env::var("WORKER_BUILD_ID")?;
            println!(
                "{}",
                verified_truth_commit_owner::catalog_document(&build_id)?
            );
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--prepare-verified-truth-commit") {
            let tenant = args
                .next()
                .context("missing tenant")?
                .into_string()
                .map_err(|_| anyhow::anyhow!("invalid tenant encoding"))?;
            let context = args
                .next()
                .context("missing context")?
                .into_string()
                .map_err(|_| anyhow::anyhow!("invalid context encoding"))?;
            anyhow::ensure!(args.next().is_none(), "unexpected preparation arguments");
            let input = verified_truth_commit_owner::prepare_input(&tenant, &context).await?;
            println!("{input}");
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--export-site-knowledge-reads-catalog") {
            anyhow::ensure!(args.next().is_none(), "unexpected catalog arguments");
            let build_id = std::env::var("WORKER_BUILD_ID")?;
            println!("{}", scoped_observation_owner::catalog_document(&build_id)?);
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--export-monitoring-catalog") {
            anyhow::ensure!(args.next().is_none(), "unexpected catalog arguments");
            let build_id = std::env::var("WORKER_BUILD_ID")?;
            println!("{}", monitoring_owner::catalog_document(&build_id)?);
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--export-knowledge-schema-catalog") {
            anyhow::ensure!(args.next().is_none(), "unexpected catalog arguments");
            let build_id = std::env::var("WORKER_BUILD_ID")?;
            println!("{}", knowledge_schema_owner::catalog_document(&build_id)?);
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--export-verified-support-catalog") {
            anyhow::ensure!(args.next().is_none(), "unexpected catalog arguments");
            let build_id = std::env::var("WORKER_BUILD_ID")?;
            println!("{}", verified_support_owner::catalog_document(&build_id)?);
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--export-serp-snapshot-catalog") {
            anyhow::ensure!(args.next().is_none(), "unexpected catalog arguments");
            let build_id = std::env::var("WORKER_BUILD_ID")?;
            println!("{}", serp_snapshot_owner::catalog_document(&build_id)?);
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--export-cms-review-catalog") {
            anyhow::ensure!(args.next().is_none(), "unexpected catalog arguments");
            let build_id = std::env::var("WORKER_BUILD_ID")?;
            println!("{}", cms_review_owner::catalog_document(&build_id)?);
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--export-site-plan-commit-catalog") {
            anyhow::ensure!(args.next().is_none(), "unexpected catalog arguments");
            let build_id = std::env::var("WORKER_BUILD_ID")?;
            println!("{}", site_plan_owner::catalog_document(&build_id)?);
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--export-raw-source-registration-catalog") {
            anyhow::ensure!(args.next().is_none(), "unexpected catalog arguments");
            let build_id = std::env::var("WORKER_BUILD_ID")?;
            println!("{}", raw_source_owner::catalog_document(&build_id)?);
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--export-truth-source-catalog") {
            anyhow::ensure!(args.next().is_none(), "unexpected catalog arguments");
            let build_id = std::env::var("WORKER_BUILD_ID")?;
            println!("{}", truth_source_owner::catalog_document(&build_id)?);
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--healthcheck") {
            anyhow::ensure!(args.next().is_none(), "unexpected healthcheck arguments");
            operator_signed_ingress_v1::check_private_ingress_listener().await?;
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--replay-history") {
            let path = args
                .next()
                .context("--replay-history requires one JSON file")?;
            anyhow::ensure!(args.next().is_none(), "unexpected replay arguments");
            replay_history_for_queue(std::path::Path::new(&path), COMMAND_TASK_QUEUE).await?;
            println!("CI_TEMPORAL_PG_EFFECT_REPLAY=PASS");
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--replay-v5-history") {
            let path = args
                .next()
                .context("--replay-v5-history requires one JSON file")?;
            anyhow::ensure!(args.next().is_none(), "unexpected PG V5 replay arguments");
            replay_history_for_queue(std::path::Path::new(&path), V5_CHILD_COMMAND_TASK_QUEUE)
                .await?;
            println!("CI_TEMPORAL_PG_EFFECT_V5_REPLAY=PASS");
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--replay-owner-history") {
            let path = args
                .next()
                .context("--replay-owner-history requires one JSON file")?;
            anyhow::ensure!(
                args.next().is_none(),
                "unexpected PG owner replay arguments"
            );
            replay_history_for_queue(std::path::Path::new(&path), PG_OWNER_TASK_QUEUE_V1).await?;
            println!("CI_TEMPORAL_PG_OWNER_REPLAY=PASS");
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--operator-issue") {
            let path = args
                .next()
                .context("--operator-issue requires one JSON file")?;
            anyhow::ensure!(args.next().is_none(), "unexpected operator issue arguments");
            operator::issue_from_file(std::path::Path::new(&path)).await?;
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--operator-issue-v4") {
            let path = args
                .next()
                .context("--operator-issue-v4 requires one JSON file")?;
            anyhow::ensure!(
                args.next().is_none(),
                "unexpected V4 operator issue arguments"
            );
            operator_v4::issue_from_file(std::path::Path::new(&path)).await?;
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--operator-issue-owner-v1") {
            let path = args
                .next()
                .context("--operator-issue-owner-v1 requires one strict JSON locator file")?;
            anyhow::ensure!(
                args.next().is_none(),
                "unexpected PG owner operator arguments"
            );
            operator_owner_v1::issue_from_file(std::path::Path::new(&path)).await?;
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--operator-issue-pg-projection-v1") {
            let path = args
                .next()
                .context("--operator-issue-pg-projection-v1 requires strict JSON locator")?;
            anyhow::ensure!(
                args.next().is_none(),
                "unexpected vector producer operator arguments"
            );
            operator_vector_projection_v1::issue_from_file(std::path::Path::new(&path)).await?;
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--operator-issue-pg-projection-v2") {
            let path = args
                .next()
                .context("--operator-issue-pg-projection-v2 requires strict JSON child locator")?;
            anyhow::ensure!(
                args.next().is_none(),
                "unexpected V2 PG owner operator arguments"
            );
            operator_vector_projection_v2::issue_from_file(std::path::Path::new(&path)).await?;
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--operator-admit-dag-run-v1") {
            let path = args
                .next()
                .context("--operator-admit-dag-run-v1 requires strict JSON parent locator")?;
            anyhow::ensure!(
                args.next().is_none(),
                "unexpected DAG governance operator arguments"
            );
            operator_dag_governance::issue_from_file(std::path::Path::new(&path)).await?;
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--operator-admit-dag-run-v2") {
            let path = args
                .next()
                .context("--operator-admit-dag-run-v2 requires strict JSON parent locator")?;
            anyhow::ensure!(args.next().is_none(), "unexpected V2 governance arguments");
            operator_dag_governance_v2::issue_from_file(std::path::Path::new(&path)).await?;
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--operator-read-dag-run-v2") {
            let path = args
                .next()
                .context("--operator-read-dag-run-v2 requires private UUID-only locator")?;
            anyhow::ensure!(args.next().is_none(), "unexpected V2 read-only arguments");
            operator_dag_read_v2::read_from_file(std::path::Path::new(&path)).await?;
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--operator-serve-dag-read-v2") {
            anyhow::ensure!(
                args.next().is_none(),
                "unexpected V2 read-only socket operator arguments"
            );
            operator_dag_read_v2::serve_socket().await?;
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--operator-start-single-v2") {
            let path = args
                .next()
                .context("--operator-start-single-v2 requires one private V2 operator intent")?;
            anyhow::ensure!(
                args.next().is_none(),
                "unexpected single-step Start arguments"
            );
            operator_single_step_start_v2::start_from_private_request(std::path::Path::new(&path))
                .await?;
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--operator-start-granted-single-v1") {
            let path = args.next().context(
                "--operator-start-granted-single-v1 requires one strictly private one-shot approved request",
            )?;
            anyhow::ensure!(
                args.next().is_none(),
                "unexpected one-shot authorized Start arguments"
            );
            operator_single_step_start_v2::start_from_granted_private_request(
                std::path::Path::new(&path),
            )
            .await?;
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--operator-start-signed-granted-single-v1") {
            let signed = args.next().context(
                "--operator-start-signed-granted-single-v1 requires private signed remote admission proof",
            )?;
            let intent = args.next().context(
                "--operator-start-signed-granted-single-v1 requires a separate operator-owned granted intent",
            )?;
            anyhow::ensure!(args.next().is_none(), "unexpected signed Start arguments");
            operator_single_step_start_v2::start_from_signed_granted_private_request(
                std::path::Path::new(&signed),
                std::path::Path::new(&intent),
            )
            .await?;
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--operator-serve-signed-granted-single-v1") {
            anyhow::ensure!(
                args.next().is_none(),
                "unexpected private signed ingress arguments"
            );
            operator_signed_ingress_v1::serve_private_ingress().await?;
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--operator-read-granted-single-v1") {
            let path = args.next().context(
                "--operator-read-granted-single-v1 requires one strictly private request UUID locator",
            )?;
            anyhow::ensure!(
                args.next().is_none(),
                "unexpected one-shot read-only status arguments"
            );
            operator_single_step_start_v2::read_granted_single_status_from_private_locator(
                std::path::Path::new(&path),
            )
            .await?;
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--operator-confirm-granted-single-v1") {
            let path = args.next().context(
                "--operator-confirm-granted-single-v1 requires one strictly private request UUID locator",
            )?;
            anyhow::ensure!(
                args.next().is_none(),
                "unexpected one-shot History confirmation arguments"
            );
            operator_single_step_start_v2::confirm_granted_single_from_private_locator(
                std::path::Path::new(&path),
            )
            .await?;
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--operator-issue-business-run-v1") {
            let path = args.next().context(
                "--operator-issue-business-run-v1 requires a private JSON business intent",
            )?;
            anyhow::ensure!(
                args.next().is_none(),
                "unexpected business-run root issuer arguments"
            );
            operator_business_run_v1::issue_from_file(std::path::Path::new(&path)).await?;
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--operator-revoke") {
            let id = args.next().context("--operator-revoke requires one UUID")?;
            anyhow::ensure!(
                args.next().is_none(),
                "unexpected operator revoke arguments"
            );
            operator::revoke_by_id(&id.to_string_lossy()).await?;
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--operator-revoke-v4") {
            let id = args
                .next()
                .context("--operator-revoke-v4 requires one UUID")?;
            anyhow::ensure!(
                args.next().is_none(),
                "unexpected V4 operator revoke arguments"
            );
            operator_v4::revoke_by_id(&id.to_string_lossy()).await?;
            return Ok(());
        }
        anyhow::bail!("unexpected temporal_pg_effects argument: {argument:?}");
    }
    anyhow::ensure!(
        std::env::var("ALEGRIA_ENABLE_PG_EFFECT_V3").ok().as_deref() == Some("true"),
        "experimental PG effect owner disabled; set ALEGRIA_ENABLE_PG_EFFECT_V3=true explicitly"
    );
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    // Deliberately not DATABASE_URL: an application admin connection can
    // create its own admissions and is a forbidden runtime identity.
    let database_url = worker_database_url()?;
    let pool = PgPool::connect(&database_url)
        .await
        .context("connect dedicated PG effect database role")?;
    assert_unprivileged_pg_effect_role(&pool)
        .await
        .context("PG effect admission privilege boundary")?;

    let options = RuntimeOptions::builder()
        .build()
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    let runtime = Runtime::from_current_tokio(options)?;
    let temporal_url =
        std::env::var("TEMPORAL_URL").unwrap_or_else(|_| "http://localhost:7233".to_string());
    let identity = format!("alegria-pg-effect-v3:{}", std::process::id());
    let namespace = worker_namespace(|name| std::env::var(name).ok())?;
    let client = connect_client(&temporal_url, identity, &namespace).await?;

    // Command and effect queues intentionally have disjoint registrations.
    // Every poller on one queue sees the same registered Types; this does
    // not join the legacy V1/V2 or pure-DAG worker Task Queue.
    let mut command_options = WorkerOptions::new(COMMAND_TASK_QUEUE).build();
    command_options.register_workflow::<PgTruthReviewReconcileV3Workflow>()?;
    command_options.register_workflow::<PgTruthReviewReconcileV4Workflow>()?;
    let mut command_worker = Worker::new(&runtime, client.clone(), command_options)
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    let mut v5_options = WorkerOptions::new(V5_CHILD_COMMAND_TASK_QUEUE).build();
    v5_options.register_workflow::<PgTruthReviewReconcileV5Workflow>()?;
    let mut v5_command_worker = Worker::new(&runtime, client.clone(), v5_options)
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    // The generic queue is independently opt-in; a versioned deployment
    // whose operator/migration is absent cannot accidentally poll generic
    // commands through a legacy owner queue.
    let generic_enabled =
        std::env::var("ALEGRIA_ENABLE_PG_OWNER_V1").ok().as_deref() == Some("true");
    let truth_source =
        truth_source_owner::TruthSourceReader::from_env(&pool, client.clone(), &namespace).await?;
    anyhow::ensure!(
        truth_source.is_none() || generic_enabled,
        "Truth source reader requires the existing generic PG owner queue"
    );
    let manual_editorial =
        manual_editorial_owner::ManualEditorialOwner::from_env(&pool, client.clone(), &namespace)
            .await?;
    anyhow::ensure!(
        manual_editorial.is_none() || generic_enabled,
        "manual editorial requires the existing generic PG owner queue"
    );
    let review_request =
        truth_review_request_owner::ReviewRequestOwner::from_env(&pool, client.clone(), &namespace)
            .await?;
    anyhow::ensure!(
        review_request.is_none() || generic_enabled,
        "Truth review request requires the existing generic PG owner queue"
    );
    let review_submit = truth_review_request_owner::ReviewRequestOwner::submit_from_env(
        &pool,
        client.clone(),
        &namespace,
    )
    .await?;
    anyhow::ensure!(
        review_submit.is_none() || generic_enabled,
        "Truth review submit requires the existing generic PG owner queue"
    );
    let raw_source =
        raw_source_owner::RawSourceOwner::from_env(&pool, client.clone(), &namespace).await?;
    anyhow::ensure!(
        raw_source.is_none() || generic_enabled,
        "Raw source registration requires the existing generic PG owner queue"
    );
    let verified_commit = verified_truth_commit_owner::VerifiedCommitOwner::from_env(
        &pool,
        client.clone(),
        &namespace,
    )
    .await?;
    anyhow::ensure!(
        verified_commit.is_none() || generic_enabled,
        "Verified Truth requires the existing generic PG owner queue"
    );
    let serp_snapshot =
        serp_snapshot_owner::SerpSnapshotOwner::from_env(&pool, client.clone(), &namespace).await?;
    anyhow::ensure!(
        serp_snapshot.is_none() || generic_enabled,
        "SERP snapshot persistence requires the existing generic PG owner queue"
    );
    let site_plan =
        site_plan_owner::SitePlanOwner::from_env(&pool, client.clone(), &namespace).await?;
    anyhow::ensure!(
        site_plan.is_none() || generic_enabled,
        "Site plan commit requires the existing generic PG owner queue"
    );
    let verified_support =
        verified_support_owner::VerifiedSupportOwner::from_env(&pool, client.clone(), &namespace)
            .await?;
    anyhow::ensure!(
        verified_support.is_none() || generic_enabled,
        "Verified support requires the existing generic PG owner queue"
    );
    let scoped_observation =
        scoped_observation_owner::ObservationOwner::from_env(&pool, client.clone(), &namespace)
            .await?;
    anyhow::ensure!(
        scoped_observation.is_none() || generic_enabled,
        "Scoped observation requires the existing generic PG owner queue"
    );
    let monitoring =
        monitoring_owner::MonitoringOwner::from_env(&pool, client.clone(), &namespace).await?;
    anyhow::ensure!(
        monitoring.is_none() || generic_enabled,
        "Monitoring requires the existing generic PG owner queue"
    );
    let knowledge_schema =
        knowledge_schema_owner::KnowledgeSchemaOwner::from_env(&pool, client.clone(), &namespace)
            .await?
            .map(Arc::new);
    anyhow::ensure!(
        knowledge_schema.is_none() || generic_enabled,
        "Knowledge schema requires the existing generic PG owner queue"
    );
    let cms_review =
        cms_review_owner::CmsReviewOwner::from_env(&pool, client.clone(), &namespace).await?;
    anyhow::ensure!(
        cms_review.is_none() || generic_enabled,
        "CMS review requires the existing generic PG owner queue"
    );
    let mut generic_worker = if generic_enabled {
        let mut owner_options = WorkerOptions::new(PG_OWNER_TASK_QUEUE_V1)
            .register_activities(knowledge_schema_owner::ArtifactActivities(
                knowledge_schema.clone(),
            ))
            .build();
        owner_options.register_workflow::<AlegriaOwnerOperationV1Workflow>()?;
        owner_options.register_workflow::<AlegriaOwnerValidateV1Workflow>()?;
        Some(
            Worker::new(&runtime, client.clone(), owner_options)
                .map_err(|error| anyhow::anyhow!("{error}"))?,
        )
    } else {
        None
    };
    let activity_options = WorkerOptions::new(PG_EFFECT_TASK_QUEUE)
        .register_activities(PgTruthReviewActivities {
            pool: Arc::new(pool),
            truth_source,
            manual_editorial,
            review_request,
            review_submit,
            raw_source,
            verified_commit,
            serp_snapshot,
            site_plan,
            cms_review,
            verified_support,
            scoped_observation,
            monitoring,
            knowledge_schema,
        })
        .build();
    let mut activity_worker = Worker::new(&runtime, client, activity_options)
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    tracing::info!(
        command_queue = COMMAND_TASK_QUEUE,
        activity_queue = PG_EFFECT_TASK_QUEUE,
        "experimental PostgreSQL Truth review owner polling opt-in queues"
    );
    let generic_run = async {
        if let Some(worker) = &mut generic_worker {
            worker.run().await
        } else {
            std::future::pending().await
        }
    };
    tokio::try_join!(
        command_worker.run(),
        v5_command_worker.run(),
        activity_worker.run(),
        generic_run
    )
    .context("PG effect owner stopped")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owner_worker_namespace_is_explicit_or_defaults_to_legacy() {
        assert_eq!(worker_namespace(|_| None).unwrap(), "default");
        assert_eq!(
            worker_namespace(|_| Some("site-architect-pilot".to_owned())).unwrap(),
            "site-architect-pilot"
        );
        for invalid in [
            "",
            " ",
            "site-architect-pilot ",
            "\nprivate",
            "pilot\nwrong",
        ] {
            assert!(worker_namespace(|_| Some(invalid.to_owned())).is_err());
        }
    }

    #[test]
    fn effect_worker_has_distinct_temporal_queues() {
        assert_ne!(COMMAND_TASK_QUEUE, PG_EFFECT_TASK_QUEUE);
        assert_ne!(COMMAND_TASK_QUEUE, "alegria-pipeline");
        assert_ne!(PG_EFFECT_TASK_QUEUE, "alegria-pure-dag-v3");
        assert_ne!(V5_CHILD_COMMAND_TASK_QUEUE, COMMAND_TASK_QUEUE);
        assert_ne!(V5_CHILD_COMMAND_TASK_QUEUE, PG_EFFECT_TASK_QUEUE);
        assert_ne!(PG_OWNER_TASK_QUEUE_V1, COMMAND_TASK_QUEUE);
        assert_ne!(PG_OWNER_TASK_QUEUE_V1, V5_CHILD_COMMAND_TASK_QUEUE);
    }

    #[test]
    fn native_effect_retry_limit_follows_contract() {
        use operation_protocol::IdempotencyPolicy;
        assert_eq!(
            native_effect_maximum_attempts(IdempotencyPolicy::AtMostOnce),
            1
        );
        assert_eq!(
            native_effect_maximum_attempts(IdempotencyPolicy::Idempotent),
            3
        );
        assert_eq!(native_effect_maximum_attempts(IdempotencyPolicy::Pure), 1);
    }

    #[test]
    fn terminal_admission_errors_are_not_temporal_retryable() {
        let invalid = ReconcileTruthReviewsError::AdmissionDenied;
        assert_eq!(invalid.retry_class(), RetryClass::Never);
        let stale = ReconcileTruthReviewsError::StaleTruthRun;
        assert_eq!(stale.retry_class(), RetryClass::Never);
        let moved = ReconcileTruthReviewsError::CandidateSetChanged;
        assert_eq!(moved.retry_class(), RetryClass::Never);
    }

    #[tokio::test]
    async fn replay_requires_real_sdk_history_even_without_worker_secrets() {
        let nonexistent = std::env::temp_dir().join(format!(
            "alegria-pg-v3-no-such-history-{}",
            std::process::id()
        ));
        for queue in [
            COMMAND_TASK_QUEUE,
            V5_CHILD_COMMAND_TASK_QUEUE,
            PG_OWNER_TASK_QUEUE_V1,
        ] {
            assert!(
                replay_history_for_queue(&nonexistent, queue).await.is_err(),
                "{queue}: replay requires actual persisted Temporal History"
            );
        }
    }
}
