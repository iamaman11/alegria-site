//! Independently deployable native Temporal pure SEO steps owner.
//!
//! Implements the frozen OwnerValidateV1 and OwnerOperationV1 child ABI on a
//! distinct queue. No SQL, crawler, provider SDK or business network effect
//! is reachable from these Workflow bodies. The supported Produced inputs are
//! checked against Temporal History. Large stored artifacts are resolved by
//! authorized producer Activities before deterministic dispatch.
//! External input remains unattested; no receipt authenticates a source.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{ensure, Context, Result};
use operation_protocol::owner_artifact_pages::{
    ArtifactPageError, OwnerArtifactPageV1, OwnerArtifactPagesV1, READ_OWNER_ARTIFACT_PAGE_V1,
};
use operation_protocol::owner_failure_diagnostic::{OwnerFailureDiagnosticV1, PublicOwnerFailure};
use operation_protocol::{
    operation_dag_parent_workflow_id_v2, owner_child_workflow_id_v2, owner_content_hash,
    owner_validation_child_workflow_id_v1, AdmittedArtifactV1, ArtifactBinding, Operation,
    OperationContract, OperationRef, OwnerInvocationV1, OwnerResultV1, OwnerValidationRequestV1,
    OwnerValidationResultV1, PortId, TemporalExecutionIdentityV4, TrustedRouteCatalog,
    OWNER_OPERATION_CHILD_TYPE_V1,
};
use projection_contracts::graph::{GraphCoverageV1, GraphFailureV1, GraphSnapshotV1};
use seo_steps::graph_impact::DetectPublishingRebuildImpactV2;
use seo_steps::monitoring_projection::{
    execute_projection, projection_producer, validate_projection_selection,
    MonitoringProjectionSourceIdentityV1, ProjectHttpProbe,
};
#[cfg(test)]
use seo_steps::monitoring_projection::{
    ProjectAnalytics, ProjectCrux, ProjectPageSpeed, ProjectSearchConsole,
};
use seo_steps::monitoring_series::CompareMonitoringPages;
use seo_steps::operation_owner_schema_json::{
    execute_resolved_graph_snapshot, execute_seo_steps_pure, registration, seo_steps_owner_schemas,
    validate_monitoring_page_ports, validate_seo_steps_pure_input, Registration,
    SeoStepsPureWireError,
};
use seo_steps::owner_pure_operations::graph_links::RecommendInternalLinksV2;
use seo_steps::owner_pure_operations::owner_pure_contracts;
use temporalio_client::{Client, ClientOptions, Connection, ConnectionOptions, WorkflowHistory};
use temporalio_common::{ActivityDefinition, RetryPolicy};
use temporalio_macros::{activities, workflow, workflow_methods};
use temporalio_sdk::activities::{ActivityContext, ActivityError};
use temporalio_sdk::runtime::RuntimeOptions;
use temporalio_sdk::workflow_replayer::{WorkflowReplayer, WorkflowReplayerOptions};
use temporalio_sdk::{
    ActivityCloseTimeouts, ActivityOptions, ApplicationFailure, Runtime, Worker, WorkerOptions,
    WorkflowContext, WorkflowContextView, WorkflowResult, WorkflowTermination,
};
use url::Url;

const OWNER_QUEUE_V1: &str = "alegria-seo-steps-pure-owner-v1";
const OWNER_LIVE_OPT_IN: &str = "ALEGRIA_ENABLE_SEO_STEPS_PURE_OWNER_V1";
const STORED_ARTIFACT_PATCH: &str = "seo-steps-stored-artifact-v1";
const PRODUCED_HISTORY_PATCH: &str = "seo-steps-produced-history-v1";
static TRUSTED_SEO_STEPS: OnceLock<TrustedRouteCatalog> = OnceLock::new();

fn invalid_input(reason: impl std::fmt::Display) -> WorkflowTermination {
    WorkflowTermination::failed_application(ApplicationFailure::non_retryable(
        std::io::Error::other(format!("SEO steps pure owner denied typed input: {reason}")),
    ))
}

fn contract(operation: &OperationRef) -> Result<OperationContract> {
    Ok(registration(operation)
        .context("unregistered SEO steps pure operation")?
        .contract
        .clone())
}

fn supports_produced(operation: &OperationRef) -> bool {
    registration(operation).is_some_and(Registration::supports_produced)
}

fn exact_multi_port_owner(operation: &OperationRef) -> bool {
    registration(operation).is_some_and(Registration::has_named_ports)
}

type MonitoringFailure = <ProjectHttpProbe as Operation>::Failure;

fn public_diagnostic(error: &anyhow::Error) -> Option<OwnerFailureDiagnosticV1> {
    if let Some(failure) = error.downcast_ref::<MonitoringFailure>() {
        return Some(OwnerFailureDiagnosticV1 {
            code: failure.public_code().into(),
            item_index: None,
        });
    }
    error
        .downcast_ref::<SeoStepsPureWireError>()
        .and_then(SeoStepsPureWireError::diagnostic)
}

fn diagnostic_failure(diagnostic: OwnerFailureDiagnosticV1) -> WorkflowTermination {
    WorkflowTermination::failed_application(ApplicationFailure::non_retryable(
        std::io::Error::other(diagnostic.temporal_message()),
    ))
}

fn validation_diagnostic(error: &anyhow::Error) -> OwnerFailureDiagnosticV1 {
    public_diagnostic(error).unwrap_or_else(OwnerFailureDiagnosticV1::validation_rejected)
}

/// Empty owner settings and exact port coverage are checked before dispatch.
fn verify_owner_validation_with_produced(
    request: &OwnerValidationRequestV1,
    produced_enabled: bool,
) -> Result<()> {
    let entry =
        registration(&request.operation).context("unregistered SEO steps pure operation")?;
    request.verify_contract(&entry.contract, b"{}")?;
    // ValidateOnly checks the binding shape. The actual Produced bytes and
    // their reciprocal server History can only be verified at execution.
    ensure!(
        request.produced_input_ports.is_empty()
            || (produced_enabled && supports_produced(&request.operation)),
        "SEO steps Produced input requires independently attested Temporal History"
    );
    if !request.produced_input_ports.is_empty() {
        let catalog = TRUSTED_SEO_STEPS
            .get()
            .context("SEO owner catalog missing")?;
        let pinned = catalog.trusted_snapshot_for([&request.operation])?;
        ensure!(
            pinned.len() == 1
                && pinned[0].task_queue == OWNER_QUEUE_V1
                && request.parent.workflow_id
                    == operation_dag_parent_workflow_id_v2(&request.scope.run_id),
            "SEO Produced validation is outside the installed owner route or parent"
        );
    }
    if projection_producer(&request.operation).is_some() {
        if request.produced_input_ports.len() != 1
            || !request
                .produced_input_ports
                .contains(&PortId::from("observation"))
            || request.external_inputs.len() != 1
        {
            return Err(MonitoringFailure::AdmissionDenied.into());
        }
        let selection = request
            .external_inputs
            .get(&PortId::from("selection"))
            .ok_or(MonitoringFailure::AdmissionDenied)?;
        validate_projection_selection(
            &request.operation,
            &selection.payload,
            &request.scope.tenant_id,
        )?;
        return Ok(());
    }
    if entry.has_named_ports() {
        ensure!(
            request.parent.workflow_id
                == operation_dag_parent_workflow_id_v2(&request.scope.run_id),
            "unexpected planning parent identity"
        );
        let inputs = request
            .external_inputs
            .iter()
            .map(|(port, artifact)| (port.clone(), artifact.payload.clone()))
            .collect();
        if request.operation == CompareMonitoringPages::contract().reference {
            ensure!(
                request.produced_input_ports.is_empty() || request.produced_input_ports.len() == 2,
                "monitoring comparison requires two Produced or two external pages"
            );
        }
        entry.validate_named(&inputs, &request.scope.tenant_id)?;
    } else {
        for (port, external) in &request.external_inputs {
            ensure!(port == &PortId::from("input"), "foreign SEO steps port");
            validate_seo_steps_pure_input(&request.operation, &external.payload)?;
        }
    }
    Ok(())
}

