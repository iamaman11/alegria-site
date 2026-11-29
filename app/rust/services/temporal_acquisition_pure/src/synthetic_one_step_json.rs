//! Explicitly opted-in, provider-free one-step smoke for the isolated pilot.
//! Uses the *same* V2 parent and Acquisition Child as normal execution, but
//! only an immutable `.example.test` input. No SQL, source fetch or effects.

use std::collections::{BTreeMap, BTreeSet};

use acquisition::operations::{ClassifySourcePage, ClassifySourcePageInput};
use acquisition::source_relevance::{PageMode, PageUtilityClassifierOutput};
use anyhow::{ensure, Context, Result};
use operation_protocol::{
    owner_child_workflow_id_v2, owner_validation_child_workflow_id_v1, AdmittedArtifactV1,
    ArtifactBinding, ContractCatalog, ExecutionPlan, ExternalArtifact, Operation,
    OperationDagMachine, OperationDagReceiptV1, OperationDagRunV6, OperationNode,
    OwnerCommandWireV1, OwnerResultV1, OwnerValidationResultV1, PlanHash, RunScope,
    TemporalExecutionIdentityV4, TrustedRouteCatalog, DAG_MAX_INPUT_BYTES, DAG_MAX_RESULT_BYTES,
    OPERATION_DAG_PARENT_QUEUE_V2, OPERATION_DAG_PARENT_TYPE_V2,
    OPERATION_DAG_RUN_SCHEMA_REVISION_V6, OWNER_VALIDATION_CHILD_TYPE_V1, PLAN_SCHEMA_REVISION,
};
use serde::{de::DeserializeOwned, Serialize};
use temporalio_common::protos::temporal::api::common::v1::Payloads;
use temporalio_common::protos::temporal::api::history::v1::{
    history_event::Attributes, HistoryEvent,
};
use uuid::Uuid;

pub(super) const PILOT_TENANT: &str = "site-architect-pilot";

pub(super) fn synthetic_run(request_id: Uuid, build_id: &str) -> Result<OperationDagRunV6> {
    ensure!(!request_id.is_nil(), "synthetic request ID must not be nil");
    let route_catalog: TrustedRouteCatalog = super::trusted_owner_catalog(build_id)?;
    let installed = ClassifySourcePage::contract();
    let mut contracts = ContractCatalog::default();
    contracts.register_contract(installed.clone())?;
    let scope = RunScope {
        tenant_id: PILOT_TENANT.into(),
        run_id: request_id.to_string(),
    };
    let (input_port, input_schema) = installed
        .inputs
        .iter()
        .next()
        .context("ClassifySourcePage input port missing")?;
    let (output_port, _) = installed
        .outputs
        .iter()
        .next()
        .context("ClassifySourcePage output port missing")?;
    ensure!(installed.inputs.len() == 1 && installed.outputs.len() == 1);
    let payload = serde_json::to_vec(&ClassifySourcePageInput {
        url: "https://example.test/directory".into(),
        title: "Public test directory".into(),
        raw_text: "All countries".into(),
    })?;
    let plan = ExecutionPlan {
        schema_revision: PLAN_SCHEMA_REVISION,
        scope: scope.clone(),
        allowed_effects: BTreeSet::new(),
        external_artifacts: BTreeMap::from([(
            "source".into(),
            ExternalArtifact {
                schema: input_schema.clone(),
                scope: scope.clone(),
                provenance: "synthetic-example-test-only-v1".into(),
            },
        )]),
        pinned_contracts: Vec::new(),
        nodes: vec![OperationNode {
            instance: "one_step".into(),
            operation: installed.reference.clone(),
            inputs: BTreeMap::from([(
                input_port.clone(),
                ArtifactBinding::External {
                    artifact: "source".into(),
                },
            )]),
            outputs: BTreeMap::from([(output_port.clone(), "result".into())]),
            after: BTreeSet::new(),
            permitted_effects: BTreeSet::new(),
        }],
        hash: PlanHash(String::new()),
    }
    .seal(&contracts)?;
    let run = OperationDagRunV6 {
        schema_revision: OPERATION_DAG_RUN_SCHEMA_REVISION_V6,
        admitted: BTreeMap::from([(
            "source".into(),
            AdmittedArtifactV1 {
                schema: input_schema.clone(),
                scope,
                provenance: "synthetic-example-test-only-v1".into(),
                payload,
            },
        )]),
        owner_commands: BTreeMap::from([(
            "one_step".into(),
            OwnerCommandWireV1 {
                operation: installed.reference.clone(),
                owner: installed.owner.clone(),
                contract_hash: installed.fingerprint()?,
                command_bytes: b"{}".to_vec(),
            },
        )]),
        pinned_routes: route_catalog.trusted_snapshot_for([&installed.reference])?,
        plan,
    };
    run.plan.validate(route_catalog.catalog())?;
    route_catalog.validate_run_routes(&run)?;
    Ok(run)
}

