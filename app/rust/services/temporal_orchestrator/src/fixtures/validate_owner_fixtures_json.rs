//! Offline acceptance runner for actual owner ValidateOnly Workflows. Its
//! private parent only creates ValidateOnly children. Production MCP remains
//! limited to pure plans in `validate(mode=owners)`.
use std::{collections::BTreeSet, path::Path, sync::OnceLock, time::Duration};

use anyhow::{ensure, Context, Result};
use futures_util::{stream, StreamExt};
use operation_protocol::{
    compile_unadmitted_inline_recipe, operation_dag_parent_workflow_id_v2,
    owner_validation_child_workflow_id_v1, InlinePureRecipe, InlinePureRecipeStep,
    InlinePureSource, OperationDagMachine, OperationDagRunV6, OperationRef,
    OwnerValidationRequestV1, OwnerValidationResultV1, PortId, TemporalExecutionIdentityV4,
    TrustedRouteCatalog, OWNER_OPERATION_CHILD_TYPE_V1, OWNER_VALIDATION_CHILD_TYPE_V1,
};
use serde::{Deserialize, Serialize};
use temporalio_client::{
    Client, ClientOptions, Connection, ConnectionOptions, UntypedWorkflow,
    WorkflowFetchHistoryOptions, WorkflowGetResultOptions, WorkflowStartOptions,
};
use temporalio_common::WorkflowDefinition;
use temporalio_common::{
    data_converters::{PayloadConverter, RawValue},
    protos::temporal::api::history::v1::history_event::Attributes,
};
use temporalio_macros::{workflow, workflow_methods};
use temporalio_sdk::runtime::RuntimeOptions;
use temporalio_sdk::{
    ApplicationFailure, ChildWorkflowOptions, Runtime, Worker, WorkerOptions, WorkflowContext,
    WorkflowContextView, WorkflowResult, WorkflowTermination,
};

const QUEUE: &str = "alegria-b3-fixture-validation";
static ROUTES: OnceLock<TrustedRouteCatalog> = OnceLock::new();

#[derive(Clone, Copy)]
struct ValidateOnly;

impl WorkflowDefinition for ValidateOnly {
    type Input = OwnerValidationRequestV1;
    type Output = OwnerValidationResultV1;

    fn name(&self) -> &str {
        OWNER_VALIDATION_CHILD_TYPE_V1
    }
}

fn workflow_error(error: impl std::fmt::Display) -> WorkflowTermination {
    WorkflowTermination::failed_application(ApplicationFailure::non_retryable(
        std::io::Error::other(error.to_string()),
    ))
}

#[workflow]
struct AlegriaFixtureValidationWorkflow {
    run: OperationDagRunV6,
}

#[workflow_methods]
impl AlegriaFixtureValidationWorkflow {
    #[init]
    fn new(_ctx: &WorkflowContextView, run: OperationDagRunV6) -> Self {
        Self { run }
    }