#[cfg(test)]
fn verify_owner_validation(request: &OwnerValidationRequestV1) -> Result<()> {
    verify_owner_validation_with_produced(request, false)
}

fn checked_invocation(
    invocation: &OwnerInvocationV1,
    produced_enabled: bool,
) -> Result<(&'static TrustedRouteCatalog, OperationContract)> {
    let catalog = TRUSTED_SEO_STEPS
        .get()
        .context("SEO steps owner catalog is not installed")?;
    invocation.verify_integrity(catalog)?;
    // Hash consistency is not producer attestation. Only patched workflows
    // on the reviewed operation path may proceed to the History Activity.
    ensure!(
        invocation.bound_inputs.values().all(|bound| {
            matches!(&bound.source, ArtifactBinding::External { .. })
                || (produced_enabled && supports_produced(&invocation.checked_dispatch.operation))
        }),
        "SEO steps Produced input requires independently attested Temporal History"
    );
    let checked = &invocation.checked_dispatch;
    let installed = contract(&checked.operation)?;
    ensure!(
        checked.owner == installed.owner
            && checked.scope.tenant_id.trim() != ""
            && checked.scope.run_id.trim() != ""
            && invocation.parent.workflow_id
                == operation_dag_parent_workflow_id_v2(&checked.scope.run_id)
            && checked.effects.is_empty()
            && checked.idempotency == operation_protocol::IdempotencyPolicy::Pure
            && invocation.command_bytes == b"{}",
        "SEO steps owner refuses foreign scope, owner or settings"
    );
    if projection_producer(&checked.operation).is_some() {
        let selection = invocation
            .bound_inputs
            .get(&PortId::from("selection"))
            .ok_or(MonitoringFailure::AdmissionDenied)?;
        let observation = invocation
            .bound_inputs
            .get(&PortId::from("observation"))
            .ok_or(MonitoringFailure::AdmissionDenied)?;
        if !matches!(&selection.source, ArtifactBinding::External { .. })
            || selection.produced_evidence.is_some()
            || !matches!(&observation.source, ArtifactBinding::Produced { .. })
            || observation.produced_evidence.is_none()
        {
            return Err(MonitoringFailure::AdmissionDenied.into());
        }
        validate_projection_selection(
            &checked.operation,
            &selection.artifact.payload,
            &checked.scope.tenant_id,
        )?;
    }
    if checked.operation == CompareMonitoringPages::contract().reference {
        let produced_count = invocation
            .bound_inputs
            .values()
            .filter(|bound| matches!(&bound.source, ArtifactBinding::Produced { .. }))
            .count();
        ensure!(
            produced_count == 0 || produced_count == 2,
            "monitoring comparison requires two Produced or two external pages"
        );
        if produced_count == 0 {
            let inputs = invocation
                .bound_inputs
                .iter()
                .map(|(port, bound)| (port.clone(), bound.artifact.payload.clone()))
                .collect();
            validate_monitoring_page_ports(&inputs, &checked.scope.tenant_id)
                .map_err(|error| anyhow::anyhow!("invalid external monitoring pages: {error:?}"))?;
        }
    }
    Ok((catalog, installed))
}

fn execute_checked(
    invocation: &OwnerInvocationV1,
    catalog: &TrustedRouteCatalog,
    installed: &OperationContract,
    resolved_snapshot: Option<GraphSnapshotV1>,
) -> Result<OwnerResultV1> {
    let checked = &invocation.checked_dispatch;
    let (output_port, output_bytes) = if projection_producer(&checked.operation).is_some() {
        let selection = &invocation.bound_inputs[&PortId::from("selection")];
        let observation = &invocation.bound_inputs[&PortId::from("observation")];
        let evidence = observation
            .produced_evidence
            .as_ref()
            .ok_or(MonitoringFailure::AdmissionDenied)?;
        let source = MonitoringProjectionSourceIdentityV1 {
            run_id: observation.artifact.scope.run_id.clone(),
            dispatch_key: evidence.dispatch_execution_key.clone(),
        };
        let output = execute_projection(
            &checked.operation,
            &selection.artifact.payload,
            &checked.scope.tenant_id,
            &source,
            &observation.artifact.payload,
        )?;
        ("output", serde_json::to_vec(&output)?)
    } else if exact_multi_port_owner(&checked.operation) {
        let inputs = invocation
            .bound_inputs
            .iter()
            .map(|(port, bound)| (port.clone(), bound.artifact.payload.clone()))
            .collect();
        if let Some(snapshot) = resolved_snapshot {
            execute_resolved_graph_snapshot(
                &checked.operation,
                &inputs,
                snapshot,
                &checked.scope.tenant_id,
            )?
        } else {
            registration(&checked.operation)
                .context("unregistered SEO steps pure operation")?
                .execute_named(&inputs, &checked.scope.tenant_id)?
        }
    } else {
        let source = invocation
            .bound_inputs
            .get(&PortId::from("input"))
            .context("SEO steps owner requires one typed input artifact")?;
        (
            "output",
            execute_seo_steps_pure(&checked.operation, &source.artifact.payload)?,
        )
    };
    ensure!(
        output_bytes.len() <= operation_protocol::DAG_MAX_RESULT_BYTES,
        "SEO steps output exceeds result budget"
    );
    let output_hash = owner_content_hash(&output_bytes);
    // A deterministic *pure* receipt, not a durable provider receipt or
    // attestation of the authenticity of an external source document.
    let receipt_bytes = serde_json::to_vec(&(
        1u16,
        &checked.operation,
        &checked.scope,
        &checked.execution_key,
        &output_hash,
    ))?;
    let output_schema = installed
        .outputs
        .get(&PortId::from(output_port))
        .context("SEO steps output schema missing")?;
    let result = OwnerResultV1 {
        dispatch_execution_key: checked.execution_key.clone(),
        outputs: BTreeMap::from([(
            PortId::from(output_port),
            AdmittedArtifactV1 {
                schema: output_schema.clone(),
                scope: checked.scope.clone(),
                provenance: "seo_steps.pure.v1:unattested_source".to_owned(),
                payload: output_bytes,
            },
        )]),
        receipt_bytes,
    };
    result.verify_integrity(checked, catalog)?;
    Ok(result)
}

#[cfg(test)]
fn verify_owner_invocation(invocation: &OwnerInvocationV1) -> Result<OwnerResultV1> {
    let (catalog, installed) = checked_invocation(invocation, false)?;
    execute_checked(invocation, catalog, &installed, None)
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
        let produced_enabled = !request.produced_input_ports.is_empty()
            && supports_produced(&request.operation)
            && ctx.patched(PRODUCED_HISTORY_PATCH);
        if (produced_enabled || exact_multi_port_owner(&request.operation))
            && ctx.info().workflow_id()
                != owner_validation_child_workflow_id_v1(
                    &request.parent,
                    &request.plan_hash,
                    &request.instance,
                )
        {
            return Err(invalid_input("unexpected SEO ValidateOnly identity"));
        }
        verify_owner_validation_with_produced(&request, produced_enabled)
            .map_err(|error| diagnostic_failure(validation_diagnostic(&error)))?;
        OwnerValidationResultV1::accepted(&request).map_err(invalid_input)
    }
}

struct ReadOwnerArtifactPage;

impl ActivityDefinition for ReadOwnerArtifactPage {
    type Input = u32;
    type Output = OwnerArtifactPageV1;

