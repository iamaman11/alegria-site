//! Real, owner-isolated PostgreSQL V3 admission and cross-queue Temporal E2E.
//!
//! Production does not depend on this crate. The `e2e` feature compiles only
//! the genuine PG effect owner, its operator admission tests and the native
//! Temporal client, not the legacy runtime or external graph/vector providers.

#[cfg(all(test, feature = "e2e"))]
mod containers;

#[cfg(all(test, feature = "e2e"))]
mod mixed_site;

#[cfg(all(test, feature = "e2e"))]
#[allow(unused, warnings)]
mod tests {
    use super::containers::{PostgresHarness, TemporalHarness};
    use serial_test::serial;
    use std::{
        env, fs,
        path::PathBuf,
        process::{Child, Command, Stdio},
        time::Duration,
    };
    use temporalio_client::{
        Client, ClientOptions, Connection, ConnectionOptions, UntypedWorkflow,
        WorkflowFetchHistoryOptions, WorkflowGetResultOptions, WorkflowStartOptions,
    };
    use temporalio_common::protos::temporal::api::{
        enums::v1::EventType,
        history::v1::{history_event::Attributes, History},
    };
    use tokio::time::timeout;
    use url::Url;
    use uuid::Uuid;

    struct ChildGuard {
        child: Child,
    }

    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    fn workspace_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("workspace root")
            .to_path_buf()
    }

    // Use the exact native client transport of the production gateway. A
    // test-only connection does not need to compile SEO/runtime domain ports.
    async fn connect_client(
        temporal_url: &str,
        identity: String,
        namespace: &str,
    ) -> anyhow::Result<Client> {
        let opts = ConnectionOptions::new(Url::parse(temporal_url)?)
            .identity(identity)
            .build();
        let connection = Connection::connect(opts).await?;
        Client::new(connection, ClientOptions::new(namespace).build())
            .map_err(|error| anyhow::anyhow!("{error}"))
    }

    // The test reads the exact native Child independently of its parent
    // receipt. This is separate from the SQL or filesystem assertions in
    // the calling fixture; it is not a production attestation or live gate.
    async fn gate_a_pg_child_readback(
        client: &Client,
        operation: &operation_protocol::OperationRef,
        receipt: &operation_protocol::OperationDagReceiptV1,
    ) {
        use operation_protocol::{canonical_owner_result_hash, owner_content_hash, OwnerResultV1};
        use temporalio_common::data_converters::PayloadConverter;

        assert_eq!(receipt.order.len(), 1);
        assert_eq!(receipt.owner_results.len(), 1);
        let instance = &receipt.order[0];
        let expected = &receipt.owner_results[instance];
        assert!(!expected.receipt_bytes.is_empty());
        assert!(!receipt.produced_evidence.is_empty());
        let hash = canonical_owner_result_hash(expected).unwrap();
        let receipt_hash = owner_content_hash(&expected.receipt_bytes);
        let child_id =
            operation_protocol::owner_child_workflow_id_v2(&expected.dispatch_execution_key);
        for (artifact_id, proof) in &receipt.produced_evidence {
            assert_eq!(&proof.producer, instance);
            assert_eq!(&proof.artifact_id, artifact_id);
            assert_eq!(proof.child_workflow_id, child_id);
            assert_eq!(
                proof.dispatch_execution_key,
                expected.dispatch_execution_key
            );
            assert_eq!(proof.result_hash, hash);
            assert_eq!(proof.receipt_hash, receipt_hash);
            assert_eq!(
                proof.payload_hash,
                owner_content_hash(&receipt.artifacts[artifact_id].payload)
            );
            assert_eq!(
                expected.outputs[&proof.port],
                receipt.artifacts[artifact_id]
            );
        }
        let child = client.get_workflow_handle::<UntypedWorkflow>(child_id);
        let completed = timeout(
            Duration::from_secs(90),
            child.get_result(WorkflowGetResultOptions::default()),
        )
        .await
        .expect("independent PG owner result readback timed out")
        .expect("independent PG owner result readback failed");
        let actual: OwnerResultV1 = completed.to_value(&PayloadConverter::serde_json());
        assert_eq!(canonical_owner_result_hash(&actual).unwrap(), hash);
        assert_eq!(actual.receipt_bytes, expected.receipt_bytes);
        gate_a_pg_evidence(operation, "one_node_typed_result_child_readback");
    }

    // Signed MCP fixtures can author new operations without a test-side
    // registry. Recover the exact operation from the executing Child, never
    // from a guessed input shape, a test name or a group-level success.
    async fn observe_native_receipt(
        client: &Client,
        receipt: &operation_protocol::OperationDagReceiptV1,
    ) {
        use operation_protocol::{
            canonical_owner_result_hash, owner_child_workflow_id_v2, OwnerInvocationV1,
            OwnerResultV1,
        };
        use temporalio_common::data_converters::PayloadConverter;

        assert!(!receipt.order.is_empty());
        assert_eq!(receipt.order.len(), receipt.owner_results.len());
        for instance in &receipt.order {
            let expected = &receipt.owner_results[instance];
            let child = client.get_workflow_handle::<UntypedWorkflow>(owner_child_workflow_id_v2(
                &expected.dispatch_execution_key,
            ));
            let bytes = child
                .fetch_history(WorkflowFetchHistoryOptions::builder().build())
                .to_json()
                .await
                .expect("executing Child history");
            let history: History = serde_json::from_slice(&bytes).unwrap();
            let Some(Attributes::WorkflowExecutionStartedEventAttributes(start)) =
                &history.events[0].attributes
            else {
                panic!("expected Child start");
            };
            let inputs = &start.input.as_ref().unwrap().payloads;
            assert_eq!(inputs.len(), 1);
            let invocation: OwnerInvocationV1 = serde_json::from_slice(&inputs[0].data).unwrap();
            let dispatch = &invocation.checked_dispatch;
            assert_eq!(dispatch.plan_hash, receipt.plan_hash);
            assert_eq!(&dispatch.instance, instance);
            assert_eq!(dispatch.execution_key, expected.dispatch_execution_key);
            if receipt.order.len() == 1 {
                gate_a_pg_child_readback(client, &dispatch.operation, receipt).await;
                replay_independent_pg_read(client, &invocation, &bytes).await;
            } else {
                let completed = timeout(
                    Duration::from_secs(90),
                    child.get_result(WorkflowGetResultOptions::default()),
                )
                .await
                .unwrap()
                .unwrap();
                let actual: OwnerResultV1 = completed.to_value(&PayloadConverter::serde_json());
                assert_eq!(
                    canonical_owner_result_hash(&actual).unwrap(),
                    canonical_owner_result_hash(expected).unwrap()
                );
                gate_a_pg_evidence(
                    &dispatch.operation,
                    "composed_child_history_result_readback",
                );
            }
        }
    }

    // Complete both native replay proofs for the existing independent signed
    // read scenarios. Read the actual server Start and ValidateOnly history,
    // never synthesize an invocation or credit a composed result as independent.
    // Repeated reads of the same version need only one representative replay.
    async fn replay_independent_pg_read(
        client: &Client,
        invocation: &operation_protocol::OwnerInvocationV1,
        execution_history: &[u8],
    ) {
        use operation_protocol::{OperationDagRunV6, OperationRef};
        use std::{
            collections::BTreeSet,
            sync::{Mutex, OnceLock},
        };
        use temporalio_client::WorkflowDescribeOptions;

        let dispatch = &invocation.checked_dispatch;
        if !matches!(
            dispatch.operation.id.as_str(),
            "design.site_spec.read"
                | "design.site_spec.history"
                | "media.library.read"
                | "media.library.list"
                | "media.library.usage"
                | "planning.site_plan.read"
                | "planning.site_inventory.read"
                | "cms.content.read"
                | "cms.content.history"
                | "cms.content.approved"
                | "cms.content.compare"
                | "cms.content.review_history"
        ) {
            return;
        }
        assert_eq!(dispatch.owner.as_str(), "postgres_store");
        static REPLAYED: OnceLock<Mutex<BTreeSet<OperationRef>>> = OnceLock::new();
        let replayed = REPLAYED.get_or_init(|| Mutex::new(BTreeSet::new()));
        if replayed.lock().unwrap().contains(&dispatch.operation) {
            return;
        }
        let parent =
            client.get_workflow_handle::<UntypedWorkflow>(invocation.parent.workflow_id.clone());
        let description = parent
            .describe(WorkflowDescribeOptions::builder().build())
            .await
            .unwrap();
        assert_eq!(description.run_id(), invocation.parent.run_id.as_str());
        let events = parent
            .fetch_history(WorkflowFetchHistoryOptions::builder().build())
            .into_events()
            .await
            .unwrap();
        let Some(Attributes::WorkflowExecutionStartedEventAttributes(start)) =
            &events[0].attributes
        else {
            panic!("expected actual parent Start");
        };
        let payloads = &start.input.as_ref().unwrap().payloads;
        assert_eq!(payloads.len(), 1);
        let run: OperationDagRunV6 = serde_json::from_slice(&payloads[0].data).unwrap();
        assert_eq!(run.plan.hash, dispatch.plan_hash);
        assert_eq!(run.plan.nodes.len(), 1);
        assert_eq!(run.plan.nodes[0].instance, dispatch.instance);
        assert_eq!(run.plan.nodes[0].operation, dispatch.operation);
        let validations = events
            .iter()
            .filter_map(|event| match &event.attributes {
                Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(init))
                    if init.workflow_id.starts_with("alegria-owner-validate-v1-") =>
                {
                    Some(init.workflow_id.as_str())
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(validations.len(), 1);
        let validation_history =
            gate_a_validation_history(client, &run, &invocation.parent.run_id, validations[0])
                .await;
        for (phase, history) in [
            ("validation", validation_history.as_slice()),
            ("execution", execution_history),
        ] {
            let path =
                env::temp_dir().join(format!("alegria-ci-read-replay-{}.json", Uuid::new_v4()));
            fs::write(&path, history).unwrap();
            let result = Command::new(pg_v3_effect_worker_binary())
                .arg("--replay-owner-history")
                .arg(&path)
                .env_remove("DATABASE_URL")
                .env_remove("PG_EFFECT_WORKER_DATABASE_URL")
                .env_remove("PG_CMS_REVIEW_DATABASE_URL_FILE")
                .env_remove("PG_MONITORING_WRITER_DATABASE_URL_FILE")
                .env_remove("PG_MONITORING_READER_DATABASE_URL_FILE")
                .env("TEMPORAL_URL", "http://127.0.0.1:1")
                .output();
            fs::remove_file(path).unwrap();
            let operation = &dispatch.operation;
            let result = result.unwrap_or_else(|error| {
                panic!("cannot start {phase} replay for {operation:?}: {error}")
            });
            assert!(
                result.status.success(),
                "{phase} replay failed for {operation:?}: {}",
                result.status
            );
            assert!(
                String::from_utf8_lossy(&result.stdout)
                    .contains("CI_TEMPORAL_PG_OWNER_REPLAY=PASS"),
                "{phase} replay marker missing for {operation:?}"
            );
        }
        replayed.lock().unwrap().insert(dispatch.operation.clone());
        gate_a_pg_evidence(&dispatch.operation, "validate_only_readback_and_replay");
        gate_a_pg_evidence(
            &dispatch.operation,
            "native_read_scope_and_execution_replay",
        );
    }

    // Read the immutable validation request directly from the actual Child
    // history, then verify the independently fetched accepted result.
    async fn gate_a_validation_history(
        client: &Client,
        run: &operation_protocol::OperationDagRunV6,
        parent_run: &str,
        child_id: &str,
    ) -> Vec<u8> {
        use operation_protocol::{
            owner_validation_child_workflow_id_v1, OwnerValidationRequestV1,
            OwnerValidationResultV1,
        };
        use temporalio_common::data_converters::PayloadConverter;

        let child = client.get_workflow_handle::<UntypedWorkflow>(child_id.to_owned());
        let history = child
            .fetch_history(WorkflowFetchHistoryOptions::builder().build())
            .to_json()
            .await
            .expect("independent ValidateOnly history");
        let decoded: History = serde_json::from_slice(&history).unwrap();
        let starts = decoded
            .events
            .iter()
            .filter_map(|event| match &event.attributes {
                Some(Attributes::WorkflowExecutionStartedEventAttributes(start)) => Some(start),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(starts.len(), 1);
        let payloads = &starts[0].input.as_ref().unwrap().payloads;
        assert_eq!(payloads.len(), 1);
        let request: OwnerValidationRequestV1 = serde_json::from_slice(&payloads[0].data).unwrap();
        request.verify_against_run(run).unwrap();
        assert_eq!(request.parent.run_id, parent_run);
        assert_eq!(
            child_id,
            owner_validation_child_workflow_id_v1(
                &request.parent,
                &request.plan_hash,
                &request.instance,
            )
        );
        assert!(request.produced_input_ports.is_empty());
        assert!(scheduled_temporal_activities(&history).is_empty());
        let completed = timeout(
            Duration::from_secs(90),
            child.get_result(WorkflowGetResultOptions::default()),
        )
        .await
        .expect("independent ValidateOnly result timeout")
        .expect("independent ValidateOnly result unavailable");
        let result: OwnerValidationResultV1 = completed.to_value(&PayloadConverter::serde_json());
        result.verify_success(&request).unwrap();
        history
    }

    fn gate_a_pg_evidence(operation: &operation_protocol::OperationRef, evidence: &str) {
        eprintln!(
            "CI_GATE_A_OPERATION={}@{} evidence={}",
            operation.id.as_str(),
            operation.revision,
            evidence
        );
    }

    fn owner_failure_diagnostic(
        history_json: &[u8],
    ) -> Option<operation_protocol::owner_failure_diagnostic::OwnerFailureDiagnosticV1> {
        use operation_protocol::owner_failure_diagnostic::OwnerFailureDiagnosticV1;

        let history: History = serde_json::from_slice(history_json).unwrap();
        let failure = history
            .events
            .iter()
            .find_map(|event| match &event.attributes {
                Some(Attributes::WorkflowExecutionFailedEventAttributes(attributes)) => {
                    attributes.failure.as_ref()
                }
                _ => None,
            });
        let mut failure = failure?;
        for _ in 0..16 {
            if let Some(diagnostic) =
                OwnerFailureDiagnosticV1::from_temporal_message(&failure.message)
            {
                return Some(diagnostic);
            }
            let Some(cause) = failure.cause.as_deref() else {
                break;
            };
            failure = cause;
        }
        None
    }

    fn assert_owner_failure_code(history_json: &[u8], code: &str) {
        let diagnostic = owner_failure_diagnostic(history_json).unwrap_or_else(|| {
            panic!("typed diagnostic {code} absent from the owner workflow failure")
        });
        assert_eq!(diagnostic.code, code);
        assert_eq!(diagnostic.item_index, None);
    }

    /// Reject missing/unknown scheduled-event protobuf layouts rather than
    /// interpreting them as an empty Activity sequence.
    fn scheduled_temporal_activities(history_json: &[u8]) -> Vec<String> {
        let history: History =
            serde_json::from_slice(history_json).expect("decode SDK-generated Temporal History");
        assert!(
            !history.events.is_empty(),
            "actual Temporal History must contain events"
        );
        history
            .events
            .iter()
            .filter_map(|event| {
                if event.event_type != EventType::ActivityTaskScheduled as i32 {
                    return None;
                }
                let Some(Attributes::ActivityTaskScheduledEventAttributes(attributes)) =
                    event.attributes.as_ref()
                else {
                    panic!(
                        "scheduled Temporal Activity event {} lacks matching attributes",
                        event.event_id
                    );
                };
                Some(
                    attributes
                        .activity_type
                        .as_ref()
                        .expect("scheduled Temporal Activity missing activity_type")
                        .name
                        .clone(),
                )
            })
            .collect()
    }

    include!("tests/pg_v3_truth_review_effect_tests.rs");
    include!("tests/pg_v3_truth_source_observation_tests.rs");
    include!("tests/pg_v3_manual_editorial_task_tests.rs");
    include!("tests/pg_v3_automatic_editorial_owner_tests.rs");
    include!("tests/pg_v3_knowledge_vector_owner_tests.rs");
    include!("tests/pg_v3_site_plan_owner_tests.rs");
    include!("tests/pg_v3_cms_review_owner_tests.rs");
    include!("tests/pg_v3_native_web_owner_tests.rs");
    include!("tests/pg_v3_admission_race_tests.rs");
    include!("tests/pg_v3_operator_cli_tests.rs");
    include!("tests/pg_v5_ordered_children_tests.rs");
    include!("tests/pg_v3_temporal_cross_queue_tests.rs");
    include!("tests/pg_v6_tenant_ingress_tests.rs");
}
