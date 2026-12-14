//! Native Temporal child -> PG admission -> Qdrant E2E, including retry History proof.

#[cfg(all(test, feature = "e2e"))]
#[path = "../../integration_pg_v3_e2e/src/containers.rs"]
mod temporal_containers;

#[cfg(all(test, feature = "e2e"))]
#[allow(unused)]
mod tests {
    use super::temporal_containers::TemporalHarness;
    use integration_data_fixtures::{PostgresHarness, QdrantHarness};
    use qdrant_contracts::{
        QdrantKeywordProjectionCommandV1, QdrantProjectionRunV1, QDRANT_DAG_PARENT_QUEUE_V1,
        QDRANT_DAG_PARENT_TYPE_V1,
    };
    use serial_test::serial;
    use std::{
        env, fs,
        os::unix::fs::PermissionsExt,
        path::PathBuf,
        process::{Child, Command},
        time::Duration,
    };
    use temporalio_client::{
        Client, ClientOptions, Connection, ConnectionOptions, UntypedSignal, UntypedWorkflow,
        WorkflowDescribeOptions, WorkflowExecutionInfo, WorkflowFetchHistoryOptions,
        WorkflowGetResultOptions, WorkflowSignalOptions, WorkflowStartOptions,
    };
    use temporalio_common::{
        data_converters::{PayloadConverter, RawValue},
        protos::temporal::api::history::v1::history_event::Attributes,
    };
    use tokio::time::{sleep, timeout};
    use url::Url;
    use uuid::Uuid;

    struct ChildGuard(Option<Child>);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            if let Some(mut child) = self.0.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    fn binary(variable: &str) -> PathBuf {
        let value = PathBuf::from(
            env::var_os(variable).expect("CI must supply exact-source worker binary"),
        );
        assert!(value.is_file(), "native worker binary missing: {variable}");
        value
    }

    // Connect with the SDK already used by the test. The mixed-owner harness
    // must not compile the production SEO gateway just to inspect History.
    async fn connect_client(
        temporal_url: &str,
        identity: String,
        namespace: &str,
    ) -> anyhow::Result<Client> {
        let options = ConnectionOptions::new(Url::parse(temporal_url)?)
            .identity(identity)
            .build();
        let connection = Connection::connect(options).await?;
        Client::new(connection, ClientOptions::new(namespace).build())
            .map_err(|e| anyhow::anyhow!("{e}"))
    }

    fn secret(prefix: &str, value: &str) -> PathBuf {
        let path = env::temp_dir().join(format!("{prefix}-{}", Uuid::new_v4()));
        fs::write(&path, value).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        path
    }

    // CI evidence only: independently read the native executable Child.
    // Pure fixture evidence does not attest a deployed user or provider effect.
    async fn gate_a_pure_child_readback(
        client: &Client,
        operation: &operation_protocol::OperationRef,
        child_id: &str,
        expected: &operation_protocol::OwnerResultV1,
    ) {
        let child = client.get_workflow_handle::<UntypedWorkflow>(child_id.to_owned());
        let completed = timeout(
            Duration::from_secs(90),
            child.get_result(WorkflowGetResultOptions::default()),
        )
        .await
        .expect("independent owner result readback timed out")
        .expect("independent owner result readback failed");
        let actual: operation_protocol::OwnerResultV1 =
            completed.to_value(&PayloadConverter::serde_json());
        assert_eq!(
            operation_protocol::canonical_owner_result_hash(&actual).unwrap(),
            operation_protocol::canonical_owner_result_hash(expected).unwrap(),
            "{} owner result differs from the native Child",
            operation.id.as_str()
        );
        assert!(!actual.receipt_bytes.is_empty());
        assert_eq!(actual.receipt_bytes, expected.receipt_bytes);
        eprintln!(
            "CI_GATE_A_OPERATION={}@{} evidence=one_node_typed_result_child_readback_both_replays",
            operation.id.as_str(),
            operation.revision
        );
    }

    fn gate_a_invalid_input_refused(
        operation: &operation_protocol::OperationRef,
        events: &[temporalio_common::protos::temporal::api::history::v1::HistoryEvent],
    ) {
        gate_a_expect_validation_refusal(
            operation,
            events,
            operation_protocol::owner_failure_diagnostic::OwnerFailureDiagnosticV1::validation_rejected(),
        );
    }

    fn gate_a_expect_validation_refusal(
        operation: &operation_protocol::OperationRef,
        events: &[temporalio_common::protos::temporal::api::history::v1::HistoryEvent],
        expected: operation_protocol::owner_failure_diagnostic::OwnerFailureDiagnosticV1,
    ) {
        use operation_protocol::owner_failure_diagnostic::OwnerFailureDiagnosticV1;
        let mut failures = events.iter().filter_map(|event| match &event.attributes {
            Some(Attributes::ChildWorkflowExecutionFailedEventAttributes(failed)) => Some(failed),
            _ => None,
        });
        let failed = failures.next().expect("failed validation Child");
        assert!(failures.next().is_none());
        let validation = events
            .iter()
            .find(|event| event.event_id == failed.initiated_event_id)
            .unwrap();
        assert!(matches!(&validation.attributes,
            Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(init))
                if init.workflow_id.starts_with("alegria-owner-validate-v1-")
        ));
        let diagnostic = std::iter::successors(failed.failure.as_ref(), |f| f.cause.as_deref())
            .take(16)
            .find_map(|f| OwnerFailureDiagnosticV1::from_temporal_message(&f.message));
        assert_eq!(
            diagnostic,
            Some(expected),
            "wrong refusal for {operation:?}"
        );
        eprintln!(
            "CI_GATE_A_OPERATION={}@{} evidence=typed_owner_diagnostic_readback",
            operation.id.as_str(),
            operation.revision
        );
        eprintln!(
            "CI_GATE_A_OPERATION={}@{} evidence=invalid_input_validate_only_no_execution",
            operation.id.as_str(),
            operation.revision
        );
    }

    struct ScopedEnvironment {
        old: Vec<(String, Option<std::ffi::OsString>)>,
    }

    impl ScopedEnvironment {
        fn apply(changes: &[(&str, &str)]) -> Self {
            let mut old = Vec::with_capacity(changes.len());
            for &(name, value) in changes {
                old.push((name.to_owned(), std::env::var_os(name)));
                std::env::set_var(name, value);
            }
            Self { old }
        }
    }

    impl Drop for ScopedEnvironment {
        fn drop(&mut self) {
            for (name, previous) in self.old.drain(..).rev() {
                if let Some(value) = previous {
                    std::env::set_var(&name, value);
                } else {
                    std::env::remove_var(&name);
                }
            }
        }
    }

    include!("tests/native_temporal_qdrant_tests.rs");
    include!("tests/native_temporal_mixed_owner_tests.rs");
    include!("tests/native_temporal_dataforseo_tests.rs");
    include!("tests/native_temporal_acquisition_tests.rs");
    include!("tests/native_temporal_seo_steps_tests.rs");
    include!("tests/native_temporal_truth_tests.rs");
    include!("tests/native_temporal_semantic_pure_tests.rs");
    include!("tests/native_temporal_mixed_pure_composition_tests.rs");
    include!("tests/native_one_step_grant_tests.rs");
    include!("tests/trusted_site_architect_owner_catalog_tests.rs");
}