    fn name(&self) -> &str {
        READ_OWNER_ARTIFACT_PAGE_V1
    }
}

fn graph_diagnostic(failure: GraphFailureV1) -> WorkflowTermination {
    diagnostic_failure(OwnerFailureDiagnosticV1 {
        code: failure.public_code().into(),
        item_index: None,
    })
}

fn page_diagnostic(error: ArtifactPageError) -> WorkflowTermination {
    graph_diagnostic(match error {
        ArtifactPageError::TooLarge => GraphFailureV1::ResultTooLarge,
        ArtifactPageError::Incomplete => GraphFailureV1::ProjectionIncomplete,
    })
}

fn stored_graph_reference(invocation: &OwnerInvocationV1) -> Option<GraphSnapshotV1> {
    let operation = &invocation.checked_dispatch.operation;
    if *operation != DetectPublishingRebuildImpactV2::contract().reference
        && *operation != RecommendInternalLinksV2::contract().reference
    {
        return None;
    }
    let bound = invocation.bound_inputs.get(&PortId::from("snapshot"))?;
    if !matches!(&bound.source, ArtifactBinding::Produced { .. }) {
        return None;
    }
    let snapshot: GraphSnapshotV1 = serde_json::from_slice(&bound.artifact.payload).ok()?;
    (snapshot.coverage == GraphCoverageV1::StoredRevision).then_some(snapshot)
}

async fn resolve_graph_snapshot(
    ctx: &mut WorkflowContext<AlegriaOwnerOperationV1Workflow>,
    invocation: &OwnerInvocationV1,
    catalog: &TrustedRouteCatalog,
    reference: &GraphSnapshotV1,
) -> WorkflowResult<GraphSnapshotV1> {
    let tenant = &invocation.checked_dispatch.scope.tenant_id;
    reference.validate(tenant).map_err(graph_diagnostic)?;
    let producer = OperationRef {
        id: "graph.site.prepare".into(),
        revision: 2,
    };
    let routes = catalog
        .trusted_snapshot_for([&producer])
        .map_err(invalid_input)?;
    let queue = &routes[0].task_queue;
    let activity_options = || {
        let mut options = ActivityOptions::start_to_close_timeout(Duration::from_secs(30));
        options.task_queue = Some(queue.clone());
        options.close_timeouts = ActivityCloseTimeouts::ScheduleAndStartToClose {
            schedule_to_close: Duration::from_secs(90),
            start_to_close: Duration::from_secs(30),
        };
        options.retry_policy = Some(RetryPolicy::builder().maximum_attempts(3).build());
        options
    };
    let mut pages = OwnerArtifactPagesV1::default();
    let first = ctx
        .execute_activity(ReadOwnerArtifactPage, 0u32, activity_options())
        .await?;
    let count = first.page_count().map_err(page_diagnostic)?;
    pages.insert(first).map_err(page_diagnostic)?;
    for index in 1..count {
        let page = ctx
            .execute_activity(ReadOwnerArtifactPage, index, activity_options())
            .await?;
        pages.insert(page).map_err(page_diagnostic)?;
    }
    let bytes = pages.finish().map_err(page_diagnostic)?;
    // These are the exact bytes of the admitted immutable receipt. Decode
    // directly into the typed DTO and verify the full projection and body.
    let full: GraphSnapshotV1 = serde_json::from_slice(&bytes)
        .map_err(|_| graph_diagnostic(GraphFailureV1::ProjectionIncomplete))?;
    reference
        .resolve_receipt(full, tenant)
        .map_err(graph_diagnostic)
}

#[workflow]
struct AlegriaOwnerOperationV1Workflow {
    immutable_invocation: OwnerInvocationV1,
}

#[workflow_methods]
impl AlegriaOwnerOperationV1Workflow {
    #[init]
    fn new(_ctx: &WorkflowContextView, invocation: OwnerInvocationV1) -> Self {
        Self {
            immutable_invocation: invocation,
        }
    }

    #[run]
    async fn run(ctx: &mut WorkflowContext<Self>) -> WorkflowResult<OwnerResultV1> {
        let invocation = ctx.state(|state| state.immutable_invocation.clone());
        let produced_enabled = invocation
            .bound_inputs
            .values()
            .any(|bound| matches!(&bound.source, ArtifactBinding::Produced { .. }))
            && supports_produced(&invocation.checked_dispatch.operation)
            && ctx.patched(PRODUCED_HISTORY_PATCH);
        let (catalog, installed) =
            checked_invocation(&invocation, produced_enabled).map_err(|error| {
                match public_diagnostic(&error) {
                    Some(diagnostic) => diagnostic_failure(diagnostic),
                    None => invalid_input(error),
                }
            })?;
        if (produced_enabled || exact_multi_port_owner(&invocation.checked_dispatch.operation))
            && ctx.info().workflow_id()
                != owner_child_workflow_id_v2(&invocation.checked_dispatch.execution_key)
        {
            return Err(invalid_input("unexpected SEO operation Child identity"));
        }
        let reference = produced_enabled
            .then(|| stored_graph_reference(&invocation))
            .flatten();
        let resolved = if let Some(reference) =
            reference.filter(|_| ctx.patched(STORED_ARTIFACT_PATCH))
        {
            Some(resolve_graph_snapshot(ctx, &invocation, catalog, &reference).await?)
        } else {
            if produced_enabled {
                let mut options = ActivityOptions::start_to_close_timeout(Duration::from_secs(15));
                options.close_timeouts = ActivityCloseTimeouts::ScheduleAndStartToClose {
                    schedule_to_close: Duration::from_secs(45),
                    start_to_close: Duration::from_secs(15),
                };
                options.retry_policy = Some(RetryPolicy::builder().maximum_attempts(3).build());
                ctx.execute_activity(
                    SeoStepsHistoryActivities::attest_seo_steps_owner_history_v1,
                    invocation.clone(),
                    options,
                )
                .await?;
            }
            None
        };
        execute_checked(&invocation, catalog, &installed, resolved).map_err(|error| {
            match public_diagnostic(&error) {
                Some(diagnostic) => diagnostic_failure(diagnostic),
                None => invalid_input(error),
            }
        })
    }
}

struct SeoStepsHistoryActivities {
    client: Client,
    namespace: String,
}

#[activities]
impl SeoStepsHistoryActivities {
    #[activity(name = "attest_seo_steps_owner_history_v1")]
    async fn attest_seo_steps_owner_history_v1(
        self: Arc<Self>,
        ctx: ActivityContext,
        invocation: OwnerInvocationV1,
    ) -> Result<(), ActivityError> {
        self.verify_history(&ctx, &invocation).await.map_err(|_| {
            ActivityError::application(ApplicationFailure::new(std::io::Error::other(
                "seo_steps_owner_history_unverified",
            )))
        })
    }
}

