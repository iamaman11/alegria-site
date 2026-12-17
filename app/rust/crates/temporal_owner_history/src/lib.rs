//! Independent, read-only Temporal server History attestation.
//!
//! Runtime adapters call this from an Activity, never from a Workflow body.
//! This crate has no business owner, provider SDK, or deployment responsibility.
use anyhow::{bail, ensure, Context, Result};
use futures::StreamExt;
use operation_protocol::{
    operation_dag_parent_workflow_id_v2, owner_child_workflow_id_v2,
    owner_validation_child_workflow_id_v1, ArtifactBinding, OperationDagRunV6, OperationRef,
    OwnerInvocationV1, OwnerResultV1, OwnerValidationRequestV1, OwnerValidationResultV1, PortId,
    TemporalExecutionIdentityV4, TrustedRouteCatalog, OPERATION_DAG_PARENT_QUEUE_V2,
    OPERATION_DAG_PARENT_TYPE_V2, OWNER_OPERATION_CHILD_TYPE_V1, OWNER_VALIDATION_CHILD_TYPE_V1,
};
use prost::Message;
use std::collections::{BTreeMap, BTreeSet};
use temporalio_client::{WorkflowExecutionInfo, WorkflowFetchHistoryOptions};
use temporalio_common::protos::temporal::api::{
    common::v1::Payloads,
    history::v1::{history_event::Attributes, History},
};

/// Read-only, SDK-opaque History adapter for native owner business modules.
/// The runtime composition root supplies the exact client, namespace, and
/// trusted catalog; consumers receive only independently attested evidence.
pub struct OwnerHistoryReader<'a> {
    client: &'a temporalio_client::Client,
    namespace: &'a str,
    routes: &'a TrustedRouteCatalog,
}

impl<'a> OwnerHistoryReader<'a> {
    pub fn new(
        client: &'a temporalio_client::Client,
        namespace: &'a str,
        routes: &'a TrustedRouteCatalog,
    ) -> Self {
        Self {
            client,
            namespace,
            routes,
        }
    }

    /// The caller must be external-only; produced input remains subject to
    /// the existing explicit producer attestation path.
    pub async fn attest_external_invocation(
        &self,
        invocation: &OwnerInvocationV1,
        execution: &TemporalExecutionIdentityV4,
    ) -> Result<ObservedProducers> {
        attest_owner_invocation_with_producers(
            self.client,
            self.namespace,
            invocation,
            execution,
            self.routes,
            &[],
        )
        .await
    }

    pub async fn attest_completed(
        &self,
        parent: &TemporalExecutionIdentityV4,
        child: &TemporalExecutionIdentityV4,
    ) -> Result<ObservedCompletedOwnerV1> {
        attest_completed_owner_v1(self.client, self.namespace, parent, child, self.routes).await
    }
}

const MAX_EVENTS: usize = 10_000;
const MAX_HISTORY_BYTES: usize = 16 * 1024 * 1024;
const MAX_PAYLOAD_BYTES: usize = 2 * 1024 * 1024;

async fn history(
    client: &temporalio_client::Client,
    namespace: &str,
    id: &TemporalExecutionIdentityV4,
) -> Result<History> {
    read_history(client, namespace, id, false).await
}

async fn read_history(
    client: &temporalio_client::Client,
    namespace: &str,
    id: &TemporalExecutionIdentityV4,
    start_only: bool,
) -> Result<History> {
    ensure!(
        !namespace.is_empty() && !id.workflow_id.is_empty() && !id.run_id.is_empty(),
        "exact namespace and execution required"
    );
    let handle = WorkflowExecutionInfo::builder()
        .namespace(namespace.to_owned())
        .workflow_id(id.workflow_id.clone())
        .run_id(id.run_id.clone())
        .build()
        .bind_untyped(client.clone());
    let mut stream = handle.fetch_history(WorkflowFetchHistoryOptions::builder().build());
    let mut events = Vec::new();
    let mut bytes = 0usize;
    while let Some(event) = stream.next().await {
        let event = event.context("fetch exact Temporal History")?;
        bytes = bytes
            .checked_add(event.encoded_len())
            .context("History size overflow")?;
        ensure!(
            events.len() < MAX_EVENTS && bytes <= MAX_HISTORY_BYTES,
            "Temporal History exceeds attestation bounds"
        );
        events.push(event);
        if start_only {
            break;
        }
    }
    ensure!(!events.is_empty(), "empty Temporal History");
    Ok(History { events })
}

fn payload(value: Option<&Payloads>) -> Result<&[u8]> {
    let value = value.context("missing typed payload")?;
    ensure!(
        value.payloads.len() == 1
            && !value.payloads[0].data.is_empty()
            && value.payloads[0].data.len() <= MAX_PAYLOAD_BYTES,
        "expected one bounded payload"
    );
    Ok(&value.payloads[0].data)
}