fn checked_output(receipt: &OperationDagReceiptV1) -> Result<PageUtilityClassifierOutput> {
    ensure!(receipt.order == vec!["one_step".into()] && receipt.owner_results.len() == 1);
    let output = &receipt
        .artifacts
        .get(&"result".into())
        .context("synthetic Acquisition result absent")?
        .payload;
    let classified: PageUtilityClassifierOutput = serde_json::from_slice(output)?;
    ensure!(
        classified.page_mode == PageMode::DirectoryPage
            && !classified.allow_procedural_extraction
            && !classified.allow_editorial_extraction
            && !classified.allow_structural_extraction,
        "synthetic fixed source did not produce the expected classification"
    );
    Ok(classified)
}

#[derive(Serialize)]
pub(super) struct SyntheticChildEvidence {
    workflow_id: String,
    run_id: Uuid,
    initiated_event_id: i64,
    completed_event_id: i64,
}

fn payload(payloads: Option<&Payloads>, max: usize) -> Result<&[u8]> {
    let payloads = &payloads
        .context("synthetic History payload absent")?
        .payloads;
    ensure!(
        payloads.len() == 1 && !payloads[0].data.is_empty() && payloads[0].data.len() <= max,
        "synthetic History expected one bounded payload"
    );
    Ok(&payloads[0].data)
}

fn exact_event<'a, T>(
    history: &'a [HistoryEvent],
    select: impl Fn(&'a Attributes) -> Option<&'a T>,
) -> Result<(i64, &'a T)> {
    let mut events = history
        .iter()
        .filter_map(|event| Some((event.event_id, select(event.attributes.as_ref()?)?)));
    let found = events
        .next()
        .context("expected synthetic History event absent")?;
    ensure!(
        found.0 > 0 && events.next().is_none(),
        "ambiguous synthetic History event"
    );
    Ok(found)
}

fn completed_child<T: DeserializeOwned>(
    history: &[HistoryEvent],
    workflow_id: String,
    workflow_type: &str,
    queue: &str,
    request: &impl Serialize,
) -> Result<(T, SyntheticChildEvidence)> {
    let (initiated_event_id, initiated) = exact_event(history, |event| match event {
        Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(a)
            if a.workflow_id == workflow_id =>
        {
            Some(a)
        }
        _ => None,
    })?;
    ensure!(
        initiated
            .workflow_type
            .as_ref()
            .map(|kind| kind.name.as_str())
            == Some(workflow_type)
            && initiated
                .task_queue
                .as_ref()
                .map(|queue| queue.name.as_str())
                == Some(queue)
            && payload(initiated.input.as_ref(), DAG_MAX_INPUT_BYTES)?
                == serde_json::to_vec(request)?.as_slice(),
        "synthetic Child invocation differs from the sealed plan"
    );
    let (started_id, started) = exact_event(history, |event| match event {
        Attributes::ChildWorkflowExecutionStartedEventAttributes(a)
            if a.initiated_event_id == initiated_event_id =>
        {
            Some(a)
        }
        _ => None,
    })?;
    let execution = started
        .workflow_execution
        .as_ref()
        .context("synthetic Child identity absent")?;
    let run_id = Uuid::parse_str(&execution.run_id)?;
    let (completed_event_id, completed) = exact_event(history, |event| match event {
        Attributes::ChildWorkflowExecutionCompletedEventAttributes(a)
            if a.initiated_event_id == initiated_event_id =>
        {
            Some(a)
        }
        _ => None,
    })?;
    ensure!(
        execution.workflow_id == workflow_id
            && started
                .workflow_type
                .as_ref()
                .map(|kind| kind.name.as_str())
                == Some(workflow_type)
            && run_id.to_string() == execution.run_id
            && !run_id.is_nil()
            && completed.workflow_execution.as_ref() == Some(execution)
            && completed.started_event_id == started_id
            && initiated_event_id < started_id
            && started_id < completed_event_id,
        "synthetic Child completion does not match its server identity"
    );
    Ok((
        serde_json::from_slice(payload(completed.result.as_ref(), DAG_MAX_RESULT_BYTES)?)?,
        SyntheticChildEvidence {
            workflow_id,
            run_id,
            initiated_event_id,
            completed_event_id,
        },
    ))
}

