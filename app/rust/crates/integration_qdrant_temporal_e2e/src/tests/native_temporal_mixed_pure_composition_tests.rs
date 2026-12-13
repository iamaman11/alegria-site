// Three different independently built pure owners in one genuine native
// Temporal V2 parent. This proves a selectable multi-owner DAG, not a forged
// Produced bridge: the three current owner-defined DTOs have different artifact
// schemas and are correctly forbidden from consuming each other's output.
// User-authored External inputs here are explicitly unverified (no source or
// SQL user-grant attestation is claimed by this direct CI workflow).

#[cfg(feature = "e2e")]
fn mixed_pure_native_v2_case(
    build_id: &str,
    reverse_nodes: bool,
) -> (
    operation_protocol::OperationDagRunV6,
    operation_protocol::TrustedRouteCatalog,
) {
    use acquisition::operations::ClassifySourcePage;
    use operation_protocol::{
        AdmittedArtifactV1, ArtifactBinding, ContractCatalog, ExecutionPlan, ExternalArtifact,
        Operation, OperationDagRunV6, OperationNode, OwnerCommandWireV1, PinnedOwnerRouteV1,
        PlanHash, RunScope, TrustedRouteCatalog, OPERATION_DAG_RUN_SCHEMA_REVISION_V6,
        OWNER_OPERATION_CHILD_TYPE_V1, PLAN_SCHEMA_REVISION,
    };
    use seo_steps::owner_pure_operations::ExtractProceduralRules;
    use std::collections::{BTreeMap, BTreeSet};
    use truth_domain::operations::JudgeCompletenessV1;

    let scope = RunScope {
        tenant_id: "ci-mixed-three-pure-owners".into(),
        run_id: Uuid::new_v4().to_string(),
    };
    let owners = [
        (
            "acquisition",
            ClassifySourcePage::contract(),
            "alegria-acquisition-pure-owner-v1",
            br#"{"url":"https://ci-user-input.example.test/directory","title":"Directory","raw_text":"Unverified page text"}"#.to_vec(),
        ),
        (
            "seo",
            ExtractProceduralRules::contract(),
            "alegria-seo-steps-pure-owner-v1",
            br#"{"section_id":"section-1","raw_text":"Mandatory visa fee is 80 EUR.","mentions":[{"raw_text":"80 EUR","entity_type":"fee","has_numeric":true,"is_central":true,"confidence":0.9}]}"#.to_vec(),
        ),
        (
            "truth",
            JudgeCompletenessV1::contract(),
            "alegria-truth-pure-owner-v1",
            br#"{"section_id":"section-1","raw_text":"user-supplied fee EUR 25","source_numeric_tokens":["25"],"extracted_numeric_tokens":[],"extracted_rule_keys":[]}"#.to_vec(),
        ),
    ];
    let mut contracts = ContractCatalog::default();
    let mut routes = TrustedRouteCatalog::default();
    let mut external_artifacts = BTreeMap::new();
    let mut admitted = BTreeMap::new();
    let mut nodes = Vec::new();
    let mut owner_commands = BTreeMap::new();

    for (instance, contract, queue, payload) in owners {
        contracts.register_contract(contract.clone()).unwrap();
        routes.register(
            contract.clone(),
            PinnedOwnerRouteV1 {
                operation: contract.reference.clone(),
                owner: contract.owner.clone(),
                contract_hash: contract.fingerprint().unwrap(),
                workflow_type: OWNER_OPERATION_CHILD_TYPE_V1.into(),
                task_queue: queue.into(),
                build_id: build_id.into(),
            },
        ).unwrap();
        let source_id = format!("{instance}_source");
        let result_id = format!("{instance}_result");
        let input_schema = contract.inputs[&"input".into()].clone();
        let provenance = "ci-user-supplied-unverified-dto".to_owned();
        external_artifacts.insert(source_id.as_str().into(), ExternalArtifact {
            schema: input_schema.clone(),
            scope: scope.clone(),
            provenance: provenance.clone(),
        });
        admitted.insert(source_id.as_str().into(), AdmittedArtifactV1 {
            schema: input_schema,
            scope: scope.clone(),
            provenance,
            payload,
        });
        nodes.push(OperationNode {
            instance: instance.into(),
            operation: contract.reference.clone(),
            inputs: BTreeMap::from([(
                "input".into(),
                ArtifactBinding::External { artifact: source_id.as_str().into() },
            )]),
            outputs: BTreeMap::from([("output".into(), result_id.as_str().into())]),
            after: BTreeSet::new(),
            permitted_effects: BTreeSet::new(),
        });
        owner_commands.insert(instance.into(), OwnerCommandWireV1 {
            operation: contract.reference.clone(),
            owner: contract.owner.clone(),
            contract_hash: contract.fingerprint().unwrap(),
            command_bytes: b"{}".to_vec(),
        });
    }
    if reverse_nodes {
        nodes.reverse();
    }
    let plan = ExecutionPlan {
        schema_revision: PLAN_SCHEMA_REVISION,
        scope,
        allowed_effects: BTreeSet::new(),
        external_artifacts,
        pinned_contracts: Vec::new(),
        nodes,
        hash: PlanHash(String::new()),
    }.seal(&contracts).expect("three independently selectable zero-effect owner operations");
    let pinned_routes = routes.trusted_snapshot_for(
        plan.nodes.iter().map(|node| &node.operation),
    ).unwrap();
    let run = OperationDagRunV6 {
        schema_revision: OPERATION_DAG_RUN_SCHEMA_REVISION_V6,
        plan,
        admitted,
        owner_commands,
        pinned_routes,
    };
    routes.validate_run_routes(&run).unwrap();
    (run, routes)
}

#[cfg(feature = "e2e")]
fn mixed_pure_owner_catalog(
    run: &operation_protocol::OperationDagRunV6,
    routes: &operation_protocol::TrustedRouteCatalog,
) -> serde_json::Value {
    let schemas = [
        acquisition::operation_owner_schema_json::acquisition_owner_schemas().unwrap(),
        seo_steps::operation_owner_schema_json::seo_steps_owner_schemas().unwrap(),
        truth_domain::operation_owner_schema_json::truth_pure_operation_owner_schemas().unwrap(),
    ];
    let entries: Vec<_> = run.pinned_routes.iter().map(|route| {
        let contract = routes.catalog().contract(&route.operation).unwrap();
        let pin = schemas.iter().find_map(|owned| owned.get(&route.operation))
            .expect("exact-source owner must issue its DTO schema");
        serde_json::json!({
            "contract": contract,
            "route": route,
            "parameter_schema": {"type":"object","additionalProperties":false},
            "owner_schema": pin,
        })
    }).collect();
    serde_json::json!({"schema_revision":3,"entries":entries})
}