fn start<'a>(history: &'a History, workflow_type: &str, queue: &str) -> Result<(&'a temporalio_common::protos::temporal::api::history::v1::WorkflowExecutionStartedEventAttributes, &'a [u8])>{
    let event = history.events.first().context("empty history")?;
    let Some(Attributes::WorkflowExecutionStartedEventAttributes(attrs)) = &event.attributes else {
        bail!("missing WorkflowStarted")
    };
    ensure!(
        event.event_id == 1
            && attrs
                .workflow_type
                .as_ref()
                .is_some_and(|v| v.name == workflow_type)
            && attrs.task_queue.as_ref().is_some_and(|v| v.name == queue),
        "wrong workflow type or queue"
    );
    Ok((attrs, payload(attrs.input.as_ref())?))
}

/// Verify child initiation/start against independently fetched parent and child histories.
fn pair(
    parent: &History,
    child: &History,
    parent_id: &TemporalExecutionIdentityV4,
    child_id: &TemporalExecutionIdentityV4,
    workflow_type: &str,
    queue: &str,
) -> Result<i64> {
    let (started, child_bytes) = start(child, workflow_type, queue)?;
    let initiated: Vec<_> = parent
        .events
        .iter()
        .filter_map(|event| match &event.attributes {
            Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(a))
                if a.workflow_id == child_id.workflow_id =>
            {
                Some((event.event_id, a))
            }
            _ => None,
        })
        .collect();
    ensure!(initiated.len() == 1, "expected unique child initiation");
    let (init_id, init) = initiated[0];
    ensure!(
        init.workflow_type
            .as_ref()
            .is_some_and(|v| v.name == workflow_type)
            && init.task_queue.as_ref().is_some_and(|v| v.name == queue)
            && payload(init.input.as_ref())? == child_bytes,
        "child initiation differs from child start"
    );
    let starts: Vec<_> = parent
        .events
        .iter()
        .filter_map(|event| match &event.attributes {
            Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(a))
                if a.initiated_event_id == init_id =>
            {
                Some((event.event_id, a))
            }
            _ => None,
        })
        .collect();
    ensure!(
        starts.len() == 1
            && starts[0].0 > init_id
            && starts[0]
                .1
                .workflow_execution
                .as_ref()
                .is_some_and(
                    |v| v.workflow_id == child_id.workflow_id && v.run_id == child_id.run_id
                ),
        "child start identity mismatch"
    );
    ensure!(
        started
            .parent_workflow_execution
            .as_ref()
            .is_some_and(|v| v.workflow_id == parent_id.workflow_id && v.run_id == parent_id.run_id)
            && started.parent_initiated_event_id == init_id,
        "child has different server parent"
    );
    Ok(init_id)
}