pub(super) fn verify_history(
    run: OperationDagRunV6,
    routes: TrustedRouteCatalog,
    parent: TemporalExecutionIdentityV4,
    history: &[HistoryEvent],
    receipt: &OperationDagReceiptV1,
) -> Result<(
    PageUtilityClassifierOutput,
    SyntheticChildEvidence,
    SyntheticChildEvidence,
)> {
    ensure!(
        history.len() <= 1_000
            && history
                .windows(2)
                .all(|events| events[0].event_id < events[1].event_id)
            && history
                .iter()
                .filter(|event| matches!(
                    event.attributes.as_ref(),
                    Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(_))
                ))
                .count()
                == 2,
        "unexpected synthetic parent History shape"
    );
    let (start_id, start) = exact_event(history, |event| match event {
        Attributes::WorkflowExecutionStartedEventAttributes(a) => Some(a),
        _ => None,
    })?;
    ensure!(
        history
            .first()
            .is_some_and(|event| event.event_id == start_id)
            && start.workflow_type.as_ref().map(|kind| kind.name.as_str())
                == Some(OPERATION_DAG_PARENT_TYPE_V2)
            && start.task_queue.as_ref().map(|queue| queue.name.as_str())
                == Some(OPERATION_DAG_PARENT_QUEUE_V2)
            && payload(start.input.as_ref(), DAG_MAX_INPUT_BYTES)?
                == serde_json::to_vec(&run)?.as_slice(),
        "synthetic parent History Start differs from the requested plan"
    );
    let mut machine =
        OperationDagMachine::new_v2_with_owner_validation(&parent.workflow_id, run, routes)?;
    let requests = machine.v2_owner_validation_requests(parent.clone())?;
    let [(route, request)] = requests.as_slice() else {
        anyhow::bail!("synthetic plan must require exactly one validation Child");
    };
    let (validation_result, validation) = completed_child::<OwnerValidationResultV1>(
        history,
        owner_validation_child_workflow_id_v1(&parent, &request.plan_hash, &request.instance),
        OWNER_VALIDATION_CHILD_TYPE_V1,
        &route.task_queue,
        request,
    )?;
    machine.complete_v2_owner_validation(parent.clone(), &[validation_result])?;
    let invocations = machine.next_independent_owner_invocations(parent)?;
    let [(route, invocation)] = invocations.as_slice() else {
        anyhow::bail!("synthetic plan must require exactly one execution Child");
    };
    let (result, execution) = completed_child::<OwnerResultV1>(
        history,
        owner_child_workflow_id_v2(&invocation.checked_dispatch.execution_key),
        &route.workflow_type,
        &route.task_queue,
        invocation,
    )?;
    ensure!(
        validation.completed_event_id < execution.initiated_event_id
            && validation.run_id != execution.run_id,
        "synthetic execution was not scheduled after validation"
    );
    machine.advance_owner_result(result)?;
    let (completed_id, completed) = exact_event(history, |event| match event {
        Attributes::WorkflowExecutionCompletedEventAttributes(a) => Some(a),
        _ => None,
    })?;
    let reconstructed = serde_json::to_vec(&machine.finish()?)?;
    ensure!(
        history
            .last()
            .is_some_and(|event| event.event_id == completed_id)
            && execution.completed_event_id < completed_id
            && reconstructed == serde_json::to_vec(receipt)?
            && payload(completed.result.as_ref(), DAG_MAX_RESULT_BYTES)?
                == reconstructed.as_slice(),
        "synthetic result differs across the Child, parent History or returned receipt"
    );
    Ok((checked_output(receipt)?, validation, execution))
}