#[cfg(feature = "e2e")]
#[test]
fn central_schema_audit_covers_all_declared_acquisition_seo_truth_operations() {
    use acquisition::operations::{ClassifySourcePage, EvaluateDomBlocks, SectionHtml};
    use operation_protocol::{Operation, PinnedOwnerRouteV1, OWNER_OPERATION_CHILD_TYPE_V1};
    use seo_steps::owner_pure_operations::{
        BuildSeoOpportunities, ExtractProceduralRules, NormalizeSerpQueries,
    };
    use truth_domain::operations::{DetectContradictionsV1, JudgeCompletenessV1};

    let build_id = "0123456789abcdef0123456789abcdef01234567";
    let operations = [
        (
            ClassifySourcePage::contract(),
            "alegria-acquisition-pure-owner-v1",
        ),
        (
            EvaluateDomBlocks::contract(),
            "alegria-acquisition-pure-owner-v1",
        ),
        (SectionHtml::contract(), "alegria-acquisition-pure-owner-v1"),
        (
            ExtractProceduralRules::contract(),
            "alegria-seo-steps-pure-owner-v1",
        ),
        (
            NormalizeSerpQueries::contract(),
            "alegria-seo-steps-pure-owner-v1",
        ),
        (
            BuildSeoOpportunities::contract(),
            "alegria-seo-steps-pure-owner-v1",
        ),
        (
            JudgeCompletenessV1::contract(),
            "alegria-truth-pure-owner-v1",
        ),
        (
            DetectContradictionsV1::contract(),
            "alegria-truth-pure-owner-v1",
        ),
    ];
    let schemas = [
        acquisition::operation_owner_schema_json::acquisition_owner_schemas().unwrap(),
        seo_steps::operation_owner_schema_json::seo_steps_owner_schemas().unwrap(),
        truth_domain::operation_owner_schema_json::truth_pure_operation_owner_schemas().unwrap(),
    ];
    for (contract, queue) in operations {
        let pin = schemas
            .iter()
            .find_map(|owned| owned.get(&contract.reference))
            .expect("declared operation must have an owner-generated schema");
        pin.validate(&contract).unwrap();
        let route = PinnedOwnerRouteV1 {
            operation: contract.reference.clone(),
            owner: contract.owner.clone(),
            contract_hash: contract.fingerprint().unwrap(),
            workflow_type: OWNER_OPERATION_CHILD_TYPE_V1.into(),
            task_queue: queue.into(),
            build_id: build_id.into(),
        };
        let required = [contract.reference.clone()];
        let entry = serde_json::json!({
            "contract": contract,
            "route": route,
            "parameter_schema": {"type":"object","additionalProperties":false},
            "owner_schema": pin,
        });
        let manifest = serde_json::json!({"schema_revision":3,"entries":[entry]});
        let report = trusted_owner_catalog::audit_v3_owner_schemas(
            &serde_json::to_vec(&manifest).unwrap(),
            &required,
        )
        .unwrap();
        assert_eq!(
            report.status,
            trusted_owner_catalog::OwnerSchemaAuditStatusV1::StructurallyValidOnly
        );
        assert_eq!(report.operations.len(), 1);
        let operation = &required[0];
        let row = report
            .operations
            .iter()
            .find(|row| &row.operation == operation)
            .unwrap();
        assert_eq!(row.build_id, build_id);
        assert!(row.route_declared && !row.inputs.is_empty() && !row.outputs.is_empty());
        assert_eq!(row.failure.revision, 1);
        eprintln!("V3_SCHEMA_PASS {}@{}", operation.id.as_str(), operation.revision);
    }
}

#[cfg(feature = "e2e")]
#[test]
fn central_schema_audit_covers_acquisition_seo_truth() {
    let build_id = "0123456789abcdef0123456789abcdef01234567";
    let (run, routes) = mixed_pure_native_v2_case(build_id, false);
    let manifest = mixed_pure_owner_catalog(&run, &routes);
    let required: Vec<_> = run.plan.nodes.iter().map(|node| node.operation.clone()).collect();
    let report = trusted_owner_catalog::audit_v3_owner_schemas(
        &serde_json::to_vec(&manifest).unwrap(), &required,
    ).unwrap();
    assert_eq!(report.status, trusted_owner_catalog::OwnerSchemaAuditStatusV1::StructurallyValidOnly);
    let mut owners = std::collections::BTreeSet::new();
    for row in &report.operations {
        owners.insert(row.owner.as_str());
        assert_eq!(row.build_id, build_id);
        assert!(row.route_declared && !row.inputs.is_empty() && !row.outputs.is_empty());
        assert_eq!(row.failure.revision, 1);
        assert_ne!(row.contract_hash, row.schema_hash);
    }
    assert_eq!(report.operations.len(), 3);
    assert_eq!(owners.len(), 3);

    let mut missing = manifest.clone();
    missing["entries"].as_array_mut().unwrap().pop().unwrap();
    assert!(trusted_owner_catalog::audit_v3_owner_schemas(
        &serde_json::to_vec(&missing).unwrap(), &required,
    ).unwrap_err().to_string().contains("missing structural schema"));

    let mut missing_failure = manifest.clone();
    missing_failure["entries"][0]["owner_schema"]["schema"]
        .as_object_mut()
        .unwrap()
        .remove("failure");
    let missing_failure_error = trusted_owner_catalog::audit_v3_owner_schemas(
        &serde_json::to_vec(&missing_failure).unwrap(), &required,
    ).unwrap_err();
    assert!(format!("{missing_failure_error:#}").contains("missing field `failure`"));

    let mut wrong_revision = manifest;
    wrong_revision["entries"][0]["owner_schema"]["schema"]["inputs"]["input"]["revision"] =
        serde_json::json!(2);
    let wrong_revision_error = trusted_owner_catalog::audit_v3_owner_schemas(
        &serde_json::to_vec(&wrong_revision).unwrap(), &required,
    ).unwrap_err();
    assert!(format!("{wrong_revision_error:#}").contains("port"));
}