async fn validation_barrier(
    client: &temporalio_client::Client,
    namespace: &str,
    parent: &History,
    parent_id: &TemporalExecutionIdentityV4,
    run: &OperationDagRunV6,
) -> Result<()> {
    let first_effect = parent
        .events
        .iter()
        .filter_map(|event| match &event.attributes {
            Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(a))
                if a.workflow_type
                    .as_ref()
                    .is_some_and(|v| v.name == OWNER_OPERATION_CHILD_TYPE_V1) =>
            {
                Some(event.event_id)
            }
            _ => None,
        })
        .min()
        .context("no owner execution initiated")?;
    let validations: Vec<_> = parent
        .events
        .iter()
        .filter_map(|event| match &event.attributes {
            Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(a))
                if a.workflow_type
                    .as_ref()
                    .is_some_and(|v| v.name == OWNER_VALIDATION_CHILD_TYPE_V1) =>
            {
                Some((event.event_id, a))
            }
            _ => None,
        })
        .collect();
    ensure!(
        validations.len() == run.plan.nodes.len(),
        "incomplete validation wave"
    );
    for node in &run.plan.nodes {
        let id = owner_validation_child_workflow_id_v1(parent_id, &run.plan.hash, &node.instance);
        let matches: Vec<_> = validations
            .iter()
            .filter(|(_, a)| a.workflow_id == id)
            .collect();
        ensure!(matches.len() == 1, "missing or duplicate validation child");
        let (init_id, initiated) = *matches[0];
        ensure!(
            init_id < first_effect,
            "validation initiated after owner execution"
        );
        let route: Vec<_> = run
            .pinned_routes
            .iter()
            .filter(|r| r.operation == node.operation)
            .collect();
        ensure!(
            route.len() == 1
                && initiated
                    .task_queue
                    .as_ref()
                    .is_some_and(|v| v.name == route[0].task_queue),
            "invalid validation route"
        );
        let request_bytes = payload(initiated.input.as_ref())?;
        let request: OwnerValidationRequestV1 = serde_json::from_slice(request_bytes)?;
        request.verify_against_run(run)?;
        ensure!(
            serde_json::to_vec(&request)? == request_bytes
                && request.parent == *parent_id
                && request.instance == node.instance,
            "validation request differs from plan"
        );
        let starts: Vec<_> = parent
            .events
            .iter()
            .filter_map(|event| match &event.attributes {
                Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(a))
                    if a.initiated_event_id == init_id =>
                {
                    Some((event.event_id, a))
                }
                _ => None,
            })
            .collect();
        let completed: Vec<_> = parent
            .events
            .iter()
            .filter_map(|event| match &event.attributes {
                Some(Attributes::ChildWorkflowExecutionCompletedEventAttributes(a))
                    if a.initiated_event_id == init_id =>
                {
                    Some((event.event_id, a))
                }
                _ => None,
            })
            .collect();
        ensure!(
            starts.len() == 1
                && completed.len() == 1
                && starts[0].0 < completed[0].0
                && completed[0].0 < first_effect
                && completed[0].1.started_event_id == starts[0].0,
            "validation did not complete before execution"
        );
        let execution = starts[0]
            .1
            .workflow_execution
            .as_ref()
            .context("validation execution missing")?;
        let child_id = TemporalExecutionIdentityV4 {
            workflow_id: execution.workflow_id.clone(),
            run_id: execution.run_id.clone(),
        };
        ensure!(
            child_id.workflow_id == id
                && !child_id.run_id.is_empty()
                && completed[0]
                    .1
                    .workflow_execution
                    .as_ref()
                    .is_some_and(|v| v.workflow_id == id && v.run_id == child_id.run_id),
            "validation execution mismatch"
        );
        let child = history(client, namespace, &child_id).await?;
        pair(
            parent,
            &child,
            parent_id,
            &child_id,
            OWNER_VALIDATION_CHILD_TYPE_V1,
            &route[0].task_queue,
        )?;
        let Some(Attributes::WorkflowExecutionCompletedEventAttributes(done)) = &child
            .events
            .last()
            .context("validation history empty")?
            .attributes
        else {
            bail!("validation did not complete")
        };
        let result_bytes = payload(done.result.as_ref())?;
        ensure!(
            result_bytes == payload(completed[0].1.result.as_ref())?,
            "validation result differs across histories"
        );
        let result: OwnerValidationResultV1 = serde_json::from_slice(result_bytes)?;
        ensure!(
            serde_json::to_vec(&result)? == result_bytes,
            "noncanonical validation result"
        );
        result.verify_success(&request)?;
    }
    Ok(())
}

fn verify_plan_invocation(
    run: &OperationDagRunV6,
    invocation: &OwnerInvocationV1,
    routes: &TrustedRouteCatalog,
) -> Result<()> {
    invocation.verify_integrity(routes)?;
    let dispatch = &invocation.checked_dispatch;
    let nodes: Vec<_> = run
        .plan
        .nodes
        .iter()
        .filter(|node| node.instance == dispatch.instance)
        .collect();
    ensure!(
        nodes.len() == 1
            && nodes[0].operation == dispatch.operation
            && nodes[0].permitted_effects == dispatch.effects,
        "invocation differs from plan node"
    );
    let command = run
        .owner_commands
        .get(&dispatch.instance)
        .context("plan command missing")?;
    ensure!(
        command.operation == dispatch.operation
            && command.owner == dispatch.owner
            && command.command_bytes == invocation.command_bytes,
        "invocation command differs from plan"
    );
    ensure!(
        nodes[0].inputs.len() == invocation.bound_inputs.len(),
        "plan input count differs"
    );
    for (port, bound) in &invocation.bound_inputs {
        ensure!(
            nodes[0].inputs.get(port) == Some(&bound.source),
            "input binding differs from plan"
        );
        if let ArtifactBinding::External { artifact } = &bound.source {
            ensure!(
                run.admitted.get(artifact) == Some(&bound.artifact),
                "external artifact differs from admitted parent bytes"
            );
        }
    }
    Ok(())
}

/// An exact direct edge required by the consuming business owner.
/// This is a local policy, not a caller-controlled wire DTO.
pub struct RequiredProducer<'a> {
    pub consumer_port: &'a PortId,
    pub operation: &'a OperationRef,
    pub output_port: &'a PortId,
}

/// A producer read from reciprocal native Temporal Histories. The private
/// fields prevent callers from manufacturing an observed producer from JSON.
struct ObservedProducer {
    invocation: OwnerInvocationV1,
    result: OwnerResultV1,
    initiated_event_id: i64,
    completed_event_id: i64,
}

/// Observations from one consumer's parent History. Never serialized as an
/// authorization receipt; business owners must still check domain semantics.
pub struct ObservedProducers {
    by_consumer_port: BTreeMap<PortId, ObservedProducer>,
    parent_start_bytes: Vec<u8>,
    consumer_invocation_hash: String,
}

