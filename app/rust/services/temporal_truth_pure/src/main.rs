//! Independently deployable native Temporal pure Truth owner.
//!
//! Implements the frozen OwnerValidateV1 and OwnerOperationV1 child ABI on a
//! distinct queue. No SQL, crawler or provider SDK is reachable. The generic
//! V2 parent owns RunScope and route pins. The conditional adjudication
//! preview accepts typed independent inputs or an attested compatible
//! Produced assertions port. External evidence and policy remain unauthenticated.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{ensure, Context, Result};
use operation_protocol::{
    operation_dag_parent_workflow_id_v2, owner_child_workflow_id_v2, owner_content_hash,
    owner_validation_child_workflow_id_v1, AdmittedArtifactV1, ArtifactBinding, Operation,
    OperationContract, OperationRef, OwnerInvocationV1, OwnerResultV1, OwnerValidationRequestV1,
    OwnerValidationResultV1, PinnedOwnerRouteV1, PortId, TemporalExecutionIdentityV4,
    TrustedRouteCatalog, OWNER_OPERATION_CHILD_TYPE_V1,
};
use temporalio_client::{Client, ClientOptions, Connection, ConnectionOptions, WorkflowHistory};
use temporalio_common::RetryPolicy;
use temporalio_macros::{activities, workflow, workflow_methods};
use temporalio_sdk::activities::{ActivityContext, ActivityError};
use temporalio_sdk::runtime::RuntimeOptions;
use temporalio_sdk::workflow_replayer::{WorkflowReplayer, WorkflowReplayerOptions};
use temporalio_sdk::{
    ActivityCloseTimeouts, ActivityOptions, ApplicationFailure, Runtime, Worker, WorkerOptions,
    WorkflowContext, WorkflowContextView, WorkflowResult, WorkflowTermination,
};
use truth_domain::knowledge_operations::{
    AssessKnowledgeCoverage, ClassifyKnowledgeConflicts, ValidateKnowledgeClaims,
    ValidateKnowledgeSchema,
};
use truth_domain::operation_owner_schema_json::{
    execute_truth_pure_ports, truth_pure_operation_owner_schemas, validate_knowledge_tenant,
    validate_truth_pure_port,
};
use truth_domain::operations::{
    AdjudicateFactsV1, BuildFactAssertionsV1, DetectContradictionsV1, JudgeCompletenessV1,
    ResolveFactConflictV1, ValidateTruthCandidateV1,
};
use url::Url;

const OWNER_QUEUE_V1: &str = "alegria-truth-pure-owner-v1";
const OWNER_LIVE_OPT_IN: &str = "ALEGRIA_ENABLE_TRUTH_PURE_OWNER_V1";
const PRODUCED_HISTORY_PATCH: &str = "truth-produced-history-v1";
static TRUSTED_TRUTH: OnceLock<TrustedRouteCatalog> = OnceLock::new();

fn invalid_input(reason: impl std::fmt::Display) -> WorkflowTermination {
    WorkflowTermination::failed_application(ApplicationFailure::non_retryable(
        std::io::Error::other(format!("Truth pure owner denied typed input: {reason}")),
    ))
}

fn owner_contracts() -> Result<operation_protocol::ContractCatalog> {
    let mut catalog = operation_protocol::ContractCatalog::default();
    catalog.register::<JudgeCompletenessV1>()?;
    catalog.register::<DetectContradictionsV1>()?;
    catalog.register::<ValidateTruthCandidateV1>()?;
    catalog.register::<BuildFactAssertionsV1>()?;
    catalog.register::<ResolveFactConflictV1>()?;
    catalog.register::<AdjudicateFactsV1>()?;
    catalog.register::<ValidateKnowledgeSchema>()?;
    catalog.register::<ValidateKnowledgeClaims>()?;
    catalog.register::<ClassifyKnowledgeConflicts>()?;
    catalog.register::<AssessKnowledgeCoverage>()?;
    Ok(catalog)
}

fn contract(operation: &OperationRef) -> Result<OperationContract> {
    owner_contracts()?
        .contract(operation)
        .cloned()
        .context("unregistered Truth pure operation")
}

/// The command is deliberately *only* an empty owner-authored settings DTO;
/// all actual operation input is the immutable typed artifact on port input.
/// No untrusted run can choose another owner, effect, route, or provider URL.
fn supports_produced(operation: &OperationRef, port: &PortId) -> bool {
    operation == &AdjudicateFactsV1::contract().reference && port.as_str() == "assertions"
}