#[cfg(feature = "e2e")]
#[tokio::test]
#[serial]
async fn mixed_pure_native_v2_three_distinct_owners_and_incompatible_produced_rejection() {
    use acquisition::source_relevance::PageUtilityClassifierOutput;
    use operation_protocol::{
        operation_dag_parent_workflow_id_v2, ArtifactBinding, OperationDagReceiptV1,
        OPERATION_DAG_PARENT_QUEUE_V2, OPERATION_DAG_PARENT_TYPE_V2,
    };
    use seo_steps::owner_pure_operations::ProceduralRulesOutputV1;
    use truth_domain::operations::CompletenessOutputV1;

    central_schema_audit_covers_all_declared_acquisition_seo_truth_operations();
    let build_id = env::var("GITHUB_SHA").expect("source-pinned native owner builds");
    assert_eq!(build_id.len(), 40);
    let cases = [
        mixed_pure_native_v2_case(&build_id, false),
        mixed_pure_native_v2_case(&build_id, true),
    ];
    let (first_run, first_routes) = &cases[0];
    let manifest = mixed_pure_owner_catalog(first_run, first_routes);
    let required: Vec<_> = first_run.plan.nodes.iter().map(|node| node.operation.clone()).collect();
    let report = trusted_owner_catalog::audit_v3_owner_schemas(
        &serde_json::to_vec(&manifest).unwrap(), &required,
    ).expect("common schema audit of all three owners before installation");
    assert_eq!(report.operations.len(), required.len());
    let catalog = SiteArchitectV2CiRootCatalog::new();
    catalog.install(&manifest);

    // A syntactically plausible connection must fail *before* any owner:
    // SEO procedural output is NOT the Truth completeness input DTO.
    let mut incompatible = first_run.plan.clone();
    let truth = incompatible.nodes.iter_mut()
        .find(|node| node.instance.as_str() == "truth").unwrap();
    truth.inputs.insert("input".into(), ArtifactBinding::Produced {
        producer: "seo".into(),
        port: "output".into(),
        artifact: "seo_result".into(),
    });
    let incompatible = incompatible.seal(first_routes.catalog()).unwrap();
    assert!(
        matches!(
            incompatible.validate(first_routes.catalog()),
            Err(operation_protocol::PlanError::ArtifactSchemaMismatch { .. })
        ),
        "mismatched output/input DTO schemas must be rejected before Start"
    );

    let temporal = TemporalHarness::start().await.expect("real disposable native Temporal server");
    let _parent = ChildGuard(Some(Command::new(binary("INTEGRATION_EFFECT_DAG_WORKER_BIN"))
        .env("ALLOW_OPERATION_DAG_V2_WITH_OWNER_VALIDATION", "true")
        .env("TEMPORAL_ORCHESTRATOR_TASK_QUEUE", OPERATION_DAG_PARENT_QUEUE_V2)
        .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH", &catalog.0)
        .env("WORKER_BUILD_ID", &build_id)
        .env("TEMPORAL_URL", &temporal.temporal_url)
        .env("TEMPORAL_NAMESPACE", &temporal.namespace)
        .env_remove("DATABASE_URL")
        .spawn().expect("generic provider-free V2 coordinator")));
    let owner_binaries = [
        ("INTEGRATION_ACQUISITION_PURE_OWNER_BIN", "ALEGRIA_ENABLE_ACQUISITION_PURE_OWNER_V1"),
        ("INTEGRATION_SEO_STEPS_PURE_OWNER_BIN", "ALEGRIA_ENABLE_SEO_STEPS_PURE_OWNER_V1"),
        ("INTEGRATION_TRUTH_PURE_OWNER_BIN", "ALEGRIA_ENABLE_TRUTH_PURE_OWNER_V1"),
    ];
    let mut _owners = Vec::new();
    for (binary_env, enable_env) in owner_binaries {
        _owners.push(ChildGuard(Some(Command::new(binary(binary_env))
            .env(enable_env, "true")
            .env("WORKER_BUILD_ID", &build_id)
            .env("TEMPORAL_URL", &temporal.temporal_url)
            .env("TEMPORAL_NAMESPACE", &temporal.namespace)
            .env_remove("DATABASE_URL")
            .spawn().expect("independent native pure owner worker"))));
    }
    let client = connect_client(
        &temporal.temporal_url,
        format!("ci-mixed-pure-v2-{}", Uuid::new_v4()),
        &temporal.namespace,
    ).await.unwrap();
    let mut previous_outputs: Option<[Vec<u8>; 3]> = None;
    for (run, routes) in &cases {
        routes.validate_run_routes(run).unwrap();
        let parent_id = operation_dag_parent_workflow_id_v2(&run.plan.scope.run_id);
        let parent = client.start_workflow(
            UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
            RawValue::from_value(run, &PayloadConverter::serde_json()),
            WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2, parent_id).build(),
        ).await.expect("three independently installed owners share one Temporal DAG");
        let completed = timeout(Duration::from_secs(90),
            parent.get_result(WorkflowGetResultOptions::default())).await
            .expect("three-owner V2 DAG result timed out")
            .expect("one native pure child failed");
        let receipt: OperationDagReceiptV1 = completed.to_value(&PayloadConverter::serde_json());
        assert_eq!(receipt.order.len(), 3);
        assert_eq!(receipt.owner_results.len(), 3);
        assert_eq!(receipt.produced_evidence.len(), 3);
        assert_eq!(receipt.artifacts.len(), 6);
        let classified: PageUtilityClassifierOutput = serde_json::from_slice(
            &receipt.artifacts[&"acquisition_result".into()].payload).unwrap();
        assert!(!classified.allow_structural_extraction);
        let seo: ProceduralRulesOutputV1 = serde_json::from_slice(
            &receipt.artifacts[&"seo_result".into()].payload).unwrap();
        assert_eq!(seo.rules.len(), 1);
        let truth: CompletenessOutputV1 = serde_json::from_slice(
            &receipt.artifacts[&"truth_result".into()].payload).unwrap();
        assert!(truth.needs_hitl);
        let outputs = [
            receipt.artifacts[&"acquisition_result".into()].payload.clone(),
            receipt.artifacts[&"seo_result".into()].payload.clone(),
            receipt.artifacts[&"truth_result".into()].payload.clone(),
        ];
        if let Some(previous) = &previous_outputs {
            assert_eq!(&outputs, previous,
                "the same three typed pure decisions must be order-independent");
        }
        previous_outputs = Some(outputs);
        let history = parent.fetch_history(WorkflowFetchHistoryOptions::builder().build())
            .into_events().await.expect("real three-owner parent History");
        let mut validations = Vec::new();
        let mut operations = Vec::new();
        for event in &history {
            if let Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(a)) =
                &event.attributes {
                if a.workflow_id.starts_with("alegria-owner-validate-v1-") {
                    validations.push(event.event_id);
                } else if a.workflow_id.starts_with("alegria-owner-operation-v2-") {
                    operations.push(event.event_id);
                }
            }
        }
        assert_eq!(validations.len(), 3, "exactly one ValidateOnly per pure owner");
        assert_eq!(operations.len(), 3, "exactly one execution Child per pure owner");
        assert!(validations.iter().max() < operations.iter().min(),
            "all owner-local validation must precede any executable owner Child");
    }
    verify_native_mcp_http(&temporal, &client, &catalog, first_run).await;

}


