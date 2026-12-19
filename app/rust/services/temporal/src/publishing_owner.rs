//! Native Publishing owner mode of the existing Temporal runtime.
//! One native publication queue owns Astro and media effects; no route is
//! installed by compilation or catalog export. The narrow authority LOGIN is distinct
//! from the existing trusted infrastructure executor. Never grant raw private
//! SQL to the authority LOGIN.
use std::{collections::BTreeMap, path::PathBuf, sync::Arc, time::Duration};

use anyhow::{ensure, Context, Result};
use infrastructure::adapters::publishing_owner_adapter::{
    PublishingOwnerAdapter, PublishingOwnerDecision, PublishingOwnerError,
};
use operation_protocol::{
    enforce_json_budget, owner_content_hash, AdmittedArtifactV1, OperationContract, OperationRef,
    OwnerInvocationV1, OwnerResultV1, OwnerValidationRequestV1, OwnerValidationResultV1,
    PinnedOwnerOperationSchemaV3, PinnedOwnerRouteV1, TemporalExecutionIdentityV4,
    TrustedRouteCatalog, DAG_MAX_RESULT_BYTES, OWNER_OPERATION_CHILD_TYPE_V1,
};
use seo_steps::publishing_operations::{
    prepare_publishing_effect_invocation, publishing_effect_contracts,
    publishing_effect_owner_schemas, validate_publishing_effect_request, PublishingFailureV1,
};
use serde::Serialize;
use temporalio_client::{Client, WorkflowHistory};
use temporalio_macros::{activities, workflow, workflow_methods};
use temporalio_sdk::activities::{ActivityContext, ActivityError};
use temporalio_sdk::runtime::RuntimeOptions;
use temporalio_sdk::workflow_replayer::{WorkflowReplayer, WorkflowReplayerOptions};
use temporalio_sdk::{
    ActivityCloseTimeouts, ActivityOptions, ApplicationFailure, Runtime, Worker, WorkerOptions,
    WorkflowContext, WorkflowContextView, WorkflowResult, WorkflowTermination,
};
use uuid::Uuid;

const PUBLICATION_QUEUE: &str = "alegria-publication-owner-v1";

fn contract(operation: &OperationRef) -> Result<OperationContract> {
    publishing_effect_contracts()
        .into_iter()
        .find(|contract| &contract.reference == operation)
        .context("unknown Publishing effect")
}

fn route(contract: &OperationContract, build: &str) -> Result<PinnedOwnerRouteV1> {
    ensure!(
        contract.owner.as_str() == "publication_runtime",
        "invalid Publishing contract owner"
    );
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
        task_queue: PUBLICATION_QUEUE.into(),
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
    route: PinnedOwnerRouteV1,
    owner_schema: PinnedOwnerOperationSchemaV3,
    contract: OperationContract,
    parameter_schema: ParameterSchema,
    #[serde(skip_serializing_if = "Option::is_none")]
    native_effect_admission: Option<trusted_owner_catalog::NativeEffectAdmissionV1>,
}

#[derive(Serialize)]
struct Catalog {
    schema_revision: u16,
    entries: Vec<CatalogEntry>,
}