impl SeoStepsHistoryActivities {
    async fn verify_history(
        &self,
        ctx: &ActivityContext,
        invocation: &OwnerInvocationV1,
    ) -> Result<()> {
        let (catalog, _) = checked_invocation(invocation, true)?;
        ensure!(
            supports_produced(&invocation.checked_dispatch.operation)
                && invocation
                    .bound_inputs
                    .values()
                    .any(|bound| { matches!(&bound.source, ArtifactBinding::Produced { .. }) }),
            "SEO History Activity is restricted to the Produced bridge"
        );
        let info = ctx.info();
        ensure!(
            info.workflow_type.as_deref() == Some(OWNER_OPERATION_CHILD_TYPE_V1)
                && info.task_queue == OWNER_QUEUE_V1,
            "History attestation belongs to the SEO owner Child"
        );
        let execution = TemporalExecutionIdentityV4 {
            workflow_id: info
                .workflow_id
                .clone()
                .context("Child Workflow ID missing")?,
            run_id: info
                .workflow_run_id
                .clone()
                .context("Child Run ID missing")?,
        };
        if let Some(operation) = projection_producer(&invocation.checked_dispatch.operation) {
            let observation = PortId::from("observation");
            let output = PortId::from("output");
            temporal_owner_history::attest_owner_invocation_with_producers(
                &self.client,
                &self.namespace,
                invocation,
                &execution,
                catalog,
                &[temporal_owner_history::RequiredProducer {
                    consumer_port: &observation,
                    operation: &operation,
                    output_port: &output,
                }],
            )
            .await
            .map(|_| ())
        } else if invocation.checked_dispatch.operation
            == CompareMonitoringPages::contract().reference
        {
            let query = OperationRef {
                id: "monitoring.observations.query".into(),
                revision: 1,
            };
            let baseline = PortId::from("baseline");
            let current = PortId::from("current");
            let output = PortId::from("output");
            temporal_owner_history::attest_owner_invocation_with_producers(
                &self.client,
                &self.namespace,
                invocation,
                &execution,
                catalog,
                &[
                    temporal_owner_history::RequiredProducer {
                        consumer_port: &baseline,
                        operation: &query,
                        output_port: &output,
                    },
                    temporal_owner_history::RequiredProducer {
                        consumer_port: &current,
                        operation: &query,
                        output_port: &output,
                    },
                ],
            )
            .await
            .map(|_| ())
        } else {
            temporal_owner_history::attest_owner_invocation(
                &self.client,
                &self.namespace,
                invocation,
                &execution,
                catalog,
            )
            .await
        }
    }
}

fn compiled_owner(build_id: &str) -> Result<trusted_owner_catalog::CompiledPureOwner> {
    trusted_owner_catalog::CompiledPureOwner::new(
        "seo_steps",
        OWNER_QUEUE_V1,
        build_id,
        owner_pure_contracts()?,
        seo_steps_owner_schemas()?,
    )
}

#[cfg(test)]
fn trusted_owner_catalog(build_id: &str) -> Result<TrustedRouteCatalog> {
    compiled_owner(build_id)?.into_routes(None)
}

fn trusted_catalog_document_v3(build_id: &str) -> Result<serde_json::Value> {
    compiled_owner(build_id)?.document()
}

fn install_catalog() -> Result<()> {
    let path = std::env::var_os("TEMPORAL_OPERATION_DAG_CATALOG_PATH");
    let catalog = compiled_owner(&std::env::var("WORKER_BUILD_ID")?)?
        .into_routes(path.as_deref().map(Path::new))?;
    TRUSTED_SEO_STEPS
        .set(catalog)
        .map_err(|_| anyhow::anyhow!("SEO steps owner catalog already installed"))
}

async fn connect_client(endpoint: &str, namespace: &str) -> Result<Client> {
    let options = ConnectionOptions::new(Url::parse(endpoint)?)
        .identity(format!(
            "alegria-seo-steps-pure-owner:{}",
            std::process::id()
        ))
        .build();
    let connection = Connection::connect(options).await?;
    Client::new(connection, ClientOptions::new(namespace).build())
        .map_err(|error| anyhow::anyhow!("{error}"))
}

async fn run_worker() -> Result<()> {
    ensure!(
        std::env::var(OWNER_LIVE_OPT_IN).as_deref() == Ok("true"),
        "SEO steps pure owner requires explicit opt-in"
    );
    if let Ok(queue) = std::env::var("TEMPORAL_SEO_STEPS_OWNER_QUEUE") {
        ensure!(queue == OWNER_QUEUE_V1, "untrusted SEO steps Task Queue");
    }
    install_catalog()?;
    let endpoint = std::env::var("TEMPORAL_URL")?;
    let namespace = std::env::var("TEMPORAL_NAMESPACE")?;
    ensure!(!endpoint.is_empty() && !namespace.is_empty());
    let runtime = Runtime::from_current_tokio(
        RuntimeOptions::builder()
            .build()
            .map_err(|error| anyhow::anyhow!("{error}"))?,
    )?;
    let client = connect_client(&endpoint, &namespace).await?;
    let mut options = WorkerOptions::new(OWNER_QUEUE_V1)
        .register_activities(SeoStepsHistoryActivities {
            client: client.clone(),
            namespace,
        })
        .build();
    options.register_workflow::<AlegriaOwnerValidateV1Workflow>()?;
    options.register_workflow::<AlegriaOwnerOperationV1Workflow>()?;
    let mut worker =
        Worker::new(&runtime, client, options).map_err(|error| anyhow::anyhow!("{error}"))?;
    worker.run().await?;
    Ok(())
}