// Signed transport fixture against the actual orchestrator executable and
// the SAME disposable server, protected catalog and three native pollers.
#[cfg(feature = "e2e")]
async fn verify_native_mcp_http(
    temporal: &TemporalHarness,
    client: &Client,
    catalog: &SiteArchitectV2CiRootCatalog,
    sample: &operation_protocol::OperationDagRunV6,
) {
    use operation_protocol::{
        operation_dag_parent_workflow_id_v2,
        signed_native_mcp_v1::{NativeMcpAction, SignedNativeMcpCommandV1},
        OperationDagReceiptV1,
    };
    use serde_json::{json, Value};
    use std::{io::BufRead, process::Stdio};
    use hmac::{Hmac, KeyInit, Mac};
    use sha2::{Digest, Sha256};

    const KEY: [u8;32] = [0xab;32];
    const ISSUER: &str = "https://ci-native-issuer.example.test";
    const RESOURCE: &str = "https://ci-native-mcp.example.test/mcp";
    const SUBJECT: &str = "ci_native_subject";
    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }
    fn proof(action: NativeMcpAction, id: &str, payload: &Value) -> SignedNativeMcpCommandV1 {
        let issued = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .unwrap().as_secs() as i64;
        let payload_json = payload.to_string();
        let payload_sha256_hex = hex(&Sha256::digest(payload_json.as_bytes()));
        let nonce = Uuid::new_v4().to_string();
        // Independent signer mirrors the Worker wire contract.
        let message = format!(
            "site-architect-native-mcp-v1\n{id}\n{ISSUER}\n{RESOURCE}\n{SUBJECT}\n{}\n{issued}\n{}\n{nonce}\n{payload_sha256_hex}\n",
            action.as_str(), issued + 30,
        );
        let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(&KEY).unwrap();
        mac.update(message.as_bytes());
        SignedNativeMcpCommandV1 {
            schema_revision: 1, request_id: id.to_owned(), issuer: ISSUER.into(),
            resource: RESOURCE.into(), subject: SUBJECT.into(), action,
            issued_at_unix_seconds: issued, expires_at_unix_seconds: issued + 30,
            nonce, payload_json, payload_sha256_hex,
            signature_hex: hex(&mac.finalize().into_bytes()),
        }
    }

    // Native loopback HTTP/1 fixture only. No external provider SDK enters
    // this integration crate. The server closes each request connection.
    async fn post(address: std::net::SocketAddr, body: Vec<u8>) -> (u16, Value) {
        tokio::task::spawn_blocking(move || {
            use std::io::{Read, Write};
            let mut socket = std::net::TcpStream::connect_timeout(
                &address, Duration::from_secs(5)).unwrap();
            socket.set_read_timeout(Some(Duration::from_secs(50))).unwrap();
            socket.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
            write!(socket, "POST /v1/site-architect/command HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
            socket.write_all(&body).unwrap();
            let mut response = Vec::new();
            socket.take(2 * 1024 * 1024).read_to_end(&mut response).unwrap();
            let end = response.windows(4).position(|w| w == b"\r\n\r\n")
                .expect("HTTP response header");
            let headers = std::str::from_utf8(&response[..end]).unwrap();
            let status = headers.lines().next().unwrap().split_whitespace()
                .nth(1).unwrap().parse::<u16>().unwrap();
            let bytes = &response[end+4..];
            let length = headers.lines().filter_map(|line| line.split_once(':'))
                .find(|(name,_)| name.eq_ignore_ascii_case("content-length"))
                .map(|(_,value)| value.trim().parse::<usize>().unwrap())
                .expect("bounded native JSON response has exact Content-Length");
            assert_eq!(bytes.len(), length);
            (status, serde_json::from_slice(bytes).unwrap())
        }).await.unwrap()
    }
    async fn call(address: std::net::SocketAddr, action: NativeMcpAction,
                  id: &str, payload: Value) -> Value {
        let (status, wire) = post(address, serde_json::to_vec(&proof(action,id,&payload)).unwrap()).await;
        assert_eq!(status, 200);
        assert_eq!(wire["schema_revision"], 1);
        assert_eq!(wire["action"], action.as_str());
        assert_eq!(wire["request_id"], id);
        wire
    }

    struct KeyGuard(PathBuf);
    impl Drop for KeyGuard {
        fn drop(&mut self) { let _ = fs::remove_file(&self.0); }
    }

    let key = KeyGuard(secret("ci-native-mcp", &hex(&KEY)));
    let mut child = Command::new(binary("INTEGRATION_EFFECT_DAG_WORKER_BIN"))
        .arg("--serve-native-mcp")
        .env("ALEGRIA_ENABLE_SITE_ARCHITECT_NATIVE_MCP", "true")
        .env("ALEGRIA_ENABLE_SITE_ARCHITECT_DIRECT_PURE", "true")
        .env("SITE_ARCHITECT_DIRECT_PURE_TENANT_ID", &sample.plan.scope.tenant_id)
        .env("SITE_ARCHITECT_NATIVE_MCP_SIGNING_KEY_FILE", &key.0)
        .env("SITE_ARCHITECT_NATIVE_MCP_ISSUER", ISSUER)
        .env("SITE_ARCHITECT_NATIVE_MCP_RESOURCE", RESOURCE)
        .env("SITE_ARCHITECT_NATIVE_MCP_SUBJECT", SUBJECT)
        .env("SITE_ARCHITECT_NATIVE_MCP_BIND", "127.0.0.1:0")
        .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH", &catalog.0)
        .env("TEMPORAL_URL", &temporal.temporal_url)
        .env("TEMPORAL_NAMESPACE", &temporal.namespace)
        .env_remove("DATABASE_URL")
        .stdout(Stdio::piped())
        .spawn().expect("native HTTP operator");
    let stdout = child.stdout.take().unwrap();
    let _guard = ChildGuard(Some(child));
    let line = timeout(Duration::from_secs(10), tokio::task::spawn_blocking(move || {
        let mut line = String::new();
        std::io::BufReader::new(stdout).read_line(&mut line).unwrap();
        line
    })).await.expect("native listener readiness deadline").unwrap();
    let address: std::net::SocketAddr = line.trim_end().strip_prefix("NATIVE_MCP_LISTENING=")
        .expect("actual bound native listener").parse().unwrap();
    assert!(address.ip().is_loopback());

    let fresh = || Uuid::new_v4().to_string();
    use NativeMcpAction::*;

    assert_eq!(post(address, b"{}".to_vec()).await.0, 401);
    let mut forged = proof(ListOperations, &fresh(), &json!({}));
    forged.action = Diagnostics;
    assert_eq!(post(address, serde_json::to_vec(&forged).unwrap()).await.0, 401);

    let listed = call(address,ListOperations,&fresh(),json!({})).await;
    assert_eq!(listed["status"],"available");
    assert_eq!(listed["result"]["operations"].as_array().unwrap().len(),sample.plan.nodes.len());
    let acquisition = sample.plan.nodes.iter().find(|node| node.instance.as_str()=="acquisition").unwrap();
    let operation = &acquisition.operation;
    let input: Value = serde_json::from_slice(&sample.admitted[&"acquisition_source".into()].payload).unwrap();
    let declared = call(address,GetOperation,&fresh(),json!({"operation":operation})).await;
    assert_eq!(declared["status"],"available");
    assert_eq!(declared["result"]["operation"]["contract"]["reference"],json!(operation));
    let schema = &declared["result"]["owner_schema"];
    assert_eq!(schema["inputs"]["input"]["format"],"json_schema2020_12");
    assert_eq!(schema["fingerprint"],declared["result"]["operation"]["owner_schema_hash"]);
    assert!(schema["inputs"]["input"]["json_schema"].is_object());
    assert_eq!(schema["failure"]["json_schema"],false);

    let steps: Vec<Value> = sample.plan.nodes.iter().map(|node| {
        let artifact_id = format!("{}_source",node.instance.as_str());
        let value:Value = serde_json::from_slice(&sample.admitted[&artifact_id.as_str().into()].payload).unwrap();
        json!({"id":node.instance,"operation":node.operation,
            "inputs":{"input":{"kind":"literal","value":value}}})
    }).collect();
    let validation_id = fresh();
    let validation = call(address,Validate,&validation_id,json!({"steps":steps})).await;
    assert_eq!(validation["status"],"structurally_valid");
    assert_eq!(validation["result"]["owner_validation"],"not_performed");
    assert_eq!(validation["result"]["execution_started"],false);
    assert_eq!(validation["result"]["domain_outcome"],"not_evaluated");
    assert_eq!(call(address,GetRun,&validation_id,json!({})).await["status"],"unavailable");

    let owner_validation_id = fresh();
    let accepted = call(address,Validate,&owner_validation_id,
        json!({"steps":steps,"mode":"owners"})).await;
    assert_eq!(accepted["status"],"accepted","{accepted}");
    assert_eq!(accepted["result"]["run_kind"],"owner_validation");
    let handle = client.get_workflow_handle::<UntypedWorkflow>(
        operation_dag_parent_workflow_id_v2(&owner_validation_id));
    let completed = timeout(Duration::from_secs(90),
        handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
    let report: operation_protocol::OwnerValidationReportV1 =
        completed.to_value(&PayloadConverter::serde_json());
    let owner_validation = call(address,GetRun,&owner_validation_id,json!({})).await;
    assert_eq!(owner_validation["status"],"observed","{owner_validation}");
    assert_eq!(owner_validation["result"]["status"],"completed_owner_validation_observed");
    assert_eq!(owner_validation["result"]["run_kind"],"owner_validation");
    assert_eq!(owner_validation["result"]["validation_children_started"],3);
    assert_eq!(owner_validation["result"]["execution_children_initiated"],0);
    assert_eq!(owner_validation["result"]["execution_children_started"],0);
    assert!(owner_validation["result"]["receipt"].is_null());
    assert_eq!(owner_validation["result"]["owner_validation_report"],serde_json::to_value(&report).unwrap());
    assert_eq!(report.steps.len(),3);
    assert!(report.steps.values().all(|step|step.deferred_input_ports.is_empty()));
    let rejected_validation_id = fresh();
    let bad_steps = json!([{"id":"invalid","operation":operation,
        "inputs":{"input":{"kind":"literal","value":{}}}}]);
    assert_eq!(call(address,Validate,&rejected_validation_id,
        json!({"steps":bad_steps,"mode":"owners"})).await["status"],"accepted");
    let handle = client.get_workflow_handle::<UntypedWorkflow>(
        operation_dag_parent_workflow_id_v2(&rejected_validation_id));
    assert!(timeout(Duration::from_secs(90),handle.get_result(WorkflowGetResultOptions::default()))
        .await.unwrap().is_err());
    let rejected = call(address,GetRun,&rejected_validation_id,json!({})).await;
    assert_eq!(rejected["result"]["run_kind"],"owner_validation");
    assert_eq!(rejected["result"]["status"],"temporal_failed");
    assert_eq!(rejected["result"]["execution_children_initiated"],0);
    assert!(rejected["result"]["owner_validation_report"].is_null());

    let single_id = fresh();
    let request = json!({"operation":operation,"input":input});
    let start = call(address,Execute,&single_id,request.clone()).await;
    assert_eq!(start["status"],"accepted","{start}");
    let workflow_id = operation_dag_parent_workflow_id_v2(&single_id);
    assert_eq!(start["result"]["parent_workflow_id"],workflow_id);
    let single_handle = client.get_workflow_handle::<UntypedWorkflow>(workflow_id);
    let result = timeout(Duration::from_secs(90),
        single_handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
    let receipt: OperationDagReceiptV1 = result.to_value(&PayloadConverter::serde_json());
    let observed = call(address,GetRun,&single_id,json!({})).await;
    assert_eq!(observed["status"],"observed","{observed}");
    assert_eq!(observed["result"]["status"],"completed_history_observed_owner_unverified");
    assert_eq!(observed["result"]["validation_children_started"],1);
    assert_eq!(observed["result"]["execution_children_started"],1);
    assert_eq!(observed["result"]["receipt"],serde_json::to_value(&receipt).unwrap());
    assert_eq!(observed["result"]["owner_receipt_independently_verified"],false);
    assert_eq!(observed["result"]["parent_workflow_run_id"],start["result"]["parent_workflow_run_id"]);

    // Duplicate Start must not create another run. Reconcile only original
    // History, even when the second transport attempt cannot confirm Start.
    let duplicate = call(address,Execute,&single_id,request.clone()).await;
    assert_eq!(duplicate["status"],"start_outcome_unknown","{duplicate}");
    let recovered = call(address,GetRun,&single_id,json!({})).await;
    assert_eq!(recovered["result"]["parent_workflow_run_id"],observed["result"]["parent_workflow_run_id"]);
    assert_eq!(recovered["result"]["receipt"],observed["result"]["receipt"]);

    let second_id = fresh();
    assert_eq!(call(address,Execute,&second_id,request).await["status"],"accepted");
    let second = client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&second_id));
    timeout(Duration::from_secs(90),second.get_result(WorkflowGetResultOptions::default()))
        .await.unwrap().unwrap();
    let compared = call(address,CompareRuns,&fresh(),
        json!({"first_request_id":single_id,"second_request_id":second_id})).await;
    assert_eq!(compared["status"],"available","{compared}");
    assert_eq!(compared["result"]["same_observed_output_bytes_and_schemas"],true);
    assert_eq!(compared["result"]["owner_receipt_independently_verified"],false);

    let bad_id = fresh();
    assert_eq!(call(address,Execute,&bad_id,json!({"operation":operation,"input":{}})).await["status"],"accepted");
    let bad = client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&bad_id));
    assert!(timeout(Duration::from_secs(90),bad.get_result(WorkflowGetResultOptions::default()))
        .await.unwrap().is_err());
    let rejected = call(address,GetRun,&bad_id,json!({})).await;
    assert_eq!(rejected["result"]["status"],"temporal_failed","{rejected}");
    assert_eq!(rejected["result"]["validation_children_started"],1);
    assert_eq!(rejected["result"]["execution_children_initiated"],0);
    assert_eq!(rejected["result"]["execution_children_started"],0);

    let dag_id = fresh();
    assert_eq!(call(address,ExecuteDag,&dag_id,json!({"steps":steps})).await["status"],"accepted");
    let dag = client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&dag_id));
    let completed = timeout(Duration::from_secs(90),dag.get_result(WorkflowGetResultOptions::default()))
        .await.unwrap().unwrap();
    let receipt: OperationDagReceiptV1 = completed.to_value(&PayloadConverter::serde_json());
    let observed = call(address,GetRun,&dag_id,json!({})).await;
    assert_eq!(observed["result"]["validation_children_started"],3);
    assert_eq!(observed["result"]["execution_children_started"],3);
    assert_eq!(observed["result"]["receipt"],serde_json::to_value(&receipt).unwrap());
    assert_eq!(receipt.owner_results.len(),3);
    let cancel = call(address,CancelRun,&dag_id,json!({})).await;
    assert_eq!(cancel["status"],"invalid","completed run must not be canceled: {cancel}");
    let diagnostics = call(address,Diagnostics,&fresh(),json!({})).await;
    assert_eq!(diagnostics["result"]["catalog"],"verified");
    assert_eq!(diagnostics["result"]["temporal_namespace_read"],"verified");
    assert_eq!(diagnostics["result"]["owner_runtime"],"not_assessed");
    eprintln!("CI_NATIVE_MCP_HTTP_TEMPORAL=PASS signed_transport structural_validation owner_validation_only owner_validation_refusal single_start duplicate_readback owner_refusal compare three_owner_dag terminal_cancel_refusal diagnostics");

    // The existing no-policy listener must reject schedule creation. Switch
    // only the native command binary, retaining the very same real Temporal
    // server, root-owned catalog and three independently running owners.
    let schedule_id = fresh();
    let now = || std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let initial_timing = json!({"kind":"once","at_utc_seconds":now()+3600});
    assert_eq!(call(address,ExecuteDag,&schedule_id,
        json!({"steps":steps,"schedule":initial_timing})).await["status"],"not_ready");
    drop(_guard);

    // Pure DAG fixture: use a real disposable database with a restricted
    // login that has no business Start grants. No paid/effect authorization
    // is claimed by this test. The existing policy fixture covers SQL grants.
    let pg = PostgresHarness::start().await.expect("disposable schedule policy database");
    sqlx::query("CREATE ROLE ci_schedule_reader LOGIN NOINHERIT NOSUPERUSER NOBYPASSRLS NOCREATEROLE NOCREATEDB NOREPLICATION PASSWORD 'ci_schedule_fixture'")
        .execute(&pg.pool).await.unwrap();
    let prefix = "postgres://postgres:postgres_password@";
    assert!(pg.database_url.starts_with(prefix));
    let dsn = pg.database_url.replacen(prefix,
        "postgres://ci_schedule_reader:ci_schedule_fixture@",1);
    let policy_file = KeyGuard(secret("ci-schedule-policy", &dsn));
    let mut child = Command::new(binary("INTEGRATION_NATIVE_POLICY_BIN"))
        .arg("--serve-native-mcp")
        .env("ALEGRIA_ENABLE_SITE_ARCHITECT_NATIVE_MCP", "true")
        .env("ALEGRIA_ENABLE_SITE_ARCHITECT_DIRECT_PURE", "true")
        .env("SITE_ARCHITECT_DIRECT_PURE_TENANT_ID", &sample.plan.scope.tenant_id)
        .env("SITE_ARCHITECT_NATIVE_MCP_SIGNING_KEY_FILE", &key.0)
        .env("SITE_ARCHITECT_NATIVE_MCP_ISSUER", ISSUER)
        .env("SITE_ARCHITECT_NATIVE_MCP_RESOURCE", RESOURCE)
        .env("SITE_ARCHITECT_NATIVE_MCP_SUBJECT", SUBJECT)
        .env("SITE_ARCHITECT_NATIVE_MCP_BIND", "127.0.0.1:0")
        .env("SITE_ARCHITECT_NATIVE_POLICY_DATABASE_URL_FILE", &policy_file.0)
        .env("SITE_ARCHITECT_NATIVE_POLICY_CONTEXT", "ci-schedule-pure")
        .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH", &catalog.0)
        .env("TEMPORAL_URL", &temporal.temporal_url)
        .env("TEMPORAL_NAMESPACE", &temporal.namespace)
        .env_remove("DATABASE_URL")
        .stdout(Stdio::piped())
        .spawn().expect("native schedule HTTP operator");
    let stdout = child.stdout.take().unwrap();
    let mut _schedule_guard = ChildGuard(Some(child));
    let line = timeout(Duration::from_secs(10),tokio::task::spawn_blocking(move || {
        let mut line = String::new();
        std::io::BufReader::new(stdout).read_line(&mut line).unwrap();
        line
    })).await.expect("schedule listener readiness deadline").unwrap();
    let address: std::net::SocketAddr = line.trim_end().strip_prefix("NATIVE_MCP_LISTENING=")
        .expect("actual bound schedule listener").parse().unwrap();
    assert!(address.ip().is_loopback());

    let created = call(address,ExecuteDag,&schedule_id,
        json!({"steps":steps,"schedule":initial_timing})).await;
    assert_eq!(created["status"],"accepted","{created}");
    assert_eq!(created["result"]["timing"],initial_timing);
    assert_eq!(created["result"]["action_count"],0);
    assert_eq!(created["result"]["paused"],false);
    assert_eq!(created["result"]["overlap_policy_verified"],true);
    assert_eq!(created["result"]["step_count"],steps.len());
    let saved_steps=created["result"]["steps"].as_array().unwrap();
    assert_eq!(saved_steps.len(),steps.len());
    for (saved,original) in saved_steps.iter().zip(&steps) {
        assert_eq!(saved["id"],original["id"]);
        assert_eq!(saved["operation"],original["operation"]);
        assert_eq!(saved["inputs"],json!([{"port":"input","source":{"kind":"literal"}}]));
        assert_eq!(saved["after"],json!([]));
    }
    let recipe_hash=created["result"]["recipe_content_hash"].as_str().unwrap();
    assert_eq!(recipe_hash.len(),64);
    let installed_id = created["result"]["schedule_id"].as_str().unwrap();
    let server = client.get_schedule_handle(installed_id.to_owned());
    let described = server.describe(Default::default()).await.unwrap();
    assert!(!described.paused());
    assert_eq!(described.action_count(),0);

    // A caller cannot retime an active schedule or combine resume with a
    // new recipe. Pause first and retain the same canonical schedule ID.
    let first_at = now()+8;
    let last_at = first_at+2;
    let timing = json!({"kind":"interval","first_at_utc_seconds":first_at,
        "every_seconds":1,"last_at_utc_seconds":last_at});
    let update = json!({"target":"schedule","control":"update","schedule":timing});
    assert_ne!(call(address,ExecuteDag,&schedule_id,update.clone()).await["status"],"accepted");
    assert_eq!(call(address,ExecuteDag,&schedule_id,
        json!({"target":"schedule","control":"resume","steps":steps})).await["status"],"invalid");
    let paused = call(address,CancelRun,&schedule_id,json!({"target":"schedule"})).await;
    assert_eq!(paused["status"],"cancel_requested","{paused}");
    assert_eq!(paused["result"]["paused"],true);
    let updated = call(address,ExecuteDag,&schedule_id,update).await;
    assert_eq!(updated["status"],"accepted","{updated}");
    assert_eq!(updated["result"]["schedule_id"],installed_id);
    assert_eq!(updated["result"]["timing"],timing);
    assert_eq!(updated["result"]["paused"],true);
    assert_eq!(updated["result"]["steps"],created["result"]["steps"]);
    assert_eq!(updated["result"]["recipe_content_hash"],recipe_hash);
    assert_eq!(updated["result"]["overlap_policy_verified"],true);
    let resumed = call(address,ExecuteDag,&schedule_id,
        json!({"target":"schedule","control":"resume"})).await;
    assert_eq!(resumed["status"],"accepted","{resumed}");
    assert_eq!(resumed["result"]["paused"],false);

    // Stop the only native command/launcher worker before the caller-selected
    // interval begins. Temporal itself must retain the schedule, start exactly
    // one launcher, and Skip the next two overlapping instants while that
    // launcher is still queued. No application timer or artificial workflow
    // delay is involved.
    {
        let worker = _schedule_guard.0.as_mut().expect("schedule worker installed");
        worker.kill().expect("stop native schedule worker");
        assert!(!worker.wait().expect("wait for stopped schedule worker").success());
    }
    _schedule_guard.0.take();
    let (occurrence, skipped_before_restart) = timeout(Duration::from_secs(30),async {
        loop {
            let description = server.describe(Default::default()).await.unwrap();
            if description.action_count()==1 && description.overlap_skipped()>=2 {
                let action=description.recent_actions().into_iter().next()
                    .expect("one server-started launcher occurrence");
                break (action,description.overlap_skipped());
            }
            sleep(Duration::from_millis(200)).await;
        }
    }).await.expect("Temporal did not skip overlapping occurrences during worker outage");
    assert_eq!(skipped_before_restart,2);

    // Restart the same exact-source process against the same Temporal
    // namespace, installed catalog, signing key and SQL policy. The pending
    // launcher must resume from server History, not from local memory.
    let mut restarted = Command::new(binary("INTEGRATION_NATIVE_POLICY_BIN"))
        .arg("--serve-native-mcp")
        .env("ALEGRIA_ENABLE_SITE_ARCHITECT_NATIVE_MCP", "true")
        .env("ALEGRIA_ENABLE_SITE_ARCHITECT_DIRECT_PURE", "true")
        .env("SITE_ARCHITECT_DIRECT_PURE_TENANT_ID", &sample.plan.scope.tenant_id)
        .env("SITE_ARCHITECT_NATIVE_MCP_SIGNING_KEY_FILE", &key.0)
        .env("SITE_ARCHITECT_NATIVE_MCP_ISSUER", ISSUER)
        .env("SITE_ARCHITECT_NATIVE_MCP_RESOURCE", RESOURCE)
        .env("SITE_ARCHITECT_NATIVE_MCP_SUBJECT", SUBJECT)
        .env("SITE_ARCHITECT_NATIVE_MCP_BIND", "127.0.0.1:0")
        .env("SITE_ARCHITECT_NATIVE_POLICY_DATABASE_URL_FILE", &policy_file.0)
        .env("SITE_ARCHITECT_NATIVE_POLICY_CONTEXT", "ci-schedule-pure")
        .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH", &catalog.0)
        .env("TEMPORAL_URL", &temporal.temporal_url)
        .env("TEMPORAL_NAMESPACE", &temporal.namespace)
        .env_remove("DATABASE_URL")
        .stdout(Stdio::piped())
        .spawn().expect("restart native schedule HTTP operator");
    let stdout = restarted.stdout.take().unwrap();
    _schedule_guard.0=Some(restarted);
    let line = timeout(Duration::from_secs(10),tokio::task::spawn_blocking(move || {
        let mut line = String::new();
        std::io::BufReader::new(stdout).read_line(&mut line).unwrap();
        line
    })).await.expect("restarted native listener readiness deadline").unwrap();
    let restarted_address: std::net::SocketAddr = line.trim_end()
        .strip_prefix("NATIVE_MCP_LISTENING=")
        .expect("restarted native listener").parse().unwrap();
    assert!(restarted_address.ip().is_loopback());
    let schedule_readback=call(restarted_address,GetRun,&schedule_id,json!({"target":"schedule"})).await;
    assert_eq!(schedule_readback["status"],"observed","{schedule_readback}");
    assert_eq!(schedule_readback["result"]["action_count"],1);
    assert_eq!(schedule_readback["result"]["overlap_skipped"],2);
    assert_eq!(schedule_readback["result"]["paused"],false);
    assert_eq!(schedule_readback["result"]["steps"],created["result"]["steps"]);
    assert_eq!(schedule_readback["result"]["recipe_content_hash"],recipe_hash);
    assert_eq!(schedule_readback["result"]["overlap_policy_verified"],true);
    let launcher = WorkflowExecutionInfo::builder()
        .namespace(temporal.namespace.clone())
        .workflow_id(occurrence.workflow_id.clone())
        .run_id(occurrence.run_id.clone())
        .build().bind_untyped(client.clone());
    let result = timeout(Duration::from_secs(90),
        launcher.get_result(WorkflowGetResultOptions::default()))
        .await.expect("scheduled composition deadline").expect("scheduled composition failed");
    let launch_receipt: Value = result.to_value(&PayloadConverter::serde_json());
    assert_eq!(launch_receipt["schedule_request_id"],schedule_id);
    assert_eq!(launch_receipt["request_id"],occurrence.run_id);
    assert_eq!(launch_receipt["nominal_utc_seconds"],first_at);
    let observed = call(restarted_address,GetRun,&occurrence.run_id,json!({})).await;
    assert_eq!(observed["status"],"observed","{observed}");
    assert_eq!(observed["result"]["status"],"completed_history_observed_owner_unverified");
    assert_eq!(observed["result"]["execution_children_started"],3);
    assert_eq!(observed["result"]["parent_workflow_run_id"],launch_receipt["parent_workflow_run_id"]);

    let history = launcher.fetch_history(WorkflowFetchHistoryOptions::builder().build())
        .into_events().await.unwrap();
    let child_ids: Vec<_> = history.iter().filter_map(|event|match &event.attributes {
        Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(a)) =>
            a.workflow_execution.as_ref(),
        _ => None,
    }).collect();
    assert_eq!(child_ids.len(),1);
    assert_eq!(child_ids[0].workflow_id,operation_dag_parent_workflow_id_v2(&occurrence.run_id));
    assert_eq!(child_ids[0].run_id,launch_receipt["parent_workflow_run_id"].as_str().unwrap());
    assert!(history.iter().any(|event|matches!(
        event.attributes.as_ref(),Some(Attributes::ChildWorkflowExecutionCompletedEventAttributes(_)))));
    let bytes = launcher.fetch_history(WorkflowFetchHistoryOptions::builder().build())
        .to_json().await.unwrap();
    let file = KeyGuard(secret("ci-schedule-history",std::str::from_utf8(&bytes).unwrap()));
    let replay = Command::new(binary("INTEGRATION_EFFECT_DAG_WORKER_BIN"))
        .arg("--replay-scheduled-recipe-history").arg(&file.0)
        .env_remove("SITE_ARCHITECT_NATIVE_POLICY_DATABASE_URL_FILE")
        .env_remove("DATABASE_URL").env("TEMPORAL_URL","http://127.0.0.1:1")
        .output().unwrap();
    assert!(replay.status.success(),"{}",String::from_utf8_lossy(&replay.stderr));
    assert!(String::from_utf8_lossy(&replay.stdout).lines()
        .any(|line|line=="CI_TEMPORAL_ORCHESTRATOR_REPLAY=PASS"));

    // Retiming a completed once-only schedule must preserve its prior run.
    assert_eq!(call(restarted_address,CancelRun,&schedule_id,json!({"target":"schedule"})).await["status"],
        "cancel_requested");
    let changed = call(restarted_address,ExecuteDag,&schedule_id,
        json!({"target":"schedule","control":"update","schedule":{"kind":"once","at_utc_seconds":now()+3600}})).await;
    assert_eq!(changed["status"],"accepted","{changed}");
    assert_eq!(changed["result"]["action_count"],1);
    assert_eq!(changed["result"]["recent_occurrences"][0]["request_id"],occurrence.run_id);
    assert_eq!(changed["result"]["recent_occurrences"][0]["nominal_utc_seconds"],first_at);
    assert_eq!(changed["result"]["overlap_skipped"],2);
    assert_eq!(changed["result"]["paused"],true);
    assert_eq!(changed["result"]["recipe_content_hash"],recipe_hash);
    assert_eq!(changed["result"]["steps"],created["result"]["steps"]);
    eprintln!("CI_NATIVE_SCHEDULE_RECIPE_READBACK=PASS exact_steps literal_redaction unchanged_recipe_retime_restart");
    eprintln!("CI_NATIVE_SCHEDULE_TEMPORAL=PASS pure_fixture signed_create pause active_update_refusal retime resume exact_occurrence child_completion offline_replay historical_readback");
    eprintln!("CI_NATIVE_SCHEDULE_RESTART_OVERLAP=PASS temporal_persistence worker_restart one_started_two_skipped exact_policy_readback pending_launcher_resumed");
}