fn build_catalog(build: &str) -> Result<Catalog> {
    let schemas = publishing_effect_owner_schemas()?;
    let entries = publishing_effect_contracts()
        .into_iter()
        .map(|contract| {
            Ok(CatalogEntry {
                route: route(&contract, build)?,
                owner_schema: schemas[&contract.reference].clone(),
                native_effect_admission: match contract.reference.id.as_str() {
                    "media.asset.inspect"
                    | "media.asset.materialize"
                    | "media.asset.rendition"
                    | "publishing.astro.build"
                    | "publishing.preview.build"
                    | "publishing.preview.read"
                    | "quality.browser.observe_private"
                    | "publishing.release.prepare"
                    | "publishing.release.check_astro"
                    | "publishing.release.deliver_astro"
                    | "publishing.release.verify_astro" => {
                        Some(trusted_owner_catalog::NativeEffectAdmissionV1::LocalPolicyV1)
                    }
                    _ => None,
                },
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
    Ok(serde_json::to_string(&build_catalog(build)?)?)
}

fn failure_diagnostic(failure: PublishingFailureV1, retryable: bool) -> ActivityError {
    use operation_protocol::owner_failure_diagnostic::OwnerFailureDiagnosticV1;

    // The closed enum supplies a bounded public code, never a provider
    // message, private path, SQL text or input data.
    let code = match failure {
        PublishingFailureV1::InvalidInput => "invalid_input",
        PublishingFailureV1::InputTooLarge => "input_too_large",
        PublishingFailureV1::InvalidPath => "invalid_path",
        PublishingFailureV1::IdentityMismatch => "identity_mismatch",
        PublishingFailureV1::ContentMismatch => "content_mismatch",
        PublishingFailureV1::AuthorityMissing => "authority_missing",
        PublishingFailureV1::StaleRelease => "stale_release",
        PublishingFailureV1::StorageUnavailable => "storage_unavailable",
        PublishingFailureV1::DeliveryUnavailable => "delivery_unavailable",
        PublishingFailureV1::ReadbackMismatch => "readback_mismatch",
        PublishingFailureV1::BrowserUnavailable => "browser_unavailable",
        PublishingFailureV1::BrowserDriverUnavailable => "browser_driver_unavailable",
        PublishingFailureV1::BrowserNotInstalled => "browser_not_installed",
        PublishingFailureV1::BrowserSandboxUnavailable => "browser_sandbox_unavailable",
        PublishingFailureV1::BrowserProtocolMismatch => "browser_protocol_mismatch",
        PublishingFailureV1::BrowserTimedOut => "browser_timed_out",
        PublishingFailureV1::BrowserNavigationFailed => "browser_navigation_failed",
        PublishingFailureV1::BrowserMeasurementFailed => "browser_measurement_failed",
        PublishingFailureV1::BrowserCleanupFailed => "browser_cleanup_failed",
        PublishingFailureV1::BrowserNetworkNotAdmitted => "browser_network_not_admitted",
        PublishingFailureV1::BrowserNetworkCaptureFailed => "browser_network_capture_failed",
        PublishingFailureV1::BrowserDnsUnavailable => "browser_dns_unavailable",
        PublishingFailureV1::BrowserUnsafeDestination => "browser_unsafe_destination",
        PublishingFailureV1::BrowserTlsPeerMismatch => "browser_tls_peer_mismatch",
        PublishingFailureV1::BrowserRobotsDenied => "browser_robots_denied",
        PublishingFailureV1::BrowserNetworkBudgetExceeded => "browser_network_budget_exceeded",
        PublishingFailureV1::BrowserRedirectRejected => "browser_redirect_rejected",
        PublishingFailureV1::BrowserResponseRejected => "browser_response_rejected",
        PublishingFailureV1::BrowserContentIntegrityFailed => "browser_content_integrity_failed",
    };
    let diagnostic = OwnerFailureDiagnosticV1 {
        code: format!("publishing.{code}"),
        item_index: None,
    };
    eprintln!("PUBLISHING_OWNER_FAILURE={}", diagnostic.code);
    let error = std::io::Error::other(diagnostic.temporal_message());
    ActivityError::application(if retryable {
        ApplicationFailure::new(error)
    } else {
        ApplicationFailure::non_retryable(error)
    })
}

fn terminal(failure: PublishingFailureV1) -> ActivityError {
    failure_diagnostic(failure, false)
}

fn astro_reconcilable_operation(operation: &OperationRef) -> bool {
    operation.revision == 1
        && matches!(
            operation.id.as_str(),
            "publishing.release.deliver_astro" | "publishing.release.verify_astro"
        )
}

// After the exact owner attempt has been recorded, only an inconclusive
// readback may request another observation. The SQL owner fence will return
// reconciliation mode, not a second upload permit.
fn retry_astro_readback(operation: &OperationRef, failure: &PublishingFailureV1) -> bool {
    astro_reconcilable_operation(operation)
        && matches!(failure, PublishingFailureV1::ReadbackMismatch)
}

fn execution_error(operation: &OperationRef, error: PublishingOwnerError) -> ActivityError {
    match error {
        PublishingOwnerError::Failure(failure) => {
            let retryable = retry_astro_readback(operation, &failure);
            failure_diagnostic(failure, retryable)
        }
        other => adapter_error(other),
    }
}

fn publication_activity_options(operation: &OperationRef) -> ActivityOptions {
    let mut options = ActivityOptions::schedule_to_close_timeout(Duration::from_secs(600));
    if astro_reconcilable_operation(operation) {
        // A lost worker must not consume the entire operation budget.
        // This is a per-attempt execution deadline, not a propagation sleep.
        // The persisted reservation prevents overlapping attempts from
        // ever starting a second upload.
        options.close_timeouts = ActivityCloseTimeouts::ScheduleAndStartToClose {
            schedule_to_close: Duration::from_secs(600),
            start_to_close: Duration::from_secs(240),
        };
    }
    options.retry_policy = Some(
        temporalio_common::RetryPolicy::builder()
            .maximum_attempts(3)
            .build(),
    );
    options
}

fn workflow_error(_: impl std::fmt::Display) -> WorkflowTermination {
    use operation_protocol::owner_failure_diagnostic::OwnerFailureDiagnosticV1;

    let diagnostic = OwnerFailureDiagnosticV1 {
        code: "publishing.invalid_input".into(),
        item_index: None,
    };
    WorkflowTermination::failed_application(ApplicationFailure::non_retryable(
        std::io::Error::other(diagnostic.temporal_message()),
    ))
}

fn adapter_error(error: PublishingOwnerError) -> ActivityError {
    match error {
        PublishingOwnerError::AuthorityPending => ActivityError::application(
            ApplicationFailure::new(std::io::Error::other("publishing.authority_pending")),
        ),
        PublishingOwnerError::StoragePending => {
            failure_diagnostic(PublishingFailureV1::StorageUnavailable, true)
        }
        PublishingOwnerError::Failure(failure) => terminal(failure),
    }
}

struct PublishingActivities {
    adapter: PublishingOwnerAdapter,
    client: Client,
    namespace: String,
    routes: TrustedRouteCatalog,
    task_queue: &'static str,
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
            || operation.owner.as_str() != "publication_runtime"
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
        let run = Uuid::parse_str(&checked.scope.run_id).map_err(|_| terminal(F::InvalidInput))?;
        let decision = self
            .adapter
            .begin(run, invocation, &execution, observed.parent_start_bytes())
            .await
            .map_err(adapter_error)?;
        let (authority, permit, reconcile_only) = match decision {
            PublishingOwnerDecision::First(authority, permit) => (authority, permit, false),
            PublishingOwnerDecision::Reconcile(authority, permit) => (authority, permit, true),
            PublishingOwnerDecision::Confirmed(result) => {
                result
                    .verify_integrity(checked, &self.routes)
                    .map_err(|_| terminal(F::IdentityMismatch))?;
                return Ok(*result);
            }
            PublishingOwnerDecision::Uncertain => return Err(terminal(F::DeliveryUnavailable)),
        };
        let output = self
            .adapter
            .execute(
                run,
                &authority,
                &checked.operation,
                &checked.execution_key,
                prepared,
                reconcile_only,
            )
            .await
            .map_err(|error| execution_error(&checked.operation, error))?;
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
        self.adapter
            .confirm(run, &checked.execution_key, permit, &result)
            .await
            .map_err(adapter_error)?;
        Ok(result)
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
        let options = publication_activity_options(&invocation.checked_dispatch.operation);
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
    for contract in publishing_effect_contracts() {
        ensure!(
            bundle.routes.catalog().contract(&contract.reference) == Some(&contract)
                && bundle.routes.trusted_snapshot_for([&contract.reference])?
                    == vec![route(&contract, &build)?],
            "installed Publishing route mismatch"
        );
        bundle.verify_caller_schema(&contract.reference, &schemas[&contract.reference])?;
    }
    let adapter = PublishingOwnerAdapter::from_env().await?;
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
            adapter,
            client: client.clone(),
            namespace,
            routes: bundle.routes,
            task_queue,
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
    fn only_astro_delivery_and_verification_retry_inconclusive_readback() {
        use PublishingFailureV1 as F;
        for contract in publishing_effect_contracts() {
            let operation = &contract.reference;
            let reconcilable = matches!(
                operation.id.as_str(),
                "publishing.release.deliver_astro" | "publishing.release.verify_astro"
            );
            assert_eq!(
                retry_astro_readback(operation, &F::ReadbackMismatch),
                reconcilable
            );
            for failure in [
                F::AuthorityMissing,
                F::IdentityMismatch,
                F::ContentMismatch,
                F::StaleRelease,
                F::DeliveryUnavailable,
                F::StorageUnavailable,
            ] {
                assert!(!retry_astro_readback(operation, &failure));
            }
            let options = publication_activity_options(operation);
            if reconcilable {
                assert!(matches!(
                    options.close_timeouts,
                    ActivityCloseTimeouts::ScheduleAndStartToClose {
                        schedule_to_close,
                        start_to_close,
                    } if schedule_to_close == Duration::from_secs(600)
                        && start_to_close == Duration::from_secs(240)
                ));
            } else {
                assert!(!matches!(
                    options.close_timeouts,
                    ActivityCloseTimeouts::ScheduleAndStartToClose { .. }
                ));
            }
        }
    }

    #[test]
    fn exact_routes_use_only_the_native_publication_queue() {
        let build = "a".repeat(40);
        let document = export_catalog(&build).unwrap();
        let contracts = publishing_effect_contracts();
        assert_eq!(contracts.len(), 14);
        assert!(parse_queue("postgres_store").is_err());
        assert_eq!(
            parse_queue("publication_runtime").unwrap(),
            PUBLICATION_QUEUE
        );
        let exported = build_catalog(&build).unwrap();
        let expected_operations = contracts
            .iter()
            .map(|contract| contract.reference.clone())
            .collect::<Vec<_>>();
        let assembled = trusted_owner_catalog::assemble_v3_owner_catalog(
            &[document.as_bytes().to_vec()],
            &expected_operations,
            &build,
        )
        .unwrap();
        let audit = trusted_owner_catalog::audit_v3_owner_schemas(&assembled, &expected_operations)
            .unwrap();
        assert_eq!(audit.operations.len(), expected_operations.len());
        for contract in contracts {
            use trusted_owner_catalog::NativeEffectAdmissionV1;
            let expected = match contract.reference.id.as_str() {
                "media.asset.inspect"
                | "media.asset.materialize"
                | "media.asset.rendition"
                | "publishing.astro.build"
                | "publishing.preview.build"
                | "publishing.preview.read"
                | "quality.browser.observe_private"
                | "publishing.release.prepare"
                | "publishing.release.check_astro"
                | "publishing.release.deliver_astro"
                | "publishing.release.verify_astro" => Some(NativeEffectAdmissionV1::LocalPolicyV1),
                _ => None,
            };
            let entry = exported
                .entries
                .iter()
                .find(|entry| entry.contract.reference == contract.reference)
                .unwrap();
            assert_eq!(entry.native_effect_admission, expected);
            assert!(document.contains(contract.reference.id.as_str()));
            assert_eq!(
                route(&contract, &build).unwrap().task_queue,
                PUBLICATION_QUEUE
            );
            assert!(route(&contract, "dev").is_err());
        }
    }
}