    #[run]
    async fn run(ctx: &mut WorkflowContext<Self>) -> WorkflowResult<OwnerValidationResultV1> {
        let parent = TemporalExecutionIdentityV4 {
            workflow_id: ctx.info().workflow_id().to_string(),
            run_id: ctx.run_id().to_string(),
        };
        let mut machine = OperationDagMachine::new_v2_with_owner_validation(
            &parent.workflow_id,
            ctx.state(|state| state.run.clone()),
            ROUTES.get().expect("installed fixture catalog").clone(),
        )
        .map_err(workflow_error)?;
        let mut requests = machine
            .v2_owner_validation_requests(parent.clone())
            .map_err(workflow_error)?;
        if requests.len() != 1 || requests[0].0.workflow_type != OWNER_OPERATION_CHILD_TYPE_V1 {
            return Err(workflow_error("expected one pinned owner route"));
        }
        let (route, request) = requests.remove(0);
        let options = ChildWorkflowOptions::builder()
            .workflow_id(owner_validation_child_workflow_id_v1(
                &parent,
                &request.plan_hash,
                &request.instance,
            ))
            .task_queue(route.task_queue)
            .build();
        let result = ctx
            .start_child_workflow(ValidateOnly, request.clone(), options)
            .await
            .map_err(workflow_error)?
            .result()
            .await
            .map_err(workflow_error)?;
        result.verify_success(&request).map_err(workflow_error)?;
        machine
            .complete_v2_owner_validation(parent, std::slice::from_ref(&result))
            .map_err(workflow_error)?;
        Ok(result)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    operation: OperationRef,
    inputs: std::collections::BTreeMap<PortId, String>,
}

#[derive(Serialize)]
struct Accepted {
    #[serde(flatten)]
    owner_result: OwnerValidationResultV1,
    run_id: String,
    validation_child: String,
    execution_children: u8,
    activities: u8,
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum Evidence {
    Accepted(Accepted),
    Failed {
        operation: OperationRef,
        error: String,
    },
    TimedOut {
        operation: OperationRef,
    },
}

async fn validate(client: Client, fixture: Fixture) -> Result<Accepted> {
    let run_id = uuid::Uuid::new_v4().to_string();
    let routes = ROUTES.get().context("missing fixture catalog")?;
    let recipe = InlinePureRecipe {
        steps: vec![InlinePureRecipeStep {
            id: "one_step".into(),
            operation: fixture.operation.clone(),
            inputs: fixture
                .inputs
                .into_iter()
                .map(|(port, value)| {
                    (
                        port,
                        InlinePureSource::Literal {
                            payload: value.into_bytes(),
                        },
                    )
                })
                .collect(),
            after: BTreeSet::new(),
        }],
    };
    let (run, _) = compile_unadmitted_inline_recipe(routes, "mcp-fixture", &run_id, &recipe)?;
    let workflow_id = operation_dag_parent_workflow_id_v2(&run_id);
    let handle = client
        .start_workflow(
            UntypedWorkflow::new("AlegriaFixtureValidationWorkflow"),
            RawValue::from_value(&run, &PayloadConverter::serde_json()),
            WorkflowStartOptions::new(QUEUE, workflow_id).build(),
        )
        .await?;
    let result: OwnerValidationResultV1 = handle
        .get_result(WorkflowGetResultOptions::default())
        .await?
        .to_value(&PayloadConverter::serde_json());
    ensure!(
        result.operation == fixture.operation && result.accepted,
        "wrong owner result"
    );
    let mut history = handle.fetch_history(WorkflowFetchHistoryOptions::builder().build());
    let mut validation_children = 0;
    let mut child_id = None;
    while let Some(event) = history.next().await {
        match event?.attributes {
            Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(event)) => {
                ensure!(
                    event
                        .workflow_type
                        .as_ref()
                        .is_some_and(|kind| kind.name == OWNER_VALIDATION_CHILD_TYPE_V1),
                    "unexpected child type"
                );
                validation_children += 1;
                child_id = Some(event.workflow_id);
            }
            Some(Attributes::ActivityTaskScheduledEventAttributes(_)) => {
                anyhow::bail!("unexpected parent Activity")
            }
            _ => {}
        }
    }
    ensure!(validation_children == 1, "expected one ValidateOnly child");
    let child_id = child_id.context("missing child ID")?;
    let child = client.get_workflow_handle::<UntypedWorkflow>(child_id.clone());
    let mut history = child.fetch_history(WorkflowFetchHistoryOptions::builder().build());
    let mut completed = false;
    while let Some(event) = history.next().await {
        match event?.attributes {
            Some(Attributes::WorkflowExecutionCompletedEventAttributes(_)) => completed = true,
            Some(Attributes::ActivityTaskScheduledEventAttributes(_))
            | Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(_)) => {
                anyhow::bail!("unexpected work from ValidateOnly child")
            }
            _ => {}
        }
    }
    ensure!(completed, "missing ValidateOnly completion");
    Ok(Accepted {
        owner_result: result,
        run_id,
        validation_child: child_id,
        execution_children: 0,
        activities: 0,
    })
}

#[tokio::main]
async fn main() -> Result<()> {
    let fixtures: Vec<Fixture> = serde_json::from_reader(std::io::stdin().lock())?;
    ensure!(!fixtures.is_empty(), "no fixtures supplied");
    let namespace = std::env::var("TEMPORAL_NAMESPACE")?;
    ensure!(
        namespace.starts_with("mcp-b3-"),
        "dedicated MCP B3 namespace required"
    );
    let catalog = std::env::var("TEMPORAL_OPERATION_DAG_CATALOG_PATH")?;
    ROUTES
        .set(trusted_owner_catalog::load_trusted_owner_bundle(Path::new(&catalog))?.routes)
        .map_err(|_| anyhow::anyhow!("catalog already initialized"))?;
    let connection = Connection::connect(
        ConnectionOptions::new(url::Url::parse(&std::env::var("TEMPORAL_URL")?)?)
            .identity("mcp-b3-fixture-validator".to_owned())
            .build(),
    )
    .await?;
    let client = Client::new(connection, ClientOptions::new(namespace).build())?;
    let runtime = Runtime::from_current_tokio(
        RuntimeOptions::builder()
            .build()
            .map_err(anyhow::Error::msg)?,
    )?;
    let mut options = WorkerOptions::new(QUEUE).build();
    options.register_workflow::<AlegriaFixtureValidationWorkflow>()?;
    let mut worker = Worker::new(&runtime, client.clone(), options)?;
    let shutdown = worker.shutdown_handle();
    let validate_fixtures = async {
        let mut results = stream::iter(fixtures)
            .map(|fixture| {
                let client = client.clone();
                async move {
                    let operation = fixture.operation.clone();
                    match tokio::time::timeout(Duration::from_secs(90), validate(client, fixture))
                        .await
                    {
                        Ok(Ok(evidence)) => Evidence::Accepted(evidence),
                        Ok(Err(error)) => Evidence::Failed {
                            operation,
                            error: format!("{error:#}"),
                        },
                        Err(_) => Evidence::TimedOut { operation },
                    }
                }
            })
            .buffer_unordered(8);
        let mut failed = 0;
        while let Some(evidence) = results.next().await {
            failed += usize::from(!matches!(&evidence, Evidence::Accepted(_)));
            println!(
                "{}",
                serde_json::to_string(&evidence).expect("serialize fixture evidence")
            );
        }
        shutdown();
        failed
    };
    let (worker_result, failed) = tokio::join!(worker.run(), validate_fixtures);
    worker_result?;
    ensure!(failed == 0, "{failed} owner preflights failed");
    Ok(())
}