fn verify_owner_validation_with_produced(
    request: &OwnerValidationRequestV1,
    produced_enabled: bool,
) -> Result<()> {
    request.validate_shape()?;
    let installed = contract(&request.operation)?;
    ensure!(
        request.owner == installed.owner
            && request.contract_hash == installed.fingerprint()?
            && request.input_schemas == installed.inputs
            && request.command_bytes == b"{}",
        "Truth ValidateOnly rejects foreign contract or settings"
    );
    ensure!(
        request
            .produced_input_ports
            .iter()
            .all(|port| produced_enabled && supports_produced(&request.operation, port)),
        "Truth Produced input requires independently attested Temporal History"
    );
    if !request.produced_input_ports.is_empty() {
        let catalog = TRUSTED_TRUTH.get().context("Truth owner catalog missing")?;
        let pinned = catalog.trusted_snapshot_for([&request.operation])?;
        ensure!(
            pinned.len() == 1
                && pinned[0].task_queue == OWNER_QUEUE_V1
                && request.parent.workflow_id
                    == operation_dag_parent_workflow_id_v2(&request.scope.run_id),
            "Truth Produced validation is outside the installed owner route or parent"
        );
    }
    for (port, external) in &request.external_inputs {
        validate_truth_pure_port(&request.operation, port, &external.payload)
            .map_err(|error| anyhow::anyhow!("invalid Truth typed input: {error:?}"))?;
        validate_knowledge_tenant(
            &request.operation,
            &external.payload,
            &request.scope.tenant_id,
        )
        .map_err(|error| anyhow::anyhow!("invalid Truth knowledge tenant: {error:?}"))?;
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
    let catalog = TRUSTED_TRUTH
        .get()
        .context("Truth owner catalog is not installed")?;
    invocation.verify_integrity(catalog)?;
    ensure!(
        invocation.bound_inputs.iter().all(|(port, bound)| {
            matches!(&bound.source, ArtifactBinding::External { .. })
                || (produced_enabled
                    && supports_produced(&invocation.checked_dispatch.operation, port))
        }),
        "Truth Produced input requires independently attested Temporal History"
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
        "Truth owner refuses foreign scope, owner or settings"
    );
    Ok((catalog, installed))
}

fn execute_checked(
    invocation: &OwnerInvocationV1,
    catalog: &TrustedRouteCatalog,
    installed: &OperationContract,
) -> Result<OwnerResultV1> {
    let checked = &invocation.checked_dispatch;
    let inputs = invocation
        .bound_inputs
        .iter()
        .map(|(port, bound)| (port.clone(), bound.artifact.payload.as_slice()))
        .collect();
    for bound in invocation.bound_inputs.values() {
        validate_knowledge_tenant(
            &checked.operation,
            &bound.artifact.payload,
            &checked.scope.tenant_id,
        )
        .map_err(|error| anyhow::anyhow!("invalid Truth knowledge tenant: {error:?}"))?;
    }
    let output_bytes = execute_truth_pure_ports(&checked.operation, &inputs)
        .map_err(|error| anyhow::anyhow!("Truth pure execution rejected: {error:?}"))?;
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
        .get(&PortId::from("output"))
        .context("Truth output schema missing")?;
    let result = OwnerResultV1 {
        dispatch_execution_key: checked.execution_key.clone(),
        outputs: BTreeMap::from([(
            PortId::from("output"),
            AdmittedArtifactV1 {
                schema: output_schema.clone(),
                scope: checked.scope.clone(),
                provenance: "truth.pure.v1:unattested_source".to_owned(),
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
    execute_checked(invocation, catalog, &installed)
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
            && request
                .produced_input_ports
                .iter()
                .all(|port| supports_produced(&request.operation, port))
            && ctx.patched(PRODUCED_HISTORY_PATCH);
        if produced_enabled
            && ctx.info().workflow_id()
                != owner_validation_child_workflow_id_v1(
                    &request.parent,
                    &request.plan_hash,
                    &request.instance,
                )
        {
            return Err(invalid_input("unexpected Truth ValidateOnly identity"));
        }
        verify_owner_validation_with_produced(&request, produced_enabled).map_err(|_| {
            let diagnostic =
                operation_protocol::owner_failure_diagnostic::OwnerFailureDiagnosticV1::validation_rejected();
            WorkflowTermination::failed_application(ApplicationFailure::non_retryable(
                std::io::Error::other(diagnostic.temporal_message()),
            ))
        })?;
        OwnerValidationResultV1::accepted(&request).map_err(invalid_input)
    }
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
        let produced_enabled = invocation.bound_inputs.iter().any(|(port, bound)| {
            matches!(&bound.source, ArtifactBinding::Produced { .. })
                && supports_produced(&invocation.checked_dispatch.operation, port)
        }) && ctx.patched(PRODUCED_HISTORY_PATCH);
        let (catalog, installed) =
            checked_invocation(&invocation, produced_enabled).map_err(invalid_input)?;
        if produced_enabled {
            if ctx.info().workflow_id()
                != owner_child_workflow_id_v2(&invocation.checked_dispatch.execution_key)
            {
                return Err(invalid_input("unexpected Truth operation Child identity"));
            }
            let mut options = ActivityOptions::start_to_close_timeout(Duration::from_secs(15));
            options.close_timeouts = ActivityCloseTimeouts::ScheduleAndStartToClose {
                schedule_to_close: Duration::from_secs(45),
                start_to_close: Duration::from_secs(15),
            };
            options.retry_policy = Some(RetryPolicy::builder().maximum_attempts(3).build());
            ctx.execute_activity(
                TruthHistoryActivities::attest_truth_owner_history_v1,
                invocation.clone(),
                options,
            )
            .await?;
        }
        execute_checked(&invocation, catalog, &installed).map_err(invalid_input)
    }
}

struct TruthHistoryActivities {
    client: Client,
    namespace: String,
}

#[activities]
impl TruthHistoryActivities {
    #[activity(name = "attest_truth_owner_history_v1")]
    async fn attest_truth_owner_history_v1(
        self: Arc<Self>,
        ctx: ActivityContext,
        invocation: OwnerInvocationV1,
    ) -> Result<(), ActivityError> {
        self.verify_history(&ctx, &invocation).await.map_err(|_| {
            ActivityError::application(ApplicationFailure::new(std::io::Error::other(
                "truth_owner_history_unverified",
            )))
        })
    }
}

impl TruthHistoryActivities {
    async fn verify_history(
        &self,
        ctx: &ActivityContext,
        invocation: &OwnerInvocationV1,
    ) -> Result<()> {
        let (catalog, _) = checked_invocation(invocation, true)?;
        ensure!(
            invocation.bound_inputs.iter().any(|(port, bound)| {
                matches!(&bound.source, ArtifactBinding::Produced { .. })
                    && supports_produced(&invocation.checked_dispatch.operation, port)
            }),
            "Truth History Activity is restricted to the assertions port"
        );
        let info = ctx.info();
        ensure!(
            info.workflow_type.as_deref() == Some(OWNER_OPERATION_CHILD_TYPE_V1)
                && info.task_queue == OWNER_QUEUE_V1,
            "History attestation belongs to the Truth owner Child"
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
        // This is a conditional preview, not authoritative adjudication.
        // The installed contract and observed producer result establish type
        // and lineage; a fixed TR-01 predecessor is not a semantic requirement.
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

fn immutable_build_id(value: &str) -> bool {
    value.len() == 40
        && value.bytes().all(|byte| byte.is_ascii_hexdigit())
        && value.bytes().any(|byte| byte != b'0')
}

/// Compile this owner's routes on its fixed Task Queue.
/// A deployment-owned combined catalog is checked separately before use.
fn trusted_owner_catalog(build_id: &str) -> Result<TrustedRouteCatalog> {
    ensure!(
        immutable_build_id(build_id),
        "WORKER_BUILD_ID must be 40-hex Git SHA"
    );
    let schemas = truth_pure_operation_owner_schemas()?;
    ensure!(
        schemas.len() == owner_contracts()?.contracts().count(),
        "all Truth owner schemas are required"
    );
    let mut trusted = TrustedRouteCatalog::default();
    for operation in schemas.keys().cloned() {
        let installed = contract(&operation)?;
        schemas
            .get(&operation)
            .context("compiled Truth structural schema missing")?
            .validate(&installed)?;
        trusted.register(
            installed.clone(),
            PinnedOwnerRouteV1 {
                operation,
                owner: installed.owner.clone(),
                contract_hash: installed.fingerprint()?,
                workflow_type: OWNER_OPERATION_CHILD_TYPE_V1.to_owned(),
                task_queue: OWNER_QUEUE_V1.to_owned(),
                build_id: build_id.to_owned(),
            },
        )?;
    }
    Ok(trusted)
}

/// Export exactly this binary's compiled owner contracts, routes and DTO
/// schemas. Printing a catalog does not install it or authorize execution:
/// the operator must independently install it under the trusted root.
fn trusted_catalog_document_v3(build_id: &str) -> Result<serde_json::Value> {
    let routes = trusted_owner_catalog(build_id)?;
    let schemas = truth_pure_operation_owner_schemas()?;
    let mut entries = Vec::with_capacity(schemas.len());
    for operation in schemas.keys().cloned() {
        let installed = routes
            .catalog()
            .contract(&operation)
            .context("compiled Truth contract missing from trusted routes")?;
        let route = routes
            .trusted_snapshot_for([&operation])?
            .into_iter()
            .next()
            .context("compiled Truth route missing")?;
        let owner_schema = schemas
            .get(&operation)
            .context("compiled Truth owner DTO schema missing")?;
        owner_schema.validate(installed)?;
        entries.push(serde_json::json!({
            "contract": installed,
            "route": route,
            "parameter_schema": {"type": "object", "additionalProperties": false},
            "owner_schema": owner_schema,
        }));
    }
    ensure!(
        entries.len() == schemas.len(),
        "unexpected Truth owner DTO schema count"
    );
    Ok(serde_json::json!({"schema_revision": 3, "entries": entries}))
}

fn install_catalog() -> Result<()> {
    let build_id = std::env::var("WORKER_BUILD_ID")?;
    let compiled = trusted_owner_catalog(&build_id)?;
    let catalog = if let Some(path) = std::env::var_os("TEMPORAL_OPERATION_DAG_CATALOG_PATH") {
        let bundle = trusted_owner_catalog::load_trusted_owner_bundle(Path::new(&path))?;
        bundle.verify_compiled_owner_routes(&compiled, &truth_pure_operation_owner_schemas()?)?;
        bundle.routes
    } else {
        compiled
    };
    TRUSTED_TRUTH
        .set(catalog)
        .map_err(|_| anyhow::anyhow!("Truth owner catalog already installed"))
}

async fn connect_client(endpoint: &str, namespace: &str) -> Result<Client> {
    let options = ConnectionOptions::new(Url::parse(endpoint)?)
        .identity(format!("alegria-truth-pure-owner:{}", std::process::id()))
        .build();
    let connection = Connection::connect(options).await?;
    Client::new(connection, ClientOptions::new(namespace).build())
        .map_err(|error| anyhow::anyhow!("{error}"))
}

async fn run_worker() -> Result<()> {
    ensure!(
        std::env::var(OWNER_LIVE_OPT_IN).as_deref() == Ok("true"),
        "Truth pure owner requires explicit opt-in"
    );
    if let Ok(queue) = std::env::var("TEMPORAL_TRUTH_OWNER_QUEUE") {
        ensure!(queue == OWNER_QUEUE_V1, "untrusted Truth Task Queue");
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
        .register_activities(TruthHistoryActivities {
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
        .map_err(|error| anyhow::anyhow!("invalid Truth owner History: {error}"))?;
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
            "unknown Truth owner command"
        );
        let path = args.next().context("missing Truth History path")?;
        ensure!(args.next().is_none(), "unexpected Truth replay argument");
        replay_history(Path::new(&path)).await?;
        println!("CI_TEMPORAL_TRUTH_PURE_OWNER_REPLAY=PASS");
        return Ok(());
    }
    run_worker().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use operation_protocol::{
        canonical_owner_dispatch_input_bytes, checked_execution_key, ArtifactId, BoundArtifactV1,
        CheckedDispatch, OperationInstanceId, OperationOwnerId, PlanHash,
        ProducedArtifactEvidenceV1, RunScope, OWNER_INVOCATION_SCHEMA_REVISION,
        OWNER_VALIDATION_SCHEMA_REVISION_V1,
    };
    use std::collections::BTreeSet;

    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../crates/truth_domain/tests/fixtures/knowledge_operation_samples.rs"
    ));

    fn truth_samples() -> Vec<(OperationRef, Vec<u8>)> {
        let mut samples = vec![
            (
                JudgeCompletenessV1::contract().reference,
                br#"{"section_id":"s1","raw_text":"Fee is EUR 25","source_numeric_tokens":["25"],"extracted_numeric_tokens":[],"extracted_rule_keys":[]}"#.to_vec(),
            ),
            (
                DetectContradictionsV1::contract().reference,
                br#"{"run_id":"run-1","facts":[]}"#.to_vec(),
            ),
            (
                ValidateTruthCandidateV1::contract().reference,
                br#"{"candidate":{"rule_candidate_id":"candidate-1","context_key":"context-1","role":"DOCUMENT_REQUIRED","concept_canonical_key":"passport","raw_mention":"valid passport","params":{"document":"passport"},"scope":{},"unresolved_applicability":false,"severity":"required","derivation_type":"deterministic","confidence":0.9,"evidence_section_id":1,"evidence_quote":"The applicant must submit a valid passport.","span_start":0,"span_end":43,"source_key":"source-1","source_tier":"official","source_snapshot_hash":"fixture-snapshot","is_numeric":false,"is_range":false,"is_incomplete":false,"uncertainty_flags":[]},"raw_text":"The applicant must submit a valid passport."}"#.to_vec(),
            ),
            (
                BuildFactAssertionsV1::contract().reference,
                br#"{"source":{"source_key":"manufacturer","snapshot_ref":"caller-snapshot-1","section_id":"warranty"},"raw_text":"Furniture warranty is 5 years.","facts":[{"candidate_id":"furniture-1","subject_key":"kitchen","predicate_key":"warranty","object":{"amount":5,"unit":"year"},"applicability":{"kind":"scoped","dimensions":{"component":"furniture"}},"evidence_quote":"Furniture warranty is 5 years.","span_start":0,"span_end":30,"uncertainty_flags":[]}]}"#.to_vec(),
            ),
            (
                ResolveFactConflictV1::contract().reference,
                br#"{"left":{"source":{"source_key":"manufacturer","snapshot_ref":"caller-snapshot-1","section_id":"warranty"},"raw_text":"furniture warranty is 5 years.","fact":{"candidate_id":"furniture-1","subject_key":"kitchen","predicate_key":"warranty","object":{"amount":5,"unit":"year"},"applicability":{"kind":"scoped","dimensions":{"component":"furniture"}},"evidence_quote":"furniture warranty is 5 years.","span_start":0,"span_end":30,"uncertainty_flags":[]}},"right":{"source":{"source_key":"manufacturer","snapshot_ref":"caller-snapshot-1","section_id":"warranty-hardware"},"raw_text":"hardware warranty is 2 years.","fact":{"candidate_id":"hardware-1","subject_key":"kitchen","predicate_key":"warranty","object":{"amount":2,"unit":"year"},"applicability":{"kind":"scoped","dimensions":{"component":"hardware"}},"evidence_quote":"hardware warranty is 2 years.","span_start":0,"span_end":29,"uncertainty_flags":[]}},"single_value_dimensions":["component"]}"#.to_vec(),
            ),
            (
                AdjudicateFactsV1::contract().reference,
                br#"{"assertions":{"source":{"source_key":"manufacturer","snapshot_ref":"manufacturer-snapshot","section_id":"warranty"},"raw_text":"Furniture warranty is 5 years.","source_identity_present":true,"evidence_basis":"caller_supplied","assertions":[{"candidate_id":"a","subject_key":"kitchen","predicate_key":"warranty","object":{"amount":5,"unit":"year"},"applicability":{"kind":"scoped","dimensions":{"component":"furniture"}},"evidence_quote":"Furniture warranty is 5 years.","span_start":0,"span_end":30,"uncertainty_flags":[]}],"rejected":[]},"context":{"assertion_freshness":"fresh","assertion_completeness":"complete","additional_candidates":[{"candidate":{"source":{"source_key":"installer","snapshot_ref":"installer-snapshot","section_id":"warranty"},"raw_text":"Furniture warranty is 5 years.","fact":{"candidate_id":"b","subject_key":"kitchen","predicate_key":"warranty","object":{"amount":5,"unit":"year"},"applicability":{"kind":"scoped","dimensions":{"component":"furniture"}},"evidence_quote":"Furniture warranty is 5 years.","span_start":0,"span_end":30,"uncertainty_flags":[]}},"freshness":"fresh","completeness":"complete"}],"source_policy":{"manufacturer":{"authority_class":"primary_authority","trust_level":5,"independence_group_key":"group-a"},"installer":{"authority_class":"official_publisher","trust_level":4,"independence_group_key":"group-b"}}}}"#.to_vec(),
            ),
        ];
        samples.extend(
            knowledge_operation_samples("tenant-a")
                .into_iter()
                .map(|(contract, payload)| (contract.reference, payload)),
        );
        samples
    }

    fn reseal_invocation(invocation: &mut OwnerInvocationV1) {
        let canonical = canonical_owner_dispatch_input_bytes(
            &invocation.bound_inputs,
            &invocation.command_bytes,
        )
        .unwrap();
        invocation.checked_dispatch.input_hash = owner_content_hash(&canonical);
        invocation.checked_dispatch.execution_key = checked_execution_key(
            &invocation.checked_dispatch,
            &invocation.checked_dispatch.input_hash,
        )
        .unwrap();
    }

    fn admitted_one_node_invocation(operation: &OperationRef, payload: &[u8]) -> OwnerInvocationV1 {
        let installed = contract(operation).unwrap();
        let scope = RunScope {
            tenant_id: "tenant-a".into(),
            run_id: "business-run".into(),
        };
        let fields = if installed.inputs.len() == 1 {
            None
        } else {
            Some(serde_json::from_slice::<serde_json::Value>(payload).unwrap())
        };
        let bound_inputs = installed
            .inputs
            .iter()
            .map(|(port, schema)| {
                let artifact_id =
                    ArtifactId::from(format!("truth-external-{}", port.as_str()).as_str());
                let payload = if let Some(fields) = &fields {
                    serde_json::to_vec(&fields[port.as_str()]).unwrap()
                } else {
                    payload.to_vec()
                };
                (
                    port.clone(),
                    BoundArtifactV1 {
                        artifact_id: artifact_id.clone(),
                        source: ArtifactBinding::External {
                            artifact: artifact_id,
                        },
                        artifact: AdmittedArtifactV1 {
                            schema: schema.clone(),
                            scope: scope.clone(),
                            provenance: "test-only-unattested-external".into(),
                            payload,
                        },
                        produced_evidence: None,
                    },
                )
            })
            .collect();
        let mut invocation = OwnerInvocationV1 {
            schema_revision: OWNER_INVOCATION_SCHEMA_REVISION,
            parent: TemporalExecutionIdentityV4 {
                workflow_id: operation_dag_parent_workflow_id_v2(&scope.run_id),
                run_id: "native-parent-server-run-id".into(),
            },
            checked_dispatch: CheckedDispatch {
                plan_hash: PlanHash("sealed-plan".into()),
                scope: scope.clone(),
                instance: OperationInstanceId::from("truth-single-action"),
                operation: operation.clone(),
                owner: installed.owner,
                effects: BTreeSet::new(),
                idempotency: operation_protocol::IdempotencyPolicy::Pure,
                input_hash: String::new(),
                execution_key: String::new(),
            },
            command_bytes: b"{}".to_vec(),
            bound_inputs,
        };
        reseal_invocation(&mut invocation);
        invocation
    }

    #[test]
    fn truth_operations_have_independent_typed_child_results_and_deterministic_receipts() {
        let catalog = TRUSTED_TRUTH.get_or_init(|| trusted_owner_catalog(&"a".repeat(40)).unwrap());
        for (operation, payload) in truth_samples() {
            let invocation = admitted_one_node_invocation(&operation, &payload);
            invocation.verify_integrity(catalog).unwrap();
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
            assert!(first.outputs[&PortId::from("output")]
                .provenance
                .contains("unattested_source"));

            // A correct dispatch hash alone must not authorize a malformed
            // owner DTO. Re-sealing forces rejection by the actual leaf.
            let mut malformed = invocation.clone();
            malformed
                .bound_inputs
                .values_mut()
                .next()
                .unwrap()
                .artifact
                .payload = br#"{"untrusted_extra_field":true}"#.to_vec();
            reseal_invocation(&mut malformed);
            malformed.verify_integrity(catalog).unwrap();
            assert!(verify_owner_invocation(&malformed).is_err());

            let mut foreign_scope = invocation.clone();
            foreign_scope.checked_dispatch.scope.tenant_id = "foreign-tenant".into();
            assert!(verify_owner_invocation(&foreign_scope).is_err());

            let mut forbidden_command = invocation;
            forbidden_command.command_bytes = br#"{"sql":"DELETE"}"#.to_vec();
            reseal_invocation(&mut forbidden_command);
            forbidden_command.verify_integrity(catalog).unwrap();
            assert!(verify_owner_invocation(&forbidden_command).is_err());
        }
    }

    #[test]
    fn generic_knowledge_rejects_foreign_payload_tenant_at_native_boundaries() {
        let _catalog =
            TRUSTED_TRUTH.get_or_init(|| trusted_owner_catalog(&"a".repeat(40)).unwrap());
        for (contract, payload) in knowledge_operation_samples("foreign-tenant") {
            let invocation = admitted_one_node_invocation(&contract.reference, &payload);
            assert!(verify_owner_invocation(&invocation).is_err());
            let mut request = valid_owner_validation();
            request.operation = contract.reference.clone();
            request.owner = contract.owner.clone();
            request.contract_hash = contract.fingerprint().unwrap();
            request.input_schemas = contract.inputs.clone();
            request.external_inputs = invocation
                .bound_inputs
                .iter()
                .map(|(port, bound)| (port.clone(), bound.artifact.clone()))
                .collect();
            request.scope = invocation.checked_dispatch.scope.clone();
            request.parent = invocation.parent.clone();
            request.plan_hash = invocation.checked_dispatch.plan_hash.clone();
            request.instance = invocation.checked_dispatch.instance.clone();
            assert!(verify_owner_validation(&request).is_err());
        }
    }

    #[test]
    fn truth_rejects_structurally_valid_but_unattested_produced_input() {
        let (operation, payload) = &truth_samples()[0];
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
        let catalog = TRUSTED_TRUTH.get_or_init(|| trusted_owner_catalog(&"a".repeat(40)).unwrap());
        invocation.verify_integrity(catalog).unwrap();
        let error = verify_owner_invocation(&invocation).unwrap_err();
        assert!(error
            .to_string()
            .contains("independently attested Temporal History"));
    }

    fn valid_owner_validation() -> OwnerValidationRequestV1 {
        let installed = JudgeCompletenessV1::contract();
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
            instance: OperationInstanceId::from("judge-completeness"),
            operation: installed.reference.clone(),
            owner: installed.owner.clone(),
            contract_hash: installed.fingerprint().unwrap(),
            command_bytes: b"{}".to_vec(),
            input_schemas: installed.inputs.clone(),
            external_inputs: BTreeMap::from([(
                PortId::from("input"),
                AdmittedArtifactV1 {
                    schema: installed.inputs[&PortId::from("input")].clone(),
                    scope,
                    provenance: "unattested-test-source".to_owned(),
                    payload: br#"{"section_id":"s1","raw_text":"Visa fee EUR 25","source_numeric_tokens":["25"],"extracted_numeric_tokens":[],"extracted_rule_keys":[]}"#.to_vec(),
                },
            )]),
            produced_input_ports: Default::default(),
        }
    }

    #[test]
    fn validate_only_checks_exact_owner_command_tenant_and_nested_dto() {
        let good = valid_owner_validation();
        verify_owner_validation(&good).unwrap();
        let mut changed = good.clone();
        changed.command_bytes = br#"{"unexpected":true}"#.to_vec();
        assert!(verify_owner_validation(&changed).is_err());
        let mut changed = good.clone();
        changed.owner = OperationOwnerId::from("seo_domain");
        assert!(verify_owner_validation(&changed).is_err());
        let mut changed = good.clone();
        changed.scope.tenant_id = "foreign-tenant".to_owned();
        assert!(verify_owner_validation(&changed).is_err());
        let mut changed = good;
        changed
            .external_inputs
            .get_mut(&PortId::from("input"))
            .unwrap()
            .payload =
            br#"{"section_id":"s1","raw_text":"x","source_numeric_tokens":[],"extracted_numeric_tokens":[],"extracted_rule_keys":[],"secret":true}"#
                .to_vec();
        assert!(verify_owner_validation(&changed).is_err());
    }

    #[test]
    fn each_truth_decision_validates_independently_and_rejects_nested_forgeries() {
        let mut request = valid_owner_validation();
        let installed = DetectContradictionsV1::contract();
        request.operation = installed.reference.clone();
        request.owner = installed.owner.clone();
        request.contract_hash = installed.fingerprint().unwrap();
        request.input_schemas = installed.inputs.clone();
        let input_schema = installed.inputs[&PortId::from("input")].clone();
        request
            .external_inputs
            .get_mut(&PortId::from("input"))
            .unwrap()
            .schema = input_schema;
        request
            .external_inputs
            .get_mut(&PortId::from("input"))
            .unwrap()
            .payload = br#"{"run_id":"r1","facts":[{"subject_key":"fee","predicate_key":"amount","value_normalized":"80 EUR","source_key":"official","confidence":0.97}]}"#.to_vec();
        verify_owner_validation(&request).unwrap();
        let mut unknown = request.clone();
        unknown
            .external_inputs
            .get_mut(&PortId::from("input"))
            .unwrap()
            .payload = br#"{"run_id":"r1","facts":[{"subject_key":"fee","predicate_key":"amount","value_normalized":"80 EUR","source_key":"official","confidence":0.97,"sql":"DELETE"}]}"#.to_vec();
        assert!(verify_owner_validation(&unknown).is_err());

        let mut mismatch = request;
        mismatch.contract_hash = JudgeCompletenessV1::contract().fingerprint().unwrap();
        assert!(verify_owner_validation(&mismatch).is_err());
    }

    #[test]
    fn validate_only_rejects_produced_input_before_child_start() {
        let mut request = valid_owner_validation();
        request.external_inputs.clear();
        request.produced_input_ports.insert(PortId::from("input"));
        // The generic V1 wire considers this an otherwise valid schema-only
        // request. This particular owner cannot yet attest its producer.
        request.validate_shape().unwrap();
        assert!(verify_owner_validation(&request).is_err());
    }

    #[test]
    fn produced_port_is_restricted_to_adjudication_assertions() {
        let catalog = TRUSTED_TRUTH.get_or_init(|| trusted_owner_catalog(&"a".repeat(40)).unwrap());
        let (operation, payload) = &truth_samples()[5];
        let invocation = admitted_one_node_invocation(operation, payload);
        let installed = catalog.catalog().contract(operation).unwrap();
        let mut request = valid_owner_validation();
        request.operation = operation.clone();
        request.owner = installed.owner.clone();
        request.contract_hash = installed.fingerprint().unwrap();
        request.input_schemas = installed.inputs.clone();
        request.external_inputs = invocation
            .bound_inputs
            .iter()
            .map(|(port, bound)| (port.clone(), bound.artifact.clone()))
            .collect();
        request.external_inputs.remove(&PortId::from("assertions"));
        request
            .produced_input_ports
            .insert(PortId::from("assertions"));
        assert!(verify_owner_validation_with_produced(&request, false).is_err());
        verify_owner_validation_with_produced(&request, true).unwrap();

        request.external_inputs.clear();
        request.produced_input_ports.insert(PortId::from("context"));
        assert!(verify_owner_validation_with_produced(&request, true).is_err());
    }

    #[test]
    fn owner_route_installation_is_exact_and_rejects_forged_build_id() {
        assert!(trusted_owner_catalog("dev").is_err());
        let installed = trusted_owner_catalog(&"a".repeat(40)).unwrap();
        assert_eq!(
            installed
                .catalog()
                .contract(&JudgeCompletenessV1::contract().reference)
                .unwrap()
                .owner
                .as_str(),
            "truth_domain"
        );
        assert_eq!(
            installed
                .catalog()
                .contract(&DetectContradictionsV1::contract().reference)
                .unwrap()
                .owner
                .as_str(),
            "truth_domain"
        );
        assert!(installed
            .catalog()
            .contract(&OperationRef {
                id: "truth.fetch_remote".into(),
                revision: 1,
            })
            .is_none());
    }

    #[test]
    fn catalog_export_reuses_compiled_contracts_routes_and_schemas() {
        assert!(trusted_catalog_document_v3("dev").is_err());
        assert!(trusted_catalog_document_v3(&"0".repeat(40)).is_err());
        let build_id = "a".repeat(40);
        let document = trusted_catalog_document_v3(&build_id).unwrap();
        assert_eq!(document["schema_revision"], 3);
        let entries = document["entries"].as_array().unwrap();
        let samples = truth_samples();
        assert_eq!(entries.len(), samples.len());
        let schema_count = truth_pure_operation_owner_schemas().unwrap().len();
        assert_eq!(schema_count, samples.len());
        for (operation, _) in samples {
            let contract = contract(&operation).unwrap();
            let entry = entries
                .iter()
                .find(|entry| entry["contract"]["reference"]["id"] == operation.id.as_str())
                .unwrap();
            assert_eq!(entry["contract"], serde_json::to_value(&contract).unwrap());
            assert_eq!(entry["route"]["build_id"], build_id.as_str());
            assert_eq!(
                entry["route"]["workflow_type"],
                OWNER_OPERATION_CHILD_TYPE_V1
            );
            assert_eq!(entry["route"]["task_queue"], OWNER_QUEUE_V1);
            assert_eq!(
                entry["route"]["contract_hash"],
                serde_json::to_value(contract.fingerprint().unwrap()).unwrap()
            );
            assert_eq!(
                entry["owner_schema"],
                serde_json::to_value(&truth_pure_operation_owner_schemas().unwrap()[&operation])
                    .unwrap()
            );
            assert_eq!(
                entry["parameter_schema"],
                serde_json::json!({
                    "type": "object", "additionalProperties": false
                })
            );
        }
    }
}