impl ObservedProducers {
    /// Exact server Start bytes from the same attested History read. These
    /// bind a durable SQL receipt; reserialization is not a substitute.
    pub fn parent_start_bytes(&self) -> &[u8] {
        &self.parent_start_bytes
    }

    /// Expose a Produced proof only after its exact bytes have been
    /// independently observed in the preceding sibling's server History.
    pub fn verified_produced_input<'a>(
        &self,
        invocation: &'a OwnerInvocationV1,
        port: &PortId,
    ) -> Result<Option<&'a operation_protocol::ProducedArtifactEvidenceV1>> {
        let bound = invocation
            .bound_inputs
            .get(port)
            .context("missing input port")?;
        match &bound.source {
            ArtifactBinding::External { .. } => {
                ensure!(
                    !self.by_consumer_port.contains_key(port) && bound.produced_evidence.is_none(),
                    "External input has unexpected producer proof"
                );
                Ok(None)
            }
            ArtifactBinding::Produced { .. } => {
                ensure!(
                    operation_protocol::owner_content_hash(&serde_json::to_vec(invocation)?)
                        == self.consumer_invocation_hash,
                    "Produced consumer differs from observed History"
                );
                let observed = self
                    .by_consumer_port
                    .get(port)
                    .context("Produced input was not independently observed")?;
                invocation.verify_produced_input_from_observed_completion(
                    port,
                    &observed.invocation,
                    &observed.result,
                )?;
                Ok(Some(
                    bound
                        .produced_evidence
                        .as_ref()
                        .context("missing Produced proof")?,
                ))
            }
        }
    }

    pub fn producer_invocation(&self, port: &PortId) -> Result<&OwnerInvocationV1> {
        Ok(&self
            .by_consumer_port
            .get(port)
            .context("missing observed producer")?
            .invocation)
    }

    /// Verify that one observed producer actually consumed the other observed
    /// producer's output, not merely an equal-looking independently supplied
    /// artifact. Both direct producers were observed under the same parent.
    pub fn verify_link(
        &self,
        downstream_port: &PortId,
        downstream_input: &PortId,
        upstream_port: &PortId,
        upstream_output: &PortId,
    ) -> Result<()> {
        let downstream = self
            .by_consumer_port
            .get(downstream_port)
            .context("downstream producer not observed")?;
        let upstream = self
            .by_consumer_port
            .get(upstream_port)
            .context("upstream producer not observed")?;
        ensure!(
            upstream.completed_event_id < downstream.initiated_event_id,
            "upstream completion must precede downstream initiation"
        );
        let bound = downstream
            .invocation
            .bound_inputs
            .get(downstream_input)
            .context("downstream input missing")?;
        ensure!(
            matches!(
                &bound.source,
                ArtifactBinding::Produced { port, .. } if port == upstream_output
            ),
            "downstream input is not bound to the required upstream output"
        );
        downstream
            .invocation
            .verify_produced_input_from_observed_completion(
                downstream_input,
                &upstream.invocation,
                &upstream.result,
            )?;
        Ok(())
    }
}