#[cfg(test)]
mod tests {
    use super::*;
    use temporalio_common::protos::temporal::api::history::v1::{
        ChildWorkflowExecutionCompletedEventAttributes,
        ChildWorkflowExecutionStartedEventAttributes,
        StartChildWorkflowExecutionInitiatedEventAttributes,
    };

    #[test]
    fn synthetic_one_step_is_exactly_one_pure_classification() {
        let id = Uuid::new_v4();
        let run = synthetic_run(id, &"a".repeat(40)).unwrap();
        assert_eq!(run.plan.scope.tenant_id, PILOT_TENANT);
        assert_eq!(run.plan.nodes.len(), 1);
        assert!(run.plan.allowed_effects.is_empty());
        assert!(run.plan.nodes[0].permitted_effects.is_empty());
        assert_eq!(run.pinned_routes.len(), 1);
        assert_eq!(
            run.pinned_routes[0].operation.id.as_str(),
            "acquisition.classify_source_page"
        );
        assert_eq!(run.pinned_routes[0].operation.revision, 1);
        assert!(
            String::from_utf8_lossy(&run.admitted[&"source".into()].payload)
                .contains("example.test")
        );
        assert!(synthetic_run(Uuid::nil(), &"a".repeat(40)).is_err());
        assert!(synthetic_run(id, "untrusted-build").is_err());
    }

    #[test]
    fn smoke_requires_completion_linked_to_the_exact_started_child() {
        let workflow_id = "exact-child";
        let run_id = Uuid::new_v4();
        let request = 42;
        let data = |value: &i32| Payloads {
            payloads: vec![
                temporalio_common::protos::temporal::api::common::v1::Payload {
                    data: serde_json::to_vec(value).unwrap(),
                    ..Default::default()
                },
            ],
        };
        let mut initiated = StartChildWorkflowExecutionInitiatedEventAttributes {
            workflow_id: workflow_id.into(),
            input: Some(data(&request)),
            workflow_type: Some(Default::default()),
            task_queue: Some(Default::default()),
            ..Default::default()
        };
        initiated.workflow_type.as_mut().unwrap().name = "owner".into();
        initiated.task_queue.as_mut().unwrap().name = "owner-queue".into();
        let mut started = ChildWorkflowExecutionStartedEventAttributes {
            initiated_event_id: 3,
            workflow_execution: Some(Default::default()),
            workflow_type: initiated.workflow_type.clone(),
            ..Default::default()
        };
        let identity = started.workflow_execution.as_mut().unwrap();
        identity.workflow_id = workflow_id.into();
        identity.run_id = run_id.to_string();
        let mut completed = ChildWorkflowExecutionCompletedEventAttributes {
            initiated_event_id: 3,
            started_event_id: 4,
            workflow_execution: started.workflow_execution.clone(),
            result: Some(data(&7)),
            ..Default::default()
        };
        let event = |event_id, attributes| HistoryEvent {
            event_id,
            attributes: Some(attributes),
            ..Default::default()
        };
        let mut history = vec![
            event(
                3,
                Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(initiated),
            ),
            event(
                4,
                Attributes::ChildWorkflowExecutionStartedEventAttributes(started),
            ),
        ];
        let read = |history: &[HistoryEvent]| {
            completed_child::<i32>(
                history,
                workflow_id.into(),
                "owner",
                "owner-queue",
                &request,
            )
        };
        assert!(read(&history).is_err());
        history.push(event(
            6,
            Attributes::ChildWorkflowExecutionCompletedEventAttributes(completed.clone()),
        ));
        let (result, proof) = read(&history).unwrap();
        assert_eq!(
            (result, proof.run_id, proof.completed_event_id),
            (7, run_id, 6)
        );

        completed.started_event_id = 5;
        history[2] = event(
            6,
            Attributes::ChildWorkflowExecutionCompletedEventAttributes(completed),
        );
        assert!(read(&history).is_err());
    }
}