async fn replay_history(path: &Path) -> Result<()> {
    install_catalog()?;
    let history = WorkflowHistory::from_json(&std::fs::read(path)?)
        .map_err(|error| anyhow::anyhow!("invalid SEO steps owner History: {error}"))?;
    let mut options = WorkflowReplayerOptions::new()
        .namespace("default".to_owned())
        .task_queue(OWNER_QUEUE_V1.to_owned())
        .build();
    options.register_workflow::<AlegriaOwnerValidateV1Workflow>()?;
    options.register_workflow::<AlegriaOwnerOperationV1Workflow>()?;
    WorkflowReplayer::new(options)
        .map_err(|error| anyhow::anyhow!("{error}"))?
        .replay_workflow(history)
        .await
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    if let Some(argument) = args.next() {
        if argument == "--export-trusted-catalog-v3" {
            ensure!(args.next().is_none(), "unexpected catalog export arguments");
            let build_id = std::env::var("WORKER_BUILD_ID")?;
            println!("{}", trusted_catalog_document_v3(&build_id)?);
            return Ok(());
        }
        ensure!(
            argument == "--replay-history",
            "unknown SEO steps owner command"
        );
        let path = args.next().context("missing SEO steps History path")?;
        ensure!(
            args.next().is_none(),
            "unexpected SEO steps replay argument"
        );
        replay_history(Path::new(&path)).await?;
        println!("CI_TEMPORAL_SEO_STEPS_PURE_OWNER_REPLAY=PASS");
        return Ok(());
    }
    run_worker().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use operation_protocol::{
        canonical_owner_dispatch_input_bytes, checked_execution_key, owner_child_workflow_id_v2,
        ArtifactId, BoundArtifactV1, CheckedDispatch, OperationInstanceId, OperationOwnerId,
        PlanHash, ProducedArtifactEvidenceV1, RunScope, TemporalExecutionIdentityV4,
        OWNER_INVOCATION_SCHEMA_REVISION, OWNER_VALIDATION_SCHEMA_REVISION_V1,
    };
    use seo_steps::owner_pure_operations::{
        AssembleEditorialDraft, AssessEditorialContentContract, AssessEditorialDraftQuality,
        AssessEditorialPageAdmissibility, BuildInformationArchitecture, BuildSeoOpportunities,
        CheckCmsReviewDecision, ExtractProceduralRules, NormalizeEditorialDraft,
        NormalizeSerpQueries, PrepareOpportunityInput, RecommendInternalLinks, RedactEditorialPii,
    };
    use seo_steps::publishing_operations::{
        DetectPublishingRebuildImpact, ValidatePublishingPreview,
    };
    use seo_steps::site_plan_author::AuthorSitePlan;
    use seo_steps::site_reconcile_operation::ReconcileSite;
    use std::collections::BTreeSet;

    fn sample_operations() -> [(OperationRef, &'static [u8]); 16] {
        [
            (
                seo_steps::monitoring_series::CompareMonitoringSeries::contract().reference,
                br#"{"baseline":{"identity":{"subject":"https://example.test/","segment":"all","metric":"http_probe_latency_ms"},"start_utc_seconds":100,"end_utc_seconds":200,"samples":[{"observed_at_utc_seconds":110,"value":100.0},{"observed_at_utc_seconds":120,"value":200.0}]},"current":{"identity":{"subject":"https://example.test/","segment":"all","metric":"http_probe_latency_ms"},"start_utc_seconds":200,"end_utc_seconds":300,"samples":[{"observed_at_utc_seconds":210,"value":300.0}]}}"#,
            ),
            (
                seo_steps::quality_audit::AuditTechnicalQuality::contract().reference,
                br#"{"url":"https://example.test/","html":"","content_hash":"af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262","http_status":null,"x_robots_tag":null}"#,
            ),
            (
                seo_steps::quality_audit::AuditBrowserQuality::contract().reference,
                br#"{"observation":{"source":{"kind":"caller_supplied"},"url":"https://example.test/","viewport_width_css_px":360,"viewport_height_css_px":800,"document_scroll_width_css_px":400,"document_client_width_css_px":360,"http_status":200,"dom_content_loaded_ms":100,"load_event_ms":200,"largest_contentful_paint_ms":null,"cumulative_layout_shift_millionths":null,"console_error_count":0,"request_failure_count":2,"images_missing_alt":null}}"#,
            ),
            (
                seo_steps::design_spec::ValidateDesignSiteSpec::contract().reference,
                br#"{"colors":{"ink":{"red":0,"green":0,"blue":0},"paper":{"red":255,"green":255,"blue":255}},"fonts":{"body":{"kind":"system","family":"sans_serif"}},"spacing_px":{"space":16},"radius_px":{"none":0},"typography":{"body":{"font":"body","size_px":16,"weight":400,"line_height_percent":150,"foreground":"ink","background":"paper"}},"grid":[{"key":"base","min_width_px":0,"columns":1,"max_content_width_px":720,"gutter":"space","gap":"space"}],"components":{"heading":{"typography":"body","padding":"space","gap":"space","radius":"none","width":"full","alignment":"start"},"text":{"typography":"body","padding":"space","gap":"space","radius":"none","width":"full","alignment":"start"},"list":{"typography":"body","padding":"space","gap":"space","radius":"none","width":"full","alignment":"start"},"table":{"typography":"body","padding":"space","gap":"space","radius":"none","width":"full","alignment":"start"},"media":{"typography":"body","padding":"space","gap":"space","radius":"none","width":"full","alignment":"start"},"cards":{"typography":"body","padding":"space","gap":"space","radius":"none","width":"full","alignment":"start"},"faq":{"typography":"body","padding":"space","gap":"space","radius":"none","width":"full","alignment":"start"},"quote":{"typography":"body","padding":"space","gap":"space","radius":"none","width":"full","alignment":"start"},"chart":{"typography":"body","padding":"space","gap":"space","radius":"none","width":"full","alignment":"start"},"call_to_action":{"typography":"body","padding":"space","gap":"space","radius":"none","width":"full","alignment":"start"}},"templates":{"default":{"body_typography":"body","header":true,"navigation":true,"footer":true,"components":{}}},"default_template":"default"}"#,
            ),
            (
                ExtractProceduralRules::contract().reference,
                br#"{"section_id":"section-1","raw_text":"Visa fee EUR 25","mentions":[]}"#,
            ),
            (
                NormalizeSerpQueries::contract().reference,
                br#"{"run_id":"business-run","queries":["tourist visa fee"]}"#,
            ),
            (
                BuildSeoOpportunities::contract().reference,
                br#"{"serp_patterns":[]}"#,
            ),
            (
                PrepareOpportunityInput::contract().reference,
                br#"{"scope_signature":"fixture","normalized_query_count":0,"serp_patterns":[]}"#,
            ),
            (BuildInformationArchitecture::contract().reference, br#"{"scope":{"market":"alegria-site","locale":"ru-RU","country_code":"ES","visa_type":"tourist","applicant_profile":"standard"},"keyword_clusters":[]}"#),
            (RecommendInternalLinks::contract().reference, br#"{"tree":{"page_nodes":[],"page_blueprints":[],"cannibalization_conflicts":[]},"max_optional_per_page":2}"#),
            (
                RedactEditorialPii::contract().reference,
                br#"{"text":"Kitchen warranty. Email test@example.test"}"#,
            ),
            (
                AssessEditorialContentContract::contract().reference,
                br#"{"required_roles":["warranty"],"content":{"blocks":[],"claims":[],"traceability":[],"links":[],"publish_links":null}}"#,
            ),
            (
                AssessEditorialDraftQuality::contract().reference,
                br#"{"policy":"existing_typed_editorial","draft":{"body_markdown":"","locale":"en","truth_snapshot_ref":"","schema_markup_json":"","sections":[],"expected_required_sections":["warranty"],"blocks":[],"claims":[],"traceability":[],"verified_support":[],"supported_fragments":[]}}"#,
            ),
            (
                AssessEditorialPageAdmissibility::contract().reference,
                br#"{"page_node_key":"kitchen","revision_id":"revision-1","lifecycle":"planned","canonical_slug":"kitchen","canonical_url_path":"/kitchen/","required_roles":["overview"],"support":[],"gaps":[],"contract_assessment":{"status":"structurally_consistent","evidence_basis":"caller_supplied","missing_required_roles":[],"violations":[]},"quality_assessment":{"policy":"existing_typed_editorial","status":"conditionally_consistent","evidence_basis":"caller_supplied","supported_claims":1,"unsupported_claims":0,"diagnostics":[]}}"#,
            ),
            (
                AssembleEditorialDraft::contract().reference,
                br#"{"policy":"existing_typed_editorial","brief":{"page_node_key":"kitchen","title":"Kitchen warranty","locale":"en","target_audience":"Homeowners","expertise_goal":"Explain warranty coverage","sections":[{"role":"overview","heading":"Coverage","required":true}],"required_link_targets":[]},"support":[]}"#,
            ),
            (
                NormalizeEditorialDraft::contract().reference,
                br###"{"page_node_key":"kitchen","draft_key":"draft-1","title":"Kitchen warranty","meta_description":"Warranty terms","draft":{"body_markdown":"# Kitchen warranty\r\n\r\n## Coverage\r\n\r\nFive years\r\n","locale":"en","truth_snapshot_ref":"snapshot-1","schema_markup_json":"","sections":[{"role":"overview","heading":"Coverage","body_markdown":"Five years","support_refs":["source-1"],"required":true}],"expected_required_sections":["overview"],"blocks":[{"role":"overview","block_type":"incorrect","heading":"Coverage","markdown":"Five years","support_refs":["source-1"],"required":true}],"claims":[],"traceability":[],"verified_support":[],"supported_fragments":[]}}"###,
            ),
        ]
    }

    fn valid_owner_validation(
        operation: &OperationRef,
        payload: &[u8],
    ) -> OwnerValidationRequestV1 {
        let installed = contract(operation).unwrap();
        let scope = RunScope {
            tenant_id: "tenant-a".to_owned(),
            run_id: "business-run".to_owned(),
        };
        OwnerValidationRequestV1 {
            schema_revision: OWNER_VALIDATION_SCHEMA_REVISION_V1,
            parent: TemporalExecutionIdentityV4 {
                workflow_id: operation_dag_parent_workflow_id_v2(&scope.run_id),
                run_id: "server-run-id".to_owned(),
            },
            plan_hash: PlanHash("sealed-plan".to_owned()),
            scope: scope.clone(),
            instance: OperationInstanceId::from("single-seo-action"),
            operation: operation.clone(),
            owner: installed.owner.clone(),
            contract_hash: installed.fingerprint().unwrap(),
            command_bytes: b"{}".to_vec(),
            input_schemas: installed.inputs.clone(),
            external_inputs: BTreeMap::from([(
                PortId::from("input"),
                AdmittedArtifactV1 {
                    schema: installed.inputs[&PortId::from("input")].clone(),
                    scope,
                    provenance: "test-only-unattested-external".to_owned(),
                    payload: payload.to_vec(),
                },
            )]),
            produced_input_ports: Default::default(),
        }
    }

    #[test]
    fn validates_each_compiled_operation_independently_and_rejects_foreign_inputs() {
        for (operation, payload) in sample_operations() {
            let request = valid_owner_validation(&operation, payload);
            verify_owner_validation(&request).unwrap();
            let mut foreign = request.clone();
            foreign.owner = OperationOwnerId::from("qdrant");
            assert!(verify_owner_validation(&foreign).is_err());
            let mut wrong_command = request.clone();
            wrong_command.command_bytes = br#"{"provider_url":"https://example.org"}"#.to_vec();
            assert!(verify_owner_validation(&wrong_command).is_err());
            let mut unknown_field = request.clone();
            unknown_field
                .external_inputs
                .get_mut(&PortId::from("input"))
                .unwrap()
                .payload = br#"{"unrecognized":"payload"}"#.to_vec();
            assert!(verify_owner_validation(&unknown_field).is_err());
            let mut produced = request;
            produced.external_inputs.clear();
            produced.produced_input_ports.insert(PortId::from("input"));
            produced.validate_shape().unwrap();
            assert!(verify_owner_validation(&produced).is_err());
        }
    }

    #[test]
    fn produced_validation_is_restricted_to_reviewed_seo_bridge_operations() {
        TRUSTED_SEO_STEPS.get_or_init(|| trusted_owner_catalog(&"a".repeat(40)).unwrap());
        for (operation, payload) in sample_operations() {
            let mut request = valid_owner_validation(&operation, payload);
            request.external_inputs.clear();
            request.produced_input_ports.insert(PortId::from("input"));
            request.validate_shape().unwrap();
            assert!(verify_owner_validation_with_produced(&request, false).is_err());
            assert_eq!(
                verify_owner_validation_with_produced(&request, true).is_ok(),
                supports_produced(&operation)
            );
        }
    }

    const CURRENT: &[u8] = br#"{
        "scope":{"market":"global","locale":"en","site_key":"example","topic_key":"guides"},
        "tree":{"keyword_clusters":[],"page_nodes":[],"page_blueprints":[],"cannibalization_conflicts":[]},
        "links":{"links":[]},"published_page_keys":[]}"#;
    const EDITS: &[u8] = br#"{"pages":[
        {"action":"create","key":"guides","url_path":"/guides/","kind":"section","intent":"informational","menu_group":"guides"}
    ],"links":[]}"#;

    fn author_request(edits: &[u8]) -> OwnerValidationRequestV1 {
        let operation = AuthorSitePlan::contract();
        let mut request =
            valid_owner_validation(&NormalizeSerpQueries::contract().reference, edits);
        request.contract_hash = operation.fingerprint().unwrap();
        request.operation = operation.reference;
        request.owner = operation.owner;
        request.input_schemas = operation.inputs;
        let mut artifact = request
            .external_inputs
            .remove(&PortId::from("input"))
            .unwrap();
        artifact.schema = request.input_schemas[&PortId::from("edits")].clone();
        request.external_inputs.insert("edits".into(), artifact);
        request.produced_input_ports.insert("current".into());
        request
    }

    #[test]
    fn author_checks_deferred_inputs_and_preserves_safe_coordinates() {
        TRUSTED_SEO_STEPS.get_or_init(|| trusted_owner_catalog(&"a".repeat(40)).unwrap());
        let request = author_request(EDITS);
        assert!(verify_owner_validation(&request).is_err());
        verify_owner_validation_with_produced(&request, true).unwrap();
        let mut missing = request.clone();
        missing.produced_input_ports.clear();
        assert!(verify_owner_validation_with_produced(&missing, true).is_err());
        let mut foreign = request.clone();
        foreign.operation.revision += 1;
        assert!(verify_owner_validation_with_produced(&foreign, true).is_err());
        let mut wrong = request.clone();
        wrong
            .external_inputs
            .get_mut(&PortId::from("edits"))
            .unwrap()
            .schema = wrong.input_schemas[&PortId::from("current")].clone();
        assert!(verify_owner_validation_with_produced(&wrong, true).is_err());

        let invalid = br#"{"pages":[
            {"action":"retire","page":{"kind":"authored","key":"other"}},
            {"action":"create","key":"page","url_path":"private-value","kind":"section","intent":"informational","menu_group":"nav"}
        ],"links":[]}"#;
        let mut bad = author_request(invalid);
        let error = verify_owner_validation_with_produced(&bad, true).unwrap_err();
        let diagnostic = validation_diagnostic(&error);
        assert_eq!(diagnostic.code, "planning.invalid_path");
        assert_eq!(diagnostic.item_index, Some(1));
        let message = diagnostic.temporal_message();
        assert!(!message.contains("private-value"));
        assert_eq!(
            OwnerFailureDiagnosticV1::from_temporal_message(&message),
            Some(diagnostic.clone())
        );
        let mut snapshot = bad.external_inputs[&PortId::from("edits")].clone();
        snapshot.schema = bad.input_schemas[&PortId::from("current")].clone();
        snapshot.payload = CURRENT.to_vec();
        bad.produced_input_ports.clear();
        bad.external_inputs.insert("current".into(), snapshot);
        assert_eq!(
            validation_diagnostic(&verify_owner_validation(&bad).unwrap_err()),
            diagnostic
        );
        let duplicate = author_request(br#"{"pages":[],"pages":[],"links":[]}"#);
        let error = verify_owner_validation_with_produced(&duplicate, true).unwrap_err();
        assert_eq!(
            validation_diagnostic(&error),
            OwnerFailureDiagnosticV1::validation_rejected()
        );
    }

    #[test]
    fn author_resolves_missing_link_targets_only_with_the_snapshot() {
        TRUSTED_SEO_STEPS.get_or_init(|| trusted_owner_catalog(&"a".repeat(40)).unwrap());
        let edits = br#"{"pages":[
            {"action":"create","key":"home","url_path":"/","kind":"home","intent":"navigational","menu_group":"main"}
        ],"links":[
            {"action":"add","from":{"kind":"authored","key":"home"},
             "to":{"kind":"authored","key":"private-missing-key"}}
        ]}"#;
        let mut request = author_request(edits);
        verify_owner_validation_with_produced(&request, true).unwrap();
        let current = PortId::from(AuthorSitePlan::CURRENT.name);
        let mut snapshot =
            request.external_inputs[&PortId::from(AuthorSitePlan::EDITS.name)].clone();
        snapshot.schema = request.input_schemas[&current].clone();
        snapshot.payload = CURRENT.to_vec();
        request.produced_input_ports.clear();
        request.external_inputs.insert(current, snapshot);
        let error = verify_owner_validation(&request).unwrap_err();
        let diagnostic = validation_diagnostic(&error);
        assert_eq!(diagnostic.code, "planning.unknown_link_page");
        assert_eq!(diagnostic.item_index, Some(0));
        let message = diagnostic.temporal_message();
        assert!(!message.contains("private-missing-key"));
        assert_eq!(
            OwnerFailureDiagnosticV1::from_temporal_message(&message),
            Some(diagnostic)
        );
    }

    #[test]
    fn author_dispatch_requires_exact_ports_and_produces_a_repeatable_change_set() {
        TRUSTED_SEO_STEPS.get_or_init(|| trusted_owner_catalog(&"a".repeat(40)).unwrap());
        let contract = AuthorSitePlan::contract();
        let entry = registration(&contract.reference).unwrap();
        let mut ports = BTreeMap::from([(PortId::from("edits"), EDITS.to_vec())]);
        assert!(entry.execute_named(&ports, "tenant-a").is_err());
        ports.insert("extra".into(), CURRENT.to_vec());
        assert!(entry.validate_named(&ports, "tenant-a").is_err());
        assert!(entry.execute_named(&ports, "tenant-a").is_err());
        let mut invocation =
            admitted_one_node_invocation(&NormalizeSerpQueries::contract().reference, b"{}");
        invocation.checked_dispatch.operation = contract.reference;
        invocation.checked_dispatch.owner = contract.owner;
        let template = invocation
            .bound_inputs
            .remove(&PortId::from("input"))
            .unwrap();
        for (port, payload) in [("current", CURRENT), ("edits", EDITS)] {
            let id = ArtifactId::from(port);
            let mut input = template.clone();
            input.artifact_id = id.clone();
            input.source = ArtifactBinding::External { artifact: id };
            input.artifact.schema = contract.inputs[&PortId::from(port)].clone();
            input.artifact.payload = payload.to_vec();
            invocation.bound_inputs.insert(port.into(), input);
        }
        reseal_invocation(&mut invocation);
        let output = verify_owner_invocation(&invocation).unwrap();
        assert_eq!(
            output.receipt_bytes,
            verify_owner_invocation(&invocation).unwrap().receipt_bytes
        );
        let changes = &output.outputs[&PortId::from("changes")];
        assert_eq!(changes.schema, contract.outputs[&PortId::from("changes")]);
        let result: seo_steps::site_reconcile_operation::SiteChangesV1 =
            serde_json::from_slice(&changes.payload).unwrap();
        assert_eq!(result.tree.page_nodes[0].canonical_url_path, "/guides/");
    }

    #[test]
    fn projections_require_produced_observation_and_scoped_selection() {
        TRUSTED_SEO_STEPS.get_or_init(|| trusted_owner_catalog(&"a".repeat(40)).unwrap());
        for (installed, metric) in [
            (ProjectHttpProbe::contract(), "availability"),
            (ProjectPageSpeed::contract(), "performance"),
            (ProjectCrux::contract(), "lcp_ms"),
            (ProjectSearchConsole::contract(), "clicks"),
            (ProjectAnalytics::contract(), "sessions"),
        ] {
            verify_projection_preflight(installed, metric);
        }
    }

    fn verify_projection_preflight(installed: OperationContract, metric: &str) {
        let mut request = valid_owner_validation(
            &NormalizeSerpQueries::contract().reference,
            br#"{"run_id":"fixture","queries":[]}"#,
        );
        request.operation = installed.reference.clone();
        request.owner = installed.owner.clone();
        request.contract_hash = installed.fingerprint().unwrap();
        request.input_schemas = installed.inputs.clone();
        let selection = PortId::from("selection");
        let observation = PortId::from("observation");
        let mut artifact = request
            .external_inputs
            .remove(&PortId::from("input"))
            .unwrap();
        artifact.schema = installed.inputs[&selection].clone();
        artifact.payload = serde_json::to_vec(&serde_json::json!({
            "scope": {"tenant_id": "tenant-a", "context_key": "site"},
            "metric": metric,
        }))
        .unwrap();
        request.external_inputs.insert(selection.clone(), artifact);
        request.produced_input_ports.insert(observation.clone());
        assert!(verify_owner_validation_with_produced(&request, true).is_ok());
        assert!(verify_owner_validation_with_produced(&request, false).is_err());

        let mut foreign = request.clone();
        foreign.external_inputs.get_mut(&selection).unwrap().payload =
            serde_json::to_vec(&serde_json::json!({
                "scope": {"tenant_id": "foreign", "context_key": "site"},
                "metric": metric,
            }))
            .unwrap();
        let denied = verify_owner_validation_with_produced(&foreign, true).unwrap_err();
        let diagnostic = validation_diagnostic(&denied);
        assert_eq!(diagnostic.code, "monitoring.admission_denied");
        assert_eq!(diagnostic.item_index, None);

        let mut malformed = request.clone();
        malformed
            .external_inputs
            .get_mut(&selection)
            .unwrap()
            .payload = b"{}".to_vec();
        let denied = verify_owner_validation_with_produced(&malformed, true).unwrap_err();
        assert_eq!(
            validation_diagnostic(&denied).code,
            "monitoring.wire_invalid"
        );

        let mut external = request.clone();
        external.produced_input_ports.clear();
        let mut fake = external.external_inputs[&selection].clone();
        fake.schema = installed.inputs[&observation].clone();
        fake.payload = b"{}".to_vec();
        external.external_inputs.insert(observation.clone(), fake);
        assert!(verify_owner_validation_with_produced(&external, true).is_err());

        let mut wrong_port = request;
        wrong_port.produced_input_ports.clear();
        wrong_port.produced_input_ports.insert(selection.clone());
        let mut fake = wrong_port.external_inputs.remove(&selection).unwrap();
        fake.schema = installed.inputs[&observation].clone();
        wrong_port.external_inputs.insert(observation, fake);
        assert!(verify_owner_validation_with_produced(&wrong_port, true).is_err());
    }

    #[test]
    fn validate_only_denies_semantically_invalid_domain_input_before_child() {
        let op = NormalizeSerpQueries::contract().reference;
        let request = valid_owner_validation(&op, br#"{"run_id":"  ","queries":[]}"#);
        let err = verify_owner_validation(&request).unwrap_err();
        assert!(matches!(
            err.downcast_ref::<SeoStepsPureWireError>(),
            Some(SeoStepsPureWireError::DomainFailure { .. })
        ));
        assert_eq!(
            validation_diagnostic(&err),
            OwnerFailureDiagnosticV1::validation_rejected()
        );
    }

    fn reseal_invocation(invocation: &mut OwnerInvocationV1) {
        let dispatch_bytes = canonical_owner_dispatch_input_bytes(
            &invocation.bound_inputs,
            &invocation.command_bytes,
        )
        .unwrap();
        invocation.checked_dispatch.input_hash = owner_content_hash(&dispatch_bytes);
        invocation.checked_dispatch.execution_key = checked_execution_key(
            &invocation.checked_dispatch,
            &invocation.checked_dispatch.input_hash,
        )
        .unwrap();
    }

    fn admitted_one_node_invocation(operation: &OperationRef, input: &[u8]) -> OwnerInvocationV1 {
        let installed = contract(operation).unwrap();
        let scope = RunScope {
            tenant_id: "tenant-a".to_owned(),
            run_id: "business-run".to_owned(),
        };
        let artifact_id = ArtifactId::from("external-one-node-source");
        let bound_inputs = BTreeMap::from([(
            PortId::from("input"),
            BoundArtifactV1 {
                artifact_id: artifact_id.clone(),
                source: ArtifactBinding::External {
                    artifact: artifact_id,
                },
                artifact: AdmittedArtifactV1 {
                    schema: installed.inputs[&PortId::from("input")].clone(),
                    scope: scope.clone(),
                    provenance: "explicit-external-test-fixture-no-source-attestation".to_owned(),
                    payload: input.to_vec(),
                },
                produced_evidence: None,
            },
        )]);
        let checked_dispatch = CheckedDispatch {
            plan_hash: PlanHash("sealed-plan".to_owned()),
            scope: scope.clone(),
            instance: OperationInstanceId::from("seo-single-action"),
            operation: operation.clone(),
            owner: installed.owner,
            effects: BTreeSet::new(),
            idempotency: operation_protocol::IdempotencyPolicy::Pure,
            input_hash: String::new(),
            execution_key: String::new(),
        };
        let mut invocation = OwnerInvocationV1 {
            schema_revision: OWNER_INVOCATION_SCHEMA_REVISION,
            parent: TemporalExecutionIdentityV4 {
                workflow_id: operation_dag_parent_workflow_id_v2(&scope.run_id),
                run_id: "native-parent-server-run-id".to_owned(),
            },
            checked_dispatch,
            command_bytes: b"{}".to_vec(),
            bound_inputs,
        };
        reseal_invocation(&mut invocation);
        invocation
    }

    #[test]
    fn independent_one_node_dispatches_produce_typed_receipts() {
        TRUSTED_SEO_STEPS.get_or_init(|| trusted_owner_catalog(&"a".repeat(40)).unwrap());
        for (operation, payload) in sample_operations() {
            let invocation = admitted_one_node_invocation(&operation, payload);
            let first = verify_owner_invocation(&invocation).unwrap();
            let repeated = verify_owner_invocation(&invocation).unwrap();
            assert_eq!(first.receipt_bytes, repeated.receipt_bytes);
            assert_eq!(first.outputs.len(), 1);
            assert_eq!(
                first.outputs[&PortId::from("output")].payload,
                repeated.outputs[&PortId::from("output")].payload
            );
            assert!(serde_json::from_slice::<serde_json::Value>(
                &first.outputs[&PortId::from("output")].payload
            )
            .unwrap()
            .is_object());

            let mut changed = invocation.clone();
            changed.command_bytes = br#"{"unsafe":true}"#.to_vec();
            assert!(verify_owner_invocation(&changed).is_err());
            let mut foreign_tenant = invocation;
            foreign_tenant.checked_dispatch.scope.tenant_id = "foreign-tenant".into();
            assert!(verify_owner_invocation(&foreign_tenant).is_err());
        }
    }

    #[test]
    fn seo_steps_rejects_unattested_produced_input_even_with_consistent_hashes() {
        let (operation, payload) = &sample_operations()[0];
        let mut invocation = admitted_one_node_invocation(operation, payload);
        let input = invocation
            .bound_inputs
            .get_mut(&PortId::from("input"))
            .unwrap();
        let artifact_id = input.artifact_id.clone();
        let upstream_key = "b".repeat(64);
        let upstream = OperationInstanceId::from("unattested-upstream");
        let output_port = PortId::from("output");
        input.source = ArtifactBinding::Produced {
            producer: upstream.clone(),
            port: output_port.clone(),
            artifact: artifact_id.clone(),
        };
        input.produced_evidence = Some(ProducedArtifactEvidenceV1 {
            producer: upstream,
            port: output_port,
            artifact_id,
            dispatch_execution_key: upstream_key.clone(),
            child_workflow_id: owner_child_workflow_id_v2(&upstream_key),
            result_hash: "c".repeat(64),
            receipt_hash: "d".repeat(64),
            payload_hash: owner_content_hash(&input.artifact.payload),
        });
        reseal_invocation(&mut invocation);
        let catalog =
            TRUSTED_SEO_STEPS.get_or_init(|| trusted_owner_catalog(&"a".repeat(40)).unwrap());
        invocation.verify_integrity(catalog).unwrap();
        let error = verify_owner_invocation(&invocation).unwrap_err();
        assert!(error
            .to_string()
            .contains("independently attested Temporal History"));
    }

    #[test]
    fn seo_steps_revalidates_typed_payload_after_reshashed_owner_invocation() {
        let catalog =
            TRUSTED_SEO_STEPS.get_or_init(|| trusted_owner_catalog(&"a".repeat(40)).unwrap());
        for (operation, payload) in sample_operations() {
            let mut invocation = admitted_one_node_invocation(&operation, payload);
            invocation
                .bound_inputs
                .get_mut(&PortId::from("input"))
                .unwrap()
                .artifact
                .payload = br#"{"unexpected":true}"#.to_vec();
            reseal_invocation(&mut invocation);
            invocation.verify_integrity(catalog).unwrap();
            assert!(verify_owner_invocation(&invocation).is_err());
        }
    }

    #[test]
    fn trusted_catalog_exactly_matches_real_owner_schemas() {
        assert!(trusted_owner_catalog("dev").is_err());
        assert!(trusted_owner_catalog(&"0".repeat(40)).is_err());
        let build_id = "a".repeat(40);
        let installed = trusted_owner_catalog(&build_id).unwrap();
        let document = trusted_catalog_document_v3(&build_id).unwrap();
        assert_eq!(document["schema_revision"], 3);
        let entries = document["entries"].as_array().unwrap();
        assert_eq!(entries.len(), sample_operations().len() + 13);
        for contract in [
            AuthorSitePlan::contract(),
            ValidatePublishingPreview::contract(),
            DetectPublishingRebuildImpact::contract(),
            seo_steps::graph_impact::DetectPublishingRebuildImpactV2::contract(),
            seo_steps::owner_pure_operations::graph_links::RecommendInternalLinksV2::contract(),
            CompareMonitoringPages::contract(),
            ProjectHttpProbe::contract(),
            ProjectPageSpeed::contract(),
            ProjectCrux::contract(),
            ProjectSearchConsole::contract(),
            ProjectAnalytics::contract(),
        ] {
            assert_eq!(
                installed.catalog().contract(&contract.reference),
                Some(&contract)
            );
            let entry = entries
                .iter()
                .find(|entry| {
                    entry["contract"]["reference"]
                        == serde_json::to_value(&contract.reference).unwrap()
                })
                .unwrap();
            let schemas = seo_steps_owner_schemas().unwrap();
            let schema = &schemas[&contract.reference];
            schema.validate(&contract).unwrap();
            assert_eq!(entry["contract"], serde_json::to_value(&contract).unwrap());
            assert_eq!(entry["route"]["build_id"], build_id.as_str());
            assert_eq!(entry["route"]["task_queue"], OWNER_QUEUE_V1);
            assert_eq!(
                entry["route"]["workflow_type"],
                OWNER_OPERATION_CHILD_TYPE_V1
            );
            assert_eq!(entry["owner_schema"], serde_json::to_value(schema).unwrap());
        }
        let check = CheckCmsReviewDecision::contract();
        assert_eq!(installed.catalog().contract(&check.reference), Some(&check));
        seo_steps_owner_schemas().unwrap()[&check.reference]
            .validate(&check)
            .unwrap();
        let reconcile = ReconcileSite::contract();
        assert_eq!(
            installed.catalog().contract(&reconcile.reference),
            Some(&reconcile)
        );
        seo_steps_owner_schemas().unwrap()[&reconcile.reference]
            .validate(&reconcile)
            .unwrap();
        for (operation, _) in sample_operations() {
            let contract = contract(&operation).unwrap();
            assert_eq!(
                installed
                    .catalog()
                    .contract(&operation)
                    .unwrap()
                    .owner
                    .as_str(),
                "seo_steps"
            );
            let entry = entries
                .iter()
                .find(|entry| entry["contract"]["reference"]["id"] == operation.id.as_str())
                .unwrap();
            assert_eq!(entry["contract"], serde_json::to_value(&contract).unwrap());
            assert_eq!(entry["route"]["build_id"], build_id.as_str());
            assert_eq!(entry["route"]["task_queue"], OWNER_QUEUE_V1);
            assert_eq!(
                entry["route"]["workflow_type"],
                OWNER_OPERATION_CHILD_TYPE_V1
            );
            assert_eq!(
                entry["owner_schema"],
                serde_json::to_value(&seo_steps_owner_schemas().unwrap()[&operation]).unwrap()
            );
        }
        assert!(installed
            .catalog()
            .contract(&OperationRef {
                id: "seo_steps.untrusted_network_call".into(),
                revision: 1,
            })
            .is_none());
    }
}