fn verify_required_ports(
    required: &[RequiredProducer<'_>],
    produced_ports: &BTreeSet<&PortId>,
) -> Result<()> {
    let mut seen = BTreeSet::new();
    for edge in required {
        ensure!(
            seen.insert(edge.consumer_port),
            "duplicate required producer port"
        );
        ensure!(
            produced_ports.contains(edge.consumer_port),
            "required independently observed producer missing"
        );
    }
    Ok(())
}

/// Prove native V2 child identity and corroborate each Produced binding against
/// actual prior sibling completion. The supplied route catalog is installed
/// worker configuration, never a route snapshot supplied by the caller.
pub async fn attest_owner_invocation(
    client: &temporalio_client::Client,
    namespace: &str,
    invocation: &OwnerInvocationV1,
    consumer_execution: &TemporalExecutionIdentityV4,
    routes: &TrustedRouteCatalog,
) -> Result<()> {
    attest_owner_invocation_with_producers(
        client,
        namespace,
        invocation,
        consumer_execution,
        routes,
        &[],
    )
    .await
    .map(|_| ())
}

/// As above, and additionally require one exact producer operation and output
/// port. A compatible artifact schema alone does not establish provenance.
pub async fn attest_owner_invocation_from(
    client: &temporalio_client::Client,
    namespace: &str,
    invocation: &OwnerInvocationV1,
    consumer_execution: &TemporalExecutionIdentityV4,
    routes: &TrustedRouteCatalog,
    consumer_port: &PortId,
    producer_operation: &OperationRef,
    producer_port: &PortId,
) -> Result<()> {
    attest_owner_invocation_with_producers(
        client,
        namespace,
        invocation,
        consumer_execution,
        routes,
        &[RequiredProducer {
            consumer_port,
            operation: producer_operation,
            output_port: producer_port,
        }],
    )
    .await
    .map(|_| ())
}

/// Observe several exact direct producers in a single bounded parent read.
/// Callers may then verify links between those observed producers, without
/// fetching a different parent or trusting producer DTOs supplied externally.
pub async fn attest_owner_invocation_with_producers(
    client: &temporalio_client::Client,
    namespace: &str,
    invocation: &OwnerInvocationV1,
    consumer_execution: &TemporalExecutionIdentityV4,
    routes: &TrustedRouteCatalog,
    required: &[RequiredProducer<'_>],
) -> Result<ObservedProducers> {
    let produced_ports = invocation
        .bound_inputs
        .iter()
        .filter_map(|(port, bound)| {
            matches!(&bound.source, ArtifactBinding::Produced { .. }).then_some(port)
        })
        .collect();
    verify_required_ports(required, &produced_ports)?;
    let mut observed = BTreeMap::new();
    let parent = history(client, namespace, &invocation.parent).await?;
    let (_, parent_bytes) = start(
        &parent,
        OPERATION_DAG_PARENT_TYPE_V2,
        OPERATION_DAG_PARENT_QUEUE_V2,
    )?;
    let run: OperationDagRunV6 = serde_json::from_slice(parent_bytes)?;
    ensure!(
        serde_json::to_vec(&run)? == parent_bytes
            && run.plan.hash == run.plan.canonical_hash()?
            && invocation.parent.workflow_id
                == operation_dag_parent_workflow_id_v2(&run.plan.scope.run_id),
        "noncanonical V2 parent"
    );
    routes.validate_run_routes(&run)?;
    run.plan.validate(routes.catalog())?;
    verify_plan_invocation(&run, invocation, routes)?;
    let route = routes.route_for_dispatch(&invocation.checked_dispatch)?;
    ensure!(
        invocation.checked_dispatch.plan_hash == run.plan.hash
            && invocation.checked_dispatch.scope == run.plan.scope
            && consumer_execution.workflow_id
                == owner_child_workflow_id_v2(&invocation.checked_dispatch.execution_key),
        "consumer dispatch is outside parent scope"
    );
    // Attestation uses the immutable consumer start. Reading the Activity
    // results again would make an artifact read depend on prior page delivery.
    let consumer = read_history(client, namespace, consumer_execution, true).await?;
    let (_, consumer_bytes) = start(&consumer, OWNER_OPERATION_CHILD_TYPE_V1, &route.task_queue)?;
    ensure!(
        serde_json::to_vec(invocation)? == consumer_bytes,
        "consumer invocation differs from server History"
    );
    validation_barrier(client, namespace, &parent, &invocation.parent, &run).await?;
    let consumer_initiated = pair(
        &parent,
        &consumer,
        &invocation.parent,
        consumer_execution,
        OWNER_OPERATION_CHILD_TYPE_V1,
        &route.task_queue,
    )?;
    for (port, bound) in &invocation.bound_inputs {
        let ArtifactBinding::Produced {
            producer,
            port: producer_port,
            artifact,
        } = &bound.source
        else {
            ensure!(
                bound.produced_evidence.is_none(),
                "external input has producer evidence"
            );
            continue;
        };
        let evidence = bound
            .produced_evidence
            .as_ref()
            .context("missing produced evidence")?;
        let nodes: Vec<_> = run
            .plan
            .nodes
            .iter()
            .filter(|n| &n.instance == producer)
            .collect();
        ensure!(
            nodes.len() == 1
                && nodes[0].outputs.get(producer_port) == Some(artifact)
                && artifact == &bound.artifact_id,
            "producer missing from plan"
        );
        if let Some(edge) = required.iter().find(|edge| edge.consumer_port == port) {
            ensure!(
                &nodes[0].operation == edge.operation && producer_port == edge.output_port,
                "producer operation or output port is not authorized for this input"
            );
        }
        let starts: Vec<_> = parent
            .events
            .iter()
            .filter_map(|event| match &event.attributes {
                Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(a))
                    if a.workflow_execution
                        .as_ref()
                        .is_some_and(|v| v.workflow_id == evidence.child_workflow_id) =>
                {
                    Some((event.event_id, a))
                }
                _ => None,
            })
            .collect();
        ensure!(starts.len() == 1, "missing unique producer start");
        let (started_id, started) = starts[0];
        let execution = started
            .workflow_execution
            .as_ref()
            .context("producer execution missing")?;
        let producer_id = TemporalExecutionIdentityV4 {
            workflow_id: execution.workflow_id.clone(),
            run_id: execution.run_id.clone(),
        };
        ensure!(!producer_id.run_id.is_empty(), "producer run ID missing");
        let completed: Vec<_> = parent
            .events
            .iter()
            .filter_map(|event| match &event.attributes {
                Some(Attributes::ChildWorkflowExecutionCompletedEventAttributes(a))
                    if a.initiated_event_id == started.initiated_event_id =>
                {
                    Some((event.event_id, a))
                }
                _ => None,
            })
            .collect();
        ensure!(
            completed.len() == 1
                && started_id < completed[0].0
                && completed[0].1.started_event_id == started_id
                && completed[0].0 < consumer_initiated
                && completed[0]
                    .1
                    .workflow_execution
                    .as_ref()
                    .is_some_and(|v| v.workflow_id == producer_id.workflow_id
                        && v.run_id == producer_id.run_id),
            "producer did not complete before consumer initiation"
        );
        let source = history(client, namespace, &producer_id).await?;
        let pinned: Vec<_> = run
            .pinned_routes
            .iter()
            .filter(|r| r.operation == nodes[0].operation)
            .collect();
        ensure!(pinned.len() == 1, "producer route missing");
        let (_, input) = start(
            &source,
            OWNER_OPERATION_CHILD_TYPE_V1,
            &pinned[0].task_queue,
        )?;
        let upstream: OwnerInvocationV1 = serde_json::from_slice(input)?;
        ensure!(
            serde_json::to_vec(&upstream)? == input
                && upstream.checked_dispatch.instance == *producer
                && upstream.checked_dispatch.operation == nodes[0].operation
                && upstream.parent == invocation.parent
                && producer_id.workflow_id
                    == owner_child_workflow_id_v2(&upstream.checked_dispatch.execution_key),
            "producer invocation differs from plan"
        );
        verify_plan_invocation(&run, &upstream, routes)?;
        ensure!(
            routes.route_for_dispatch(&upstream.checked_dispatch)? == pinned[0],
            "producer route is not installed"
        );
        pair(
            &parent,
            &source,
            &invocation.parent,
            &producer_id,
            OWNER_OPERATION_CHILD_TYPE_V1,
            &pinned[0].task_queue,
        )?;
        let Some(Attributes::WorkflowExecutionCompletedEventAttributes(finish)) = &source
            .events
            .last()
            .context("empty producer History")?
            .attributes
        else {
            bail!("producer not completed")
        };
        let result_bytes = payload(finish.result.as_ref())?;
        ensure!(
            result_bytes == payload(completed[0].1.result.as_ref())?,
            "producer result differs across Histories"
        );
        let result: OwnerResultV1 = serde_json::from_slice(result_bytes)?;
        ensure!(
            serde_json::to_vec(&result)? == result_bytes,
            "noncanonical producer result"
        );
        result.verify_integrity(&upstream.checked_dispatch, routes)?;
        invocation.verify_produced_input_from_observed_completion(port, &upstream, &result)?;
        observed.insert(
            port.clone(),
            ObservedProducer {
                invocation: upstream,
                result,
                initiated_event_id: started.initiated_event_id,
                completed_event_id: completed[0].0,
            },
        );
    }
    Ok(ObservedProducers {
        by_consumer_port: observed,
        parent_start_bytes: parent_bytes.to_vec(),
        consumer_invocation_hash: operation_protocol::owner_content_hash(consumer_bytes),
    })
}

/// Read the consumer's exact server-owned invocation for an Activity whose
/// request carries no caller-supplied artifact or scope. The caller must
/// still attest its parent and producer before using this invocation.
pub async fn read_owner_invocation_start(
    client: &temporalio_client::Client,
    namespace: &str,
    execution: &TemporalExecutionIdentityV4,
    routes: &TrustedRouteCatalog,
) -> Result<OwnerInvocationV1> {
    let events = read_history(client, namespace, execution, true).await?;
    let Some(Attributes::WorkflowExecutionStartedEventAttributes(attrs)) =
        &events.events[0].attributes
    else {
        bail!("missing WorkflowStarted");
    };
    let invocation: OwnerInvocationV1 = serde_json::from_slice(payload(attrs.input.as_ref())?)?;
    let route = routes.route_for_dispatch(&invocation.checked_dispatch)?;
    let (_, bytes) = start(&events, OWNER_OPERATION_CHILD_TYPE_V1, &route.task_queue)?;
    ensure!(
        serde_json::to_vec(&invocation)? == bytes,
        "noncanonical consumer invocation"
    );
    invocation.verify_integrity(routes)?;
    Ok(invocation)
}

/// A completed independent owner execution, read from the exact server
/// parent and child histories. Not a substitute for the owner's durable
/// SQL receipt or source bytes. No caller-supplied result can construct it.
pub struct ObservedCompletedOwnerV1 {
    invocation: OwnerInvocationV1,
    result: OwnerResultV1,
    parent_start_bytes: Vec<u8>,
}

impl ObservedCompletedOwnerV1 {
    pub fn invocation(&self) -> &OwnerInvocationV1 {
        &self.invocation
    }

    pub fn result(&self) -> &OwnerResultV1 {
        &self.result
    }

    pub fn parent_start_bytes(&self) -> &[u8] {
        &self.parent_start_bytes
    }
}

/// Read a previously completed *independent* execution using identifiers
/// loaded from the restricted durable owner receipt. Do not start or retry
/// anything. Reuse the same parent/child, plan and validation proof used by
/// the live Activity boundary. The caller must compare the exact result
/// payload, receipt and original context against its database observation.
pub async fn attest_completed_owner_v1(
    client: &temporalio_client::Client,
    namespace: &str,
    parent_id: &TemporalExecutionIdentityV4,
    child_id: &TemporalExecutionIdentityV4,
    routes: &TrustedRouteCatalog,
) -> Result<ObservedCompletedOwnerV1> {
    let parent = history(client, namespace, parent_id).await?;
    let (_, parent_bytes) = start(
        &parent,
        OPERATION_DAG_PARENT_TYPE_V2,
        OPERATION_DAG_PARENT_QUEUE_V2,
    )?;
    let run: OperationDagRunV6 = serde_json::from_slice(parent_bytes)?;
    ensure!(
        serde_json::to_vec(&run)? == parent_bytes
            && run.plan.hash == run.plan.canonical_hash()?
            && parent_id.workflow_id == operation_dag_parent_workflow_id_v2(&run.plan.scope.run_id),
        "noncanonical completed owner parent"
    );
    routes.validate_run_routes(&run)?;
    run.plan.validate(routes.catalog())?;
    let child = history(client, namespace, child_id).await?;
    let started = child.events.first().context("missing owner start")?;
    let Some(Attributes::WorkflowExecutionStartedEventAttributes(attrs)) = &started.attributes
    else {
        bail!("missing owner start")
    };
    let invocation_bytes = payload(attrs.input.as_ref())?;
    let invocation: OwnerInvocationV1 = serde_json::from_slice(invocation_bytes)?;
    ensure!(
        serde_json::to_vec(&invocation)? == invocation_bytes
            && invocation.parent == *parent_id
            && invocation.checked_dispatch.plan_hash == run.plan.hash
            && invocation.checked_dispatch.scope == run.plan.scope
            && child_id.workflow_id
                == owner_child_workflow_id_v2(&invocation.checked_dispatch.execution_key)
            && invocation.bound_inputs.values().all(|bound| matches!(
                &bound.source,
                ArtifactBinding::External { .. }
            ) && bound.produced_evidence.is_none()),
        "completed independent owner invocation mismatch"
    );
    verify_plan_invocation(&run, &invocation, routes)?;
    let route = routes.route_for_dispatch(&invocation.checked_dispatch)?;
    validation_barrier(client, namespace, &parent, parent_id, &run).await?;
    let initiated = pair(
        &parent,
        &child,
        parent_id,
        child_id,
        OWNER_OPERATION_CHILD_TYPE_V1,
        &route.task_queue,
    )?;
    let result = completed_owner_result(&parent, &child, child_id, initiated)?;
    result.verify_integrity(&invocation.checked_dispatch, routes)?;
    Ok(ObservedCompletedOwnerV1 {
        invocation,
        result,
        parent_start_bytes: parent_bytes.to_vec(),
    })
}

fn completed_owner_result(
    parent: &History,
    child: &History,
    child_id: &TemporalExecutionIdentityV4,
    initiated: i64,
) -> Result<OwnerResultV1> {
    let starts: Vec<_> = parent
        .events
        .iter()
        .filter_map(|event| match &event.attributes {
            Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(a))
                if a.initiated_event_id == initiated =>
            {
                Some(event.event_id)
            }
            _ => None,
        })
        .collect();
    let completions: Vec<_> = parent
        .events
        .iter()
        .filter_map(|event| match &event.attributes {
            Some(Attributes::ChildWorkflowExecutionCompletedEventAttributes(a))
                if a.initiated_event_id == initiated =>
            {
                Some((event.event_id, a))
            }
            _ => None,
        })
        .collect();
    ensure!(
        starts.len() == 1
            && completions.len() == 1
            && starts[0] < completions[0].0
            && completions[0].1.started_event_id == starts[0]
            && completions[0]
                .1
                .workflow_execution
                .as_ref()
                .is_some_and(
                    |v| v.workflow_id == child_id.workflow_id && v.run_id == child_id.run_id
                ),
        "completed owner identity differs from parent"
    );
    let Some(Attributes::WorkflowExecutionCompletedEventAttributes(done)) = &child
        .events
        .last()
        .context("empty completed owner History")?
        .attributes
    else {
        bail!("owner did not complete")
    };
    let bytes = payload(done.result.as_ref())?;
    ensure!(
        bytes == payload(completions[0].1.result.as_ref())?,
        "owner result differs across Histories"
    );
    let result: OwnerResultV1 = serde_json::from_slice(bytes)?;
    ensure!(
        serde_json::to_vec(&result)? == bytes,
        "noncanonical owner result"
    );
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use temporalio_common::protos::temporal::api::{
        common::v1::{Payload, WorkflowExecution, WorkflowType},
        history::v1::{
            ChildWorkflowExecutionStartedEventAttributes, HistoryEvent,
            StartChildWorkflowExecutionInitiatedEventAttributes,
            WorkflowExecutionStartedEventAttributes,
        },
        taskqueue::v1::TaskQueue,
    };

    #[test]
    fn requires_every_exact_producer_port_without_duplicates() {
        let observation = PortId::from("observation");
        let sections = PortId::from("sections");
        let output = PortId::from("output");
        let operation = OperationRef {
            id: "test.producer".into(),
            revision: 1,
        };
        let edge = |consumer_port| RequiredProducer {
            consumer_port,
            operation: &operation,
            output_port: &output,
        };
        let both = BTreeSet::from([&observation, &sections]);
        assert!(verify_required_ports(&[edge(&observation), edge(&sections)], &both).is_ok());
        assert!(verify_required_ports(&[edge(&observation), edge(&observation)], &both).is_err());
        assert!(verify_required_ports(
            &[edge(&observation), edge(&sections)],
            &BTreeSet::from([&observation]),
        )
        .is_err());
    }

    #[test]
    fn rejects_links_without_observed_producers() {
        let proof = ObservedProducers {
            by_consumer_port: BTreeMap::new(),
            parent_start_bytes: b"{}".to_vec(),
            consumer_invocation_hash: operation_protocol::owner_content_hash(b"{}"),
        };
        assert_eq!(proof.parent_start_bytes(), b"{}");
        assert!(proof
            .verify_link(
                &PortId::from("sections"),
                &PortId::from("source"),
                &PortId::from("observation"),
                &PortId::from("html_snapshot"),
            )
            .is_err());
    }

    #[test]
    fn rejects_forged_reciprocal_parent() {
        let parent_id = TemporalExecutionIdentityV4 {
            workflow_id: "parent".into(),
            run_id: "parent-run".into(),
        };
        let child_id = TemporalExecutionIdentityV4 {
            workflow_id: "child".into(),
            run_id: "child-run".into(),
        };
        let input = Some(Payloads {
            payloads: vec![Payload {
                data: b"{}".to_vec(),
                ..Default::default()
            }],
        });
        let queue = Some(TaskQueue {
            name: "queue".into(),
            ..Default::default()
        });
        let ty = Some(WorkflowType {
            name: OWNER_OPERATION_CHILD_TYPE_V1.into(),
        });
        let parent = History {
            events: vec![
                HistoryEvent {
                    event_id: 2,
                    attributes: Some(
                        Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(
                            StartChildWorkflowExecutionInitiatedEventAttributes {
                                workflow_id: child_id.workflow_id.clone(),
                                workflow_type: ty.clone(),
                                task_queue: queue.clone(),
                                input: input.clone(),
                                ..Default::default()
                            },
                        ),
                    ),
                    ..Default::default()
                },
                HistoryEvent {
                    event_id: 3,
                    attributes: Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(
                        ChildWorkflowExecutionStartedEventAttributes {
                            initiated_event_id: 2,
                            workflow_execution: Some(WorkflowExecution {
                                workflow_id: child_id.workflow_id.clone(),
                                run_id: child_id.run_id.clone(),
                            }),
                            ..Default::default()
                        },
                    )),
                    ..Default::default()
                },
            ],
        };
        let mut child = History {
            events: vec![HistoryEvent {
                event_id: 1,
                attributes: Some(Attributes::WorkflowExecutionStartedEventAttributes(
                    WorkflowExecutionStartedEventAttributes {
                        workflow_type: ty,
                        task_queue: queue,
                        input,
                        parent_workflow_execution: Some(WorkflowExecution {
                            workflow_id: parent_id.workflow_id.clone(),
                            run_id: parent_id.run_id.clone(),
                        }),
                        parent_initiated_event_id: 2,
                        ..Default::default()
                    },
                )),
                ..Default::default()
            }],
        };
        assert!(pair(
            &parent,
            &child,
            &parent_id,
            &child_id,
            OWNER_OPERATION_CHILD_TYPE_V1,
            "queue"
        )
        .is_ok());
        if let Some(Attributes::WorkflowExecutionStartedEventAttributes(a)) =
            &mut child.events[0].attributes
        {
            a.parent_workflow_execution.as_mut().unwrap().run_id = "forged".into();
        }
        assert!(pair(
            &parent,
            &child,
            &parent_id,
            &child_id,
            OWNER_OPERATION_CHILD_TYPE_V1,
            "queue"
        )
        .is_err());
    }
}
