// Native server proof of the semantic Produced edge using the owner-exported
// operator-installed catalog. External source bytes are explicitly unverified.
#[cfg(feature = "e2e")]
#[tokio::test]
#[serial]
async fn semantic_pure_native_v2_entity_spans_and_canonicalize_produced() {
    use operation_protocol::{
        operation_dag_parent_workflow_id_v2, owner_content_hash, AdmittedArtifactV1,
        ArtifactBinding, ContractCatalog, ExecutionPlan, ExternalArtifact, Operation,
        OperationDagReceiptV1, OperationDagRunV6, OperationNode, OwnerCommandWireV1, PlanHash,
        RunScope, OPERATION_DAG_PARENT_QUEUE_V2, OPERATION_DAG_PARENT_TYPE_V2,
        OPERATION_DAG_RUN_SCHEMA_REVISION_V6, PLAN_SCHEMA_REVISION,
    };
    use seo_domain::extraction::{
        entity_spans,
        operations::{CanonicalizeMentions, EntitySpans, PureExtractionOperation},
    };
    use std::collections::{BTreeMap, BTreeSet};

    let build_id = env::var("GITHUB_SHA").expect("exact-source owner build ID");
    assert_eq!(build_id.len(), 40);
    let owner_bin = binary("INTEGRATION_SEMANTIC_PURE_OWNER_BIN");
    let acquisition_bin = binary("INTEGRATION_ACQUISITION_PURE_OWNER_BIN");
    let mut document = serde_json::json!({"schema_revision": 3, "entries": []});
    let owner_exports = [
        (&owner_bin, None),
        (&acquisition_bin, None),
        (&owner_bin, Some("seo_signals")),
        (&owner_bin, Some("commercial_signals")),
    ];
    for (bin, kind) in owner_exports {
        let mut command = Command::new(bin);
        command
            .arg("--export-trusted-catalog-v3")
            .env("WORKER_BUILD_ID", &build_id)
            .env_remove("ALEGRIA_SEMANTIC_PURE_WORKER_KIND");
        if let Some(kind) = kind {
            command.env("ALEGRIA_SEMANTIC_PURE_WORKER_KIND", kind);
        }
        let exported = command
            .output()
            .expect("owner catalog export");
        assert!(
            exported.status.success(),
            "{}",
            String::from_utf8_lossy(&exported.stderr)
        );
        let mut owner: serde_json::Value = serde_json::from_slice(&exported.stdout).unwrap();
        assert_eq!(owner["schema_revision"], 3);
        document["entries"]
            .as_array_mut()
            .unwrap()
            .append(owner["entries"].as_array_mut().unwrap());
    }
    let catalog = SiteArchitectV2CiRootCatalog::new();
    catalog.install(&document);
    let installed = trusted_owner_catalog::load_trusted_owner_bundle(&catalog.0).unwrap();
    let spans_contract = EntitySpans::contract();
    let canonical_contract = CanonicalizeMentions::contract();
    for contract in [&spans_contract, &canonical_contract] {
        assert_eq!(
            installed
                .routes
                .catalog()
                .contract(&contract.reference)
                .unwrap(),
            contract
        );
    }
    let prepare_ref = operation_protocol::OperationRef {
        id: "acquisition.prepare_entity_span_input".into(),
        revision: 1,
    };
    let prepare_contract = installed
        .routes
        .catalog()
        .contract(&prepare_ref)
        .unwrap()
        .clone();
    assert_eq!(
        prepare_contract.outputs[&"output".into()],
        spans_contract.inputs[&"input".into()]
    );
    let frozen =
        br#"{"section_id":"fees","raw_text":"Visa fee is 80 EUR and processing takes 10 days. Alder price: $249.99. Birch costs USD 310."}"#
            .to_vec();
    let make_run = |two: bool, acquisition: bool, reject: u8| {
        let scope = RunScope {
            tenant_id: "ci-semantic-unverified".into(),
            run_id: Uuid::new_v4().to_string(),
        };
        let source_schema = if acquisition {
            prepare_contract.inputs[&"input".into()].clone()
        } else {
            spans_contract.inputs[&"input".into()].clone()
        };
        let mut nodes = vec![OperationNode {
            instance: "extract".into(),
            operation: spans_contract.reference.clone(),
            inputs: BTreeMap::from([(
                "input".into(),
                ArtifactBinding::External {
                    artifact: "source".into(),
                },
            )]),
            outputs: BTreeMap::from([("output".into(), "mentions".into())]),
            after: BTreeSet::new(),
            permitted_effects: BTreeSet::new(),
        }];
        if acquisition {
            nodes[0].inputs.insert(
                "input".into(),
                ArtifactBinding::Produced {
                    producer: "prepare".into(),
                    port: "output".into(),
                    artifact: "span_input".into(),
                },
            );
            nodes.insert(
                0,
                OperationNode {
                    instance: "prepare".into(),
                    operation: prepare_ref.clone(),
                    inputs: BTreeMap::from([(
                        "input".into(),
                        ArtifactBinding::External {
                            artifact: "source".into(),
                        },
                    )]),
                    outputs: BTreeMap::from([("output".into(), "span_input".into())]),
                    after: BTreeSet::new(),
                    permitted_effects: BTreeSet::new(),
                },
            );
        }
        if two {
            nodes.push(OperationNode {
                instance: "canonicalize".into(),
                operation: canonical_contract.reference.clone(),
                inputs: BTreeMap::from([(
                    "input".into(),
                    ArtifactBinding::Produced {
                        producer: "extract".into(),
                        port: "output".into(),
                        artifact: "mentions".into(),
                    },
                )]),
                outputs: BTreeMap::from([("output".into(), "canonical".into())]),
                after: BTreeSet::new(),
                permitted_effects: BTreeSet::new(),
            });
        }
        let commands = nodes
            .iter()
            .map(|node| {
                let contract = installed
                    .routes
                    .catalog()
                    .contract(&node.operation)
                    .unwrap();
                (
                    node.instance.clone(),
                    OwnerCommandWireV1 {
                        operation: contract.reference.clone(),
                        owner: contract.owner.clone(),
                        contract_hash: contract.fingerprint().unwrap(),
                        command_bytes: b"{}".to_vec(),
                    },
                )
            })
            .collect();
        let plan = ExecutionPlan {
            schema_revision: PLAN_SCHEMA_REVISION,
            scope: scope.clone(),
            allowed_effects: BTreeSet::new(),
            external_artifacts: BTreeMap::from([(
                "source".into(),
                ExternalArtifact {
                    schema: source_schema.clone(),
                    scope: scope.clone(),
                    provenance: "ci-unverified-source".into(),
                },
            )]),
            pinned_contracts: Vec::new(),
            nodes,
            hash: PlanHash(String::new()),
        }
        .seal(installed.routes.catalog())
        .unwrap();
        let pinned_routes = installed
            .routes
            .trusted_snapshot_for(plan.nodes.iter().map(|n| &n.operation))
            .unwrap();
        OperationDagRunV6 {
            schema_revision: OPERATION_DAG_RUN_SCHEMA_REVISION_V6,
            plan,
            admitted: BTreeMap::from([(
                "source".into(),
                AdmittedArtifactV1 {
                    schema: source_schema,
                    scope,
                    provenance: "ci-unverified-source".into(),
                    payload: if acquisition {
                        serde_json::to_vec(&serde_json::json!({
                        "page": {"url": if reject == 1 { "https://example.org/login" } else { "https://example.org/visa" },
                            "title": if reject == 1 { "Login" } else { "Visa requirements" },
                            "raw_text": if reject == 1 { "Sign in to your account" } else { "Visa requirements and fees" }},
                        "block": {"dom_block_id": "fees", "block_role": if reject == 2 { "navigation" } else { "content_main" },
                            "text": "Visa fee is 80 EUR and processing takes 10 days. Alder price: $249.99. Birch costs USD 310."}
                    })).unwrap()
                    } else {
                        frozen.clone()
                    },
                },
            )]),
            owner_commands: commands,
            pinned_routes,
        }
    };
    use truth_domain::peer_clustering::{
        ClusterPeers, PeerClusterPolicyV1, PeerClusterReportV1, PeerClusteringInputV1,
    };
    let cluster_contract = ClusterPeers::contract();
    let cluster_run = |min_group_size| {
        let input = PeerClusteringInputV1 {
            embeddings: EmbeddingSetV1 {
                scope: KnowledgeScopeV1 {
                    tenant_id: "ci-semantic-unverified".into(),
                    site_key: "north".into(),
                    topic_key: "charging".into(),
                },
                profile: EmbeddingProfileV1 {
                    model: EmbeddingModelV1::Voyage4,
                    dimension: EmbeddingDimensionV1::D256,
                    mode: EmbeddingModeV1::Peer,
                },
                items: [("a", 1.0, 0.0), ("b", 0.96, 0.28), ("c", 0.0, 1.0)]
                    .into_iter().map(|(key, x, y)| {
                        let mut vector = vec![0.0; 256];
                        vector[0] = x;
                        vector[1] = y;
                        EmbeddedItemV1 {
                            identity: EmbeddingIdentityV1 {
                                key: key.into(),
                                text_hash: owner_content_hash(key.as_bytes()),
                                source: None,
                                context: None,
                            },
                            vector,
                        }
                    }).collect(),
            },
            policy: PeerClusterPolicyV1 { threshold_bps: 9500, min_group_size },
        };
        operation_protocol::compile_unadmitted_inline_step_v1(
            &installed.routes,
            &input.embeddings.scope.tenant_id,
            &Uuid::new_v4().to_string(),
            &cluster_contract.reference,
            &serde_json::to_vec(&input).unwrap(),
        ).unwrap().0
    };
    let runs = [
        make_run(false, false, 0),
        make_run(true, false, 0),
        make_run(true, true, 0),
        make_run(true, true, 1),
        make_run(true, true, 2),
        cluster_run(2),
        cluster_run(2),
        cluster_run(1),
    ];
    // A changed consumer revision is incompatible with the real producer's
    // output, even if a plausible Produced edge is authored.
    let mut incompatible = canonical_contract.clone();
    incompatible
        .inputs
        .get_mut(&"input".into())
        .unwrap()
        .revision += 1;
    let mut wrong_catalog = ContractCatalog::default();
    wrong_catalog
        .register_contract(spans_contract.clone())
        .unwrap();
    wrong_catalog.register_contract(incompatible).unwrap();
    let wrong_plan = runs[1].plan.clone().seal(&wrong_catalog).unwrap();
    assert!(matches!(
        wrong_plan.validate(&wrong_catalog),
        Err(operation_protocol::PlanError::ArtifactSchemaMismatch { .. })
    ));

    // Disposable SQL roles independently issue and read the business-run
    // authority. These CI fixtures do not claim a real user grant.
    let pg = PostgresHarness::start()
        .await
        .expect("disposable governance Postgres");
    mixed_v2_install_native_admissions(&pg.pool).await;
    let tenant = "ci-semantic-unverified";
    let context = format!("semantic-ci-{}", Uuid::new_v4());
    sqlx::query("INSERT INTO kb.visa_contexts(context_key,country_code,visa_family,citizenship_code) VALUES ($1,'ES','tourist','BY')")
        .bind(&context).execute(&pg.pool).await.unwrap();
    sqlx::query(
        "INSERT INTO pipeline.tenant_context_ownership(context_key,tenant_id) VALUES ($1,$2)",
    )
    .bind(&context)
    .bind(tenant)
    .execute(&pg.pool)
    .await
    .unwrap();
    let base_roles = mixed_v6_native_owner_roles(&pg, tenant).await;
    let roles = mixed_v2_native_roles(&pg, tenant, &base_roles).await;
    let locators = MixedV2PrivateLocatorFiles::new();
    let reader_dsn = locators.request("semantic-reader-dsn", &roles.read_only_url);
    let pg_bin = binary("INTEGRATION_PG_EFFECT_WORKER_BIN");
    let temporal = TemporalHarness::start()
        .await
        .expect("real Temporal server");
    let _parent = ChildGuard(Some(
        Command::new(binary("INTEGRATION_EFFECT_DAG_WORKER_BIN"))
            .env("ALLOW_OPERATION_DAG_V2_WITH_OWNER_VALIDATION", "true")
            .env(
                "TEMPORAL_ORCHESTRATOR_TASK_QUEUE",
                OPERATION_DAG_PARENT_QUEUE_V2,
            )
            .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH", &catalog.0)
            .env("WORKER_BUILD_ID", &build_id)
            .env("TEMPORAL_URL", &temporal.temporal_url)
            .env("TEMPORAL_NAMESPACE", &temporal.namespace)
            .env_remove("DATABASE_URL")
            .spawn()
            .expect("native parent"),
    ));
    let _owner = ChildGuard(Some(
        Command::new(&owner_bin)
            .env_remove("ALEGRIA_SEMANTIC_PURE_WORKER_KIND")
            .env("ALEGRIA_ENABLE_SEMANTIC_PURE_OWNER_V1", "true")
            .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH", &catalog.0)
            .env("WORKER_BUILD_ID", &build_id)
            .env("TEMPORAL_URL", &temporal.temporal_url)
            .env("TEMPORAL_NAMESPACE", &temporal.namespace)
            .env_remove("DATABASE_URL")
            .spawn()
            .expect("native semantic owner"),
    ));
    let _seo_signal_owner = ChildGuard(Some(
        Command::new(&owner_bin)
            .env("ALEGRIA_SEMANTIC_PURE_WORKER_KIND", "seo_signals")
            .env("ALEGRIA_ENABLE_SEO_SIGNAL_PURE_OWNER_V1", "true")
            .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH", &catalog.0)
            .env("WORKER_BUILD_ID", &build_id)
            .env("TEMPORAL_URL", &temporal.temporal_url)
            .env("TEMPORAL_NAMESPACE", &temporal.namespace)
            .env_remove("DATABASE_URL")
            .spawn()
            .expect("native SEO signal owner"),
    ));
    let _commercial_signal_owner = ChildGuard(Some(
        Command::new(&owner_bin)
            .env("ALEGRIA_SEMANTIC_PURE_WORKER_KIND", "commercial_signals")
            .env("ALEGRIA_ENABLE_COMMERCIAL_SIGNAL_PURE_OWNER_V1", "true")
            .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH", &catalog.0)
            .env("WORKER_BUILD_ID", &build_id)
            .env("TEMPORAL_URL", &temporal.temporal_url)
            .env("TEMPORAL_NAMESPACE", &temporal.namespace)
            .env_remove("DATABASE_URL")
            .spawn()
            .expect("native commercial signal owner"),
    ));
    let _acquisition_owner = ChildGuard(Some(
        Command::new(&acquisition_bin)
            .env("ALEGRIA_ENABLE_ACQUISITION_PURE_OWNER_V1", "true")
            .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH", &catalog.0)
            .env("WORKER_BUILD_ID", &build_id)
            .env("TEMPORAL_URL", &temporal.temporal_url)
            .env("TEMPORAL_NAMESPACE", &temporal.namespace)
            .env_remove("DATABASE_URL")
            .spawn()
            .expect("native acquisition owner"),
    ));
    let client = connect_client(
        &temporal.temporal_url,
        format!("ci-semantic-{}", Uuid::new_v4()),
        &temporal.namespace,
    )
    .await
    .unwrap();
    let mut prior_mentions = None;
    let mut prior_cluster = None;
    for (index, run) in runs.iter().enumerate() {
        installed.routes.validate_run_routes(run).unwrap();
        let parent = client
            .start_workflow(
                UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
                RawValue::from_value(run, &PayloadConverter::serde_json()),
                WorkflowStartOptions::new(
                    OPERATION_DAG_PARENT_QUEUE_V2,
                    operation_dag_parent_workflow_id_v2(&run.plan.scope.run_id),
                )
                .build(),
            )
            .await
            .expect("start semantic native parent");
        let parent_id = operation_dag_parent_workflow_id_v2(&run.plan.scope.run_id);
        let parent_run = parent
            .info()
            .run_id
            .clone()
            .expect("server-issued parent Run ID");
        mixed_v2_authorize_business_root(&roles, run, &context, &parent_id).await;
        let issuer_catalog = mixed_v6_governance_issuer_catalog(run, &installed.routes);
        let request = locators.request(
            "semantic-governance",
            &serde_json::json!({
                "canonical_run_id": run.plan.scope.run_id, "context_key": context,
                "parent_workflow_id": parent_id, "parent_workflow_run_id": parent_run,
                "expires_in_seconds": 600,
            })
            .to_string(),
        );
        let admitted = Command::new(&pg_bin)
            .arg("--operator-admit-dag-run-v2")
            .arg(&request)
            .env(
                "ALEGRIA_ENABLE_OPERATION_DAG_GOVERNANCE_OPERATOR_V2",
                "true",
            )
            .env(
                "OPERATION_DAG_GOVERNANCE_V2_OPERATOR_DATABASE_URL",
                &roles.governance_issuer_url,
            )
            .env("OPERATION_DAG_GOVERNANCE_TENANT_ID", tenant)
            .env(
                "OPERATION_DAG_GOVERNANCE_TEMPORAL_URL",
                &temporal.temporal_url,
            )
            .env(
                "OPERATION_DAG_GOVERNANCE_TEMPORAL_NAMESPACE",
                &temporal.namespace,
            )
            .env(
                "OPERATION_DAG_GOVERNANCE_TRUSTED_CATALOG_FILE",
                &issuer_catalog,
            )
            .env_remove("DATABASE_URL")
            .output()
            .unwrap();
        assert!(
            admitted.status.success(),
            "governance: stdout={} stderr={}",
            String::from_utf8_lossy(&admitted.stdout),
            String::from_utf8_lossy(&admitted.stderr)
        );
        let completed = timeout(
            Duration::from_secs(90),
            parent.get_result(WorkflowGetResultOptions::default()),
        )
        .await
        .expect("semantic native DAG timed out");
        if index >= 5 {
            let history = parent.fetch_history(WorkflowFetchHistoryOptions::builder().build())
                .into_events().await.unwrap();
            let children: Vec<_> = history.iter().filter_map(|event| match &event.attributes {
                Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(a)) =>
                    Some(a.workflow_id.clone()),
                _ => None,
            }).collect();
            assert!(children.iter().any(|id| id.starts_with("alegria-owner-validate-v1-")));
            for child_id in &children {
                let child_history = client.get_workflow_handle::<UntypedWorkflow>(child_id.clone())
                    .fetch_history(WorkflowFetchHistoryOptions::builder().build()).to_json().await.unwrap();
                let file = secret("peer-cluster-history", std::str::from_utf8(&child_history).unwrap());
                let replay = Command::new(&owner_bin).arg("--replay-history").arg(&file)
                    .env("WORKER_BUILD_ID", &build_id)
                    .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH", &catalog.0)
                    .env_remove("DATABASE_URL").output().unwrap();
                fs::remove_file(file).unwrap();
                assert!(replay.status.success(), "peer clustering replay {}", String::from_utf8_lossy(&replay.stderr));
            }
            if index == 7 {
                assert!(completed.is_err());
                assert_eq!(children.len(), 1);
                gate_a_invalid_input_refused(&cluster_contract.reference, &history);
            } else {
                assert_eq!(children.len(), 2);
                let result: OperationDagReceiptV1 = completed.unwrap().to_value(&PayloadConverter::serde_json());
                let report: PeerClusterReportV1 = serde_json::from_slice(
                    &result.artifacts[&"result".into()].payload,
                ).unwrap();
                assert_eq!(report.groups[0].members, ["a", "b"]);
                assert_eq!(report.ungrouped, ["c"]);
                if let Some(previous) = &prior_cluster {
                    assert_eq!(&report, previous);
                    let fresh_client = connect_client(&temporal.temporal_url,
                        format!("ci-semantic-read-{}", Uuid::new_v4()), &temporal.namespace).await.unwrap();
                    let fresh: OperationDagReceiptV1 = fresh_client.get_workflow_handle::<UntypedWorkflow>(parent_id.clone())
                        .get_result(WorkflowGetResultOptions::default()).await.unwrap()
                        .to_value(&PayloadConverter::serde_json());
                    assert_eq!(fresh.artifacts[&"result".into()].payload, result.artifacts[&"result".into()].payload);
                }
                assert_eq!(result.owner_results.len(), 1);
                let proof = &result.produced_evidence[&"result".into()];
                assert!(children.contains(&proof.child_workflow_id));
                assert!(!proof.child_workflow_id.starts_with("alegria-owner-validate-v1-"));
                let owner_result = result.owner_results.values().next().unwrap();
                assert_eq!(proof.payload_hash, owner_content_hash(&result.artifacts[&"result".into()].payload));
                assert_eq!(proof.result_hash, operation_protocol::canonical_owner_result_hash(owner_result).unwrap());
                assert_eq!(proof.receipt_hash, owner_content_hash(&owner_result.receipt_bytes));
                gate_a_pure_child_readback(
                    &client, &cluster_contract.reference, &proof.child_workflow_id, owner_result,
                ).await;
                prior_cluster = Some(report);
            }
            eprintln!("CI_STAGE3_PEER_CLUSTER=PASS validate native result readback replay run={index}");
            continue;
        }
        if index >= 3 {
            assert!(
                completed.is_err(),
                "utility/navigation input must be rejected"
            );
            let events = parent
                .fetch_history(WorkflowFetchHistoryOptions::builder().build())
                .into_events()
                .await
                .unwrap();
            let children: Vec<_> = events
                .iter()
                .filter_map(|event| match &event.attributes {
                    Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(a)) => {
                        Some(&a.workflow_id)
                    }
                    _ => None,
                })
                .collect();
            assert!(children
                .iter()
                .any(|id| id.starts_with("alegria-owner-validate-v1-")));
            assert!(!children
                .iter()
                .any(|id| id.starts_with("alegria-owner-operation-v2-")));
            assert!(events.iter().any(|event| matches!(
                &event.attributes,
                Some(Attributes::ChildWorkflowExecutionFailedEventAttributes(_))
            )));
            let acquisition_validation = events
                .iter()
                .find_map(|event| match &event.attributes {
                    Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(a))
                        if a.workflow_id.starts_with("alegria-owner-validate-v1-")
                            && a.task_queue
                                .as_ref()
                                .is_some_and(|q| q.name == "alegria-acquisition-pure-owner-v1") =>
                    {
                        Some(a.workflow_id.clone())
                    }
                    _ => None,
                })
                .expect("acquisition validation child");
            let rejected_history = client
                .get_workflow_handle::<UntypedWorkflow>(acquisition_validation)
                .fetch_history(WorkflowFetchHistoryOptions::builder().build())
                .into_events()
                .await
                .unwrap();
            use operation_protocol::owner_failure_diagnostic::OwnerFailureDiagnosticV1;
            let expected_reason = if index == 3 {
                "acquisition.page_disallows_extraction"
            } else {
                "acquisition.block_disallows_extraction"
            };
            assert!(rejected_history
                .iter()
                .any(|event| match &event.attributes {
                    Some(Attributes::WorkflowExecutionFailedEventAttributes(attributes)) =>
                        attributes
                            .failure
                            .as_ref()
                            .and_then(|failure| {
                                OwnerFailureDiagnosticV1::from_temporal_message(&failure.message)
                            })
                            .is_some_and(|diagnostic| {
                                diagnostic.code == expected_reason && diagnostic.item_index.is_none()
                            }),
                    _ => false,
                }));
            continue;
        }
        let completed = completed.expect("semantic native DAG failed");
        let result: OperationDagReceiptV1 = completed.to_value(&PayloadConverter::serde_json());
        assert_eq!(result.owner_results.len(), index + 1);
        if index == 2 {
            assert_eq!(result.artifacts[&"span_input".into()].payload, frozen);
        }
        let mentions = &result.artifacts[&"mentions".into()].payload;
        let typed: entity_spans::EntitySpanOutput = serde_json::from_slice(mentions).unwrap();
        for (text, kind) in [("80 EUR", "consular_fee"), ("$249.99", "price"), ("USD 310", "price")] {
            assert!(typed.mentions.iter().any(|m| m.raw_text == text && m.entity_type == kind));
        }
        if let Some(previous) = &prior_mentions {
            assert_eq!(mentions, previous);
        }
        prior_mentions = Some(mentions.clone());
        let proof = &result.produced_evidence[&"mentions".into()];
        assert_eq!(proof.payload_hash, owner_content_hash(mentions));
        let history = parent
            .fetch_history(WorkflowFetchHistoryOptions::builder().build())
            .into_events()
            .await
            .unwrap();
        let children = history
            .iter()
            .filter_map(|event| match &event.attributes {
                Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(a)) => {
                    Some((event.event_id, a.workflow_id.clone()))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        let validates = children
            .iter()
            .filter(|(_, id)| id.starts_with("alegria-owner-validate-v1-"))
            .collect::<Vec<_>>();
        let executions = children
            .iter()
            .filter(|(_, id)| id.starts_with("alegria-owner-operation-v2-"))
            .collect::<Vec<_>>();
        assert_eq!(validates.len(), index + 1);
        assert_eq!(executions.len(), index + 1);
        assert!(validates.iter().map(|x| x.0).max() < executions.iter().map(|x| x.0).min());
        assert!(executions
            .iter()
            .any(|(_, id)| id == &proof.child_workflow_id));
        if index == 2 {
            for artifact in ["span_input", "mentions"] {
                let produced = &result.produced_evidence[&artifact.into()];
                let producer_start = executions
                    .iter()
                    .find(|(_, id)| id == &produced.child_workflow_id)
                    .unwrap()
                    .0;
                let producer_complete = history
                    .iter()
                    .find_map(|event| match &event.attributes {
                        Some(Attributes::ChildWorkflowExecutionCompletedEventAttributes(a))
                            if a.initiated_event_id == producer_start =>
                        {
                            Some(event.event_id)
                        }
                        _ => None,
                    })
                    .unwrap();
                assert!(
                    history.iter().any(|event| match &event.attributes {
                        Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(
                            a,
                        )) if event.event_id > producer_complete => {
                            a.input.as_ref().is_some_and(|input| {
                                let wire = String::from_utf8_lossy(&input.payloads[0].data);
                                wire.contains(&produced.payload_hash)
                                    && wire.contains(&produced.child_workflow_id)
                            })
                        }
                        _ => false,
                    }),
                    "consumer must follow producer completion and carry its proof"
                );
            }
        }
        for (_, child_id) in &children {
            let child = client.get_workflow_handle::<UntypedWorkflow>(child_id.clone());
            let server_history = child
                .fetch_history(WorkflowFetchHistoryOptions::builder().build())
                .to_json()
                .await
                .unwrap();
            assert!(
                server_history.len() > 100,
                "inspectable native child History"
            );
            let replay_file = secret(
                "semantic-child-history",
                std::str::from_utf8(&server_history).expect("server History is UTF-8 JSON"),
            );
            let acquisition_child = index == 2
                && (child_id == &result.produced_evidence[&"span_input".into()].child_workflow_id
                    || {
                        let event = history
                            .iter()
                            .find_map(|event| match &event.attributes {
                                Some(
                                    Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(
                                        a,
                                    ),
                                ) if &a.workflow_id == child_id => Some(a),
                                _ => None,
                            })
                            .unwrap();
                        event
                            .task_queue
                            .as_ref()
                            .is_some_and(|q| q.name == "alegria-acquisition-pure-owner-v1")
                    });
            let replay = Command::new(if acquisition_child {
                &acquisition_bin
            } else {
                &owner_bin
            })
            .arg("--replay-history")
            .arg(&replay_file)
            .env("WORKER_BUILD_ID", &build_id)
            .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH", &catalog.0)
            .env_remove("DATABASE_URL")
            .output()
            .expect("replay captured server child History");
            fs::remove_file(&replay_file).unwrap();
            assert!(
                replay.status.success(),
                "semantic replay: {}",
                String::from_utf8_lossy(&replay.stderr)
            );
            assert!(
                String::from_utf8_lossy(&replay.stdout).contains(if acquisition_child {
                    "CI_TEMPORAL_ACQUISITION_PURE_OWNER_REPLAY=PASS"
                } else {
                    "CI_TEMPORAL_SEMANTIC_PURE_OWNER_REPLAY=PASS"
                })
            );
            if index == 1
                && child_id.starts_with("alegria-owner-operation-v2-")
                && child_id != &proof.child_workflow_id
            {
                let input = history
                    .iter()
                    .find_map(|event| match &event.attributes {
                        Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(
                            a,
                        )) if &a.workflow_id == child_id => a.input.as_ref(),
                        _ => None,
                    })
                    .expect("consumer initiated input in server History");
                let wire = String::from_utf8_lossy(&input.payloads[0].data);
                assert!(
                    wire.contains(&proof.payload_hash),
                    "consumer History must carry the actual Produced proof"
                );
                assert!(
                    wire.contains(&proof.child_workflow_id),
                    "consumer History must identify actual producer"
                );
            }
        }
        if index == 0 {
            gate_a_pure_child_readback(
                &client,
                &spans_contract.reference,
                &proof.child_workflow_id,
                &result.owner_results[&"extract".into()],
            )
            .await;
        }
        if index == 1 {
            // Replay an authentic canonical invocation under its genuine child
            // workflow ID as a new *direct* execution. The invocation and key
            // remain valid, but this server run has no reciprocal parent event.
            let producer_input =
                history
                    .iter()
                    .find_map(|event| match &event.attributes {
                        Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(
                            a,
                        )) if a.workflow_id == proof.child_workflow_id => a.input.as_ref(),
                        _ => None,
                    })
                    .expect("real producer invocation");
            let invocation: operation_protocol::OwnerInvocationV1 =
                serde_json::from_slice(&producer_input.payloads[0].data).unwrap();
            let forged = client
                .start_workflow(
                    UntypedWorkflow::new(operation_protocol::OWNER_OPERATION_CHILD_TYPE_V1),
                    RawValue::from_value(&invocation, &PayloadConverter::serde_json()),
                    WorkflowStartOptions::new(
                        "alegria-semantic-pure-owner-v1",
                        proof.child_workflow_id.clone(),
                    )
                    .build(),
                )
                .await
                .expect("start forged direct execution with canonical child ID");
            let denied = timeout(
                Duration::from_secs(90),
                forged.get_result(WorkflowGetResultOptions::default()),
            )
            .await
            .expect("direct execution must not hang");
            assert!(
                denied.is_err(),
                "owner must reject a direct start lacking reciprocal parent History"
            );
            let forged_history = forged
                .fetch_history(WorkflowFetchHistoryOptions::builder().build())
                .into_events()
                .await
                .unwrap();
            assert!(
                forged_history.iter().any(|event| matches!(
                    &event.attributes,
                    Some(Attributes::WorkflowExecutionFailedEventAttributes(_))
                )),
                "real server records rejection"
            );
            assert!(
                forged_history.iter().any(|event| matches!(
                    &event.attributes,
                    Some(Attributes::ActivityTaskFailedEventAttributes(_))
                )),
                "History attestation Activity must reject the direct invocation"
            );
        }
        if index >= 1 {
            let locator = locators.request(
                "semantic-run-read",
                &serde_json::json!({
                    "canonical_run_id": run.plan.scope.run_id,
                })
                .to_string(),
            );
            let read = Command::new(&pg_bin)
                .arg("--operator-read-dag-run-v2")
                .arg(&locator)
                .env("ALEGRIA_ENABLE_OPERATION_DAG_READ_V2", "true")
                .env("OPERATION_DAG_READ_V2_DATABASE_URL_FILE", &reader_dsn)
                .env("OPERATION_DAG_READ_V2_TENANT_ID", tenant)
                .env("OPERATION_DAG_READ_V2_TEMPORAL_URL", &temporal.temporal_url)
                .env(
                    "OPERATION_DAG_READ_V2_TEMPORAL_NAMESPACE",
                    &temporal.namespace,
                )
                .env(
                    "OPERATION_DAG_READ_V2_TRUSTED_CATALOG_FILE",
                    &issuer_catalog,
                )
                .env_remove("DATABASE_URL")
                .output()
                .unwrap();
            assert!(
                read.status.success(),
                "read by run ID: stdout={} stderr={}",
                String::from_utf8_lossy(&read.stdout),
                String::from_utf8_lossy(&read.stderr)
            );
            let view: serde_json::Value = serde_json::from_slice(&read.stdout).unwrap();
            assert_eq!(view["status"], "temporal_completed_owner_unverified");
            assert_eq!(view["canonical_run_id"], run.plan.scope.run_id);
            assert_eq!(view["owner_result_count"], index + 1);
            let trace: operation_protocol::OperationDagReadTraceV1 =
                serde_json::from_value(view["trace"].clone()).unwrap();
            assert!(trace.has_valid_shape(index + 1));
            if index == 2 {
                assert_eq!(
                    trace
                        .steps
                        .iter()
                        .map(|step| step.operation.id.as_str())
                        .collect::<Vec<_>>(),
                    [
                        "acquisition.prepare_entity_span_input",
                        "semantic.entity_spans",
                        "semantic.canonicalize_mentions"
                    ]
                );
                for (step, expected_queue) in trace.steps.iter().zip([
                    "alegria-acquisition-pure-owner-v1",
                    "alegria-semantic-pure-owner-v1",
                    "alegria-semantic-pure-owner-v1",
                ]) {
                    let start = history
                        .iter()
                        .find_map(|event| match &event.attributes {
                            Some(
                                Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(a),
                            ) if a.workflow_id == step.child_workflow_id => Some(a),
                            _ => None,
                        })
                        .unwrap();
                    assert_eq!(start.task_queue.as_ref().unwrap().name, expected_queue);
                }
                assert_eq!(trace.steps[1].input_steps, [0]);
                assert_eq!(trace.steps[2].input_steps, [1]);
                let proof = &result.produced_evidence[&"span_input".into()];
                assert_eq!(proof.payload_hash, owner_content_hash(&frozen));
                let consumer = history
                    .iter()
                    .find_map(|event| match &event.attributes {
                        Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(
                            a,
                        )) if a.workflow_id
                            == result.produced_evidence[&"mentions".into()].child_workflow_id =>
                        {
                            a.input.as_ref()
                        }
                        _ => None,
                    })
                    .unwrap();
                let wire = String::from_utf8_lossy(&consumer.payloads[0].data);
                assert!(
                    wire.contains(&proof.payload_hash) && wire.contains(&proof.child_workflow_id)
                );
            }
            let expected = CanonicalizeMentions::evaluate(&typed);
            assert_eq!(
                result.artifacts[&"canonical".into()].payload,
                serde_json::to_vec(&expected).unwrap()
            );
            let producer_start = executions
                .iter()
                .find(|(_, id)| id == &proof.child_workflow_id)
                .unwrap()
                .0;
            let producer_complete = history
                .iter()
                .find_map(|event| match &event.attributes {
                    Some(Attributes::ChildWorkflowExecutionCompletedEventAttributes(a))
                        if a.initiated_event_id == producer_start =>
                    {
                        Some(event.event_id)
                    }
                    _ => None,
                })
                .expect("producer completion in real parent History");
            let consumer_start = executions
                .iter()
                .find(|(_, id)| {
                    index == 1 && id != &proof.child_workflow_id
                        || index == 2
                            && id != &proof.child_workflow_id
                            && id
                                != &result.produced_evidence[&"span_input".into()].child_workflow_id
                })
                .unwrap()
                .0;
            assert!(
                producer_complete < consumer_start,
                "Produced consumer follows completed producer"
            );
        }
    }

    // Independently start the other three semantic operations, then both
    // physically separate EX-07 signal owners. Canonicalization is also
    // repeated here as its own one-node DAG (not merely a Produced consumer).
    // These are real Temporal Child executions, but their external source
    // provenance is deliberately not represented as a user admission.
    use seo_domain::extraction::{
        commercial_signals, editorial_topics, layer_routing, operational_entities, seo_signals,
        operations::{EditorialTopics, LayerRoute, OperationalEntities},
        signal_owner_operations::{ExtractCommercialSignals, ExtractSeoSignals},
    };
    let router_input = layer_routing::LayerRouterInput {
        section_id: "s1".into(),
        heading_text: "Visa fees".into(),
        raw_text: "Passport fee 80 EUR and a procedural guide".into(),
        source_tier: "official".into(),
        block_type: "instruction".into(),
    };
    let editorial_input = editorial_topics::EditorialExtractionInput {
        section_id: "s1".into(),
        raw_text: "Почему отказ и что делать при ошибке?".into(),
    };
    let operational_input = operational_entities::OperationalExtractionInput {
        section_id: "s1".into(),
        raw_text: "График работы, выходные, запись appointment".into(),
    };
    let seo_input = seo_signals::SeoSignalInput {
        section_id: "s1".into(),
        raw_text: "SERP SEO keyword и ключевые слова".into(),
    };
    let commercial_input = commercial_signals::CommercialSignalInput {
        section_id: "s1".into(),
        raw_text: "Service price, под ключ, консультация".into(),
    };
    let canonical_input = EntitySpans::evaluate(&entity_spans::EntitySpanInput {
        section_id: "s1".into(),
        raw_text: "Visa fee 80 EUR".into(),
    });
    let individually_installed = [
        (
            LayerRoute::contract().reference,
            serde_json::to_vec(&router_input).unwrap(),
            Some(serde_json::to_vec(&LayerRoute::evaluate(&router_input)).unwrap()),
            "alegria-semantic-pure-owner-v1",
            None,
        ),
        (
            EditorialTopics::contract().reference,
            serde_json::to_vec(&editorial_input).unwrap(),
            Some(serde_json::to_vec(&EditorialTopics::evaluate(&editorial_input)).unwrap()),
            "alegria-semantic-pure-owner-v1",
            None,
        ),
        (
            OperationalEntities::contract().reference,
            serde_json::to_vec(&operational_input).unwrap(),
            Some(serde_json::to_vec(&OperationalEntities::evaluate(&operational_input)).unwrap()),
            "alegria-semantic-pure-owner-v1",
            None,
        ),
        (
            CanonicalizeMentions::contract().reference,
            serde_json::to_vec(&canonical_input).unwrap(),
            Some(serde_json::to_vec(&CanonicalizeMentions::evaluate(&canonical_input)).unwrap()),
            "alegria-semantic-pure-owner-v1",
            None,
        ),
        (
            ExtractSeoSignals::contract().reference,
            serde_json::to_vec(&seo_input).unwrap(),
            Some(serde_json::to_vec(&ExtractSeoSignals::evaluate(&seo_input)).unwrap()),
            "alegria-seo-signal-pure-owner-v1",
            Some("seo_signals"),
        ),
        (
            ExtractCommercialSignals::contract().reference,
            serde_json::to_vec(&commercial_input).unwrap(),
            Some(serde_json::to_vec(&ExtractCommercialSignals::evaluate(&commercial_input)).unwrap()),
            "alegria-commercial-signal-pure-owner-v1",
            Some("commercial_signals"),
        ),
        (
            LayerRoute::contract().reference,
            b"null".to_vec(),
            None,
            "alegria-semantic-pure-owner-v1",
            None,
        ),
        (
            EntitySpans::contract().reference,
            b"null".to_vec(),
            None,
            "alegria-semantic-pure-owner-v1",
            None,
        ),
        (
            CanonicalizeMentions::contract().reference,
            b"null".to_vec(),
            None,
            "alegria-semantic-pure-owner-v1",
            None,
        ),
        (
            EditorialTopics::contract().reference,
            b"null".to_vec(),
            None,
            "alegria-semantic-pure-owner-v1",
            None,
        ),
        (
            OperationalEntities::contract().reference,
            b"null".to_vec(),
            None,
            "alegria-semantic-pure-owner-v1",
            None,
        ),
        // Wrong signal DTO: ValidateOnly must fail before a semantic Child
        // can execute, even though the payload is syntactically valid JSON.
        (
            ExtractSeoSignals::contract().reference,
            br#"{"section_id":"s1","raw_text":true}"#.to_vec(),
            None,
            "alegria-seo-signal-pure-owner-v1",
            Some("seo_signals"),
        ),
        (
            ExtractCommercialSignals::contract().reference,
            br#"{"section_id":"s1","raw_text":"service","unexpected":true}"#.to_vec(),
            None,
            "alegria-commercial-signal-pure-owner-v1",
            Some("commercial_signals"),
        ),
    ];
    use operation_protocol::{ArtifactId, OwnerPureOperation, PortId};
    use seo_domain::canonical_mapping::{map_mentions, MentionForMapping};
    use seo_domain::knowledge_operations::{
        CandidateGroupV1, CandidateHitV1, CandidateMatchesV1, CandidateRankingV1,
        CanonicalEnrichmentInputV1, EnrichCanonicalMappings,
    };

    let enrich_input = CanonicalEnrichmentInputV1 {
        mentions: map_mentions(&[
            MentionForMapping {
                raw_text: "паспорт".into(),
                entity_type: "concept".into(),
            },
            MentionForMapping {
                raw_text: "unrecognized credential".into(),
                entity_type: "concept".into(),
            },
        ]),
        matches: CandidateMatchesV1 {
            collection: "kb_canonical_4".into(),
            embedding_model: "voyage-4-large".into(),
            groups: vec![CandidateGroupV1 {
                text: "unrecognized credential".into(),
                ranking: CandidateRankingV1::Reranked,
                candidates: vec![
                    CandidateHitV1 {
                        canonical_key: "credential".into(),
                        score: 0.94,
                    },
                    CandidateHitV1 {
                        canonical_key: "other".into(),
                        score: 0.80,
                    },
                ],
            }],
        },
    };
    let expected_enrichment = EnrichCanonicalMappings::evaluate(&enrich_input).unwrap();
    assert_eq!(
        expected_enrichment.mappings[1].canonical_key.as_deref(),
        Some("credential")
    );
    let enrichment_ports = |input: &CanonicalEnrichmentInputV1| {
        BTreeMap::from([
            (
                PortId::from("mentions"),
                serde_json::to_vec(&input.mentions).unwrap(),
            ),
            (
                PortId::from("matches"),
                serde_json::to_vec(&input.matches).unwrap(),
            ),
        ])
    };
    let mut independent_cases = individually_installed
        .into_iter()
        .map(|(operation, input, expected, queue, kind)| {
            (
                operation,
                BTreeMap::from([(PortId::from("input"), input)]),
                expected,
                queue,
                kind,
            )
        })
        .collect::<Vec<_>>();
    independent_cases.push((
        EnrichCanonicalMappings::contract().reference,
        enrichment_ports(&enrich_input),
        Some(serde_json::to_vec(&expected_enrichment).unwrap()),
        "alegria-semantic-pure-owner-v1",
        None,
    ));
    // Individually valid artifacts with mismatched query coverage must fail
    // ValidateOnly before the actual owner operation starts.
    let mut wrong_enrichment = enrich_input.clone();
    wrong_enrichment.matches.groups[0].text = "another credential".into();
    independent_cases.push((
        EnrichCanonicalMappings::contract().reference,
        enrichment_ports(&wrong_enrichment),
        None,
        "alegria-semantic-pure-owner-v1",
        None,
    ));

    // Peer analysis is a pure two-port operation: the supplied vectors are
    // unverified artifacts, not provider receipts or accepted knowledge.
    use truth_domain::knowledge_model::KnowledgeScopeV1;
    use truth_domain::vector_embedding_contract::{
        EmbeddedItemV1, EmbeddingDimensionV1, EmbeddingIdentityV1, EmbeddingModeV1,
        EmbeddingModelV1, EmbeddingProfileV1, EmbeddingSetV1,
    };
    use truth_domain::vector_similarity::{
        AnalyzePeerSimilarity, SimilarityInputV1, SimilarityPolicyV1,
    };

    let peer = |key: &str, x: f32, y: f32| {
        let mut vector = vec![0.0; 256];
        vector[0] = x;
        vector[1] = y;
        EmbeddedItemV1 {
            identity: EmbeddingIdentityV1 {
                key: key.into(),
                text_hash: owner_content_hash(key.as_bytes()),
                source: None,
                context: None,
            },
            vector,
        }
    };
    let similarity = SimilarityInputV1 {
        embeddings: EmbeddingSetV1 {
            scope: KnowledgeScopeV1 {
                tenant_id: tenant.into(),
                site_key: "catalog".into(),
                topic_key: "furniture".into(),
            },
            profile: EmbeddingProfileV1 {
                model: EmbeddingModelV1::Voyage4Large,
                dimension: EmbeddingDimensionV1::D256,
                mode: EmbeddingModeV1::Peer,
            },
            items: vec![
                peer("a", 1.0, 0.0),
                peer("b", 1.0, 1.0),
                peer("c", 0.0, 1.0),
                peer("d", -1.0, 0.0),
            ],
        },
        policy: SimilarityPolicyV1 {
            threshold_bps: 7000,
        },
    };
    let expected = AnalyzePeerSimilarity::evaluate(&similarity).unwrap();
    assert_eq!(
        expected.groups,
        vec![
            vec!["a".to_owned(), "b".to_owned()],
            vec!["c".to_owned()],
            vec!["d".to_owned()],
        ]
    );
    assert_eq!(expected.pairs.len(), 2);
    assert_eq!(expected.pairs[1].left, "b");
    assert_eq!(expected.pairs[1].right, "c");
    let similarity_ports = |input: &SimilarityInputV1| {
        BTreeMap::from([
            (
                PortId::from("embeddings"),
                serde_json::to_vec(&input.embeddings).unwrap(),
            ),
            (
                PortId::from("policy"),
                serde_json::to_vec(&input.policy).unwrap(),
            ),
        ])
    };
    independent_cases.push((
        AnalyzePeerSimilarity::contract().reference,
        similarity_ports(&similarity),
        Some(serde_json::to_vec(&expected).unwrap()),
        "alegria-semantic-pure-owner-v1",
        None,
    ));
    let mut invalid_policy = similarity.clone();
    invalid_policy.policy.threshold_bps = 10_001;
    let mut foreign_scope = similarity.clone();
    foreign_scope.embeddings.scope.tenant_id = "foreign-tenant".into();
    for invalid in [invalid_policy, foreign_scope] {
        independent_cases.push((
            AnalyzePeerSimilarity::contract().reference,
            similarity_ports(&invalid),
            None,
            "alegria-semantic-pure-owner-v1",
            None,
        ));
    }

    let mut independent_runs = Vec::new();
    for (operation, inputs, expected, queue, kind) in independent_cases {
        let contract = installed.routes.catalog().contract(&operation).unwrap();
        let scope = RunScope {
            tenant_id: tenant.into(),
            run_id: Uuid::new_v4().to_string(),
        };
        let external_artifacts = inputs
            .keys()
            .map(|port| {
                (
                    ArtifactId::from(port.as_str()),
                    ExternalArtifact {
                        schema: contract.inputs[port].clone(),
                        scope: scope.clone(),
                        provenance: "ci-unverified-source".into(),
                    },
                )
            })
            .collect();
        let bindings = inputs
            .keys()
            .map(|port| {
                (
                    port.clone(),
                    ArtifactBinding::External {
                        artifact: ArtifactId::from(port.as_str()),
                    },
                )
            })
            .collect();
        let output_port = contract.outputs.keys().next().unwrap().clone();
        let plan = ExecutionPlan {
            schema_revision: PLAN_SCHEMA_REVISION,
            scope: scope.clone(),
            allowed_effects: BTreeSet::new(),
            external_artifacts,
            pinned_contracts: Vec::new(),
            nodes: vec![OperationNode {
                instance: "only".into(),
                operation: operation.clone(),
                inputs: bindings,
                outputs: BTreeMap::from([(output_port, "result".into())]),
                after: BTreeSet::new(),
                permitted_effects: BTreeSet::new(),
            }],
            hash: PlanHash(String::new()),
        }
        .seal(installed.routes.catalog())
        .unwrap();
        let run = OperationDagRunV6 {
            schema_revision: OPERATION_DAG_RUN_SCHEMA_REVISION_V6,
            owner_commands: BTreeMap::from([(
                "only".into(),
                OwnerCommandWireV1 {
                    operation: operation.clone(),
                    owner: contract.owner.clone(),
                    contract_hash: contract.fingerprint().unwrap(),
                    command_bytes: b"{}".to_vec(),
                },
            )]),
            pinned_routes: installed
                .routes
                .trusted_snapshot_for([&operation])
                .unwrap(),
            admitted: inputs
                .into_iter()
                .map(|(port, payload)| {
                    (
                        ArtifactId::from(port.as_str()),
                        AdmittedArtifactV1 {
                            schema: contract.inputs[&port].clone(),
                            scope: scope.clone(),
                            provenance: "ci-unverified-source".into(),
                            payload,
                        },
                    )
                })
                .collect(),
            plan,
        };
        installed.routes.validate_run_routes(&run).unwrap();
        let parent_id = operation_dag_parent_workflow_id_v2(&run.plan.scope.run_id);
        let parent = client
            .start_workflow(
                UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
                RawValue::from_value(&run, &PayloadConverter::serde_json()),
                WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2, parent_id.clone()).build(),
            )
            .await
            .unwrap();
        let parent_run = parent.info().run_id.clone().unwrap();
        mixed_v2_authorize_business_root(&roles, &run, &context, &parent_id).await;
        let issuer_catalog = mixed_v6_governance_issuer_catalog(&run, &installed.routes);
        let request = locators.request(
            "semantic-single-governance",
            &serde_json::json!({
                "canonical_run_id": run.plan.scope.run_id,
                "context_key": context,
                "parent_workflow_id": parent_id,
                "parent_workflow_run_id": parent_run,
                "expires_in_seconds": 600,
            })
            .to_string(),
        );
        let admission = Command::new(&pg_bin)
            .arg("--operator-admit-dag-run-v2")
            .arg(&request)
            .env("ALEGRIA_ENABLE_OPERATION_DAG_GOVERNANCE_OPERATOR_V2", "true")
            .env("OPERATION_DAG_GOVERNANCE_V2_OPERATOR_DATABASE_URL", &roles.governance_issuer_url)
            .env("OPERATION_DAG_GOVERNANCE_TENANT_ID", tenant)
            .env("OPERATION_DAG_GOVERNANCE_TEMPORAL_URL", &temporal.temporal_url)
            .env("OPERATION_DAG_GOVERNANCE_TEMPORAL_NAMESPACE", &temporal.namespace)
            .env("OPERATION_DAG_GOVERNANCE_TRUSTED_CATALOG_FILE", &issuer_catalog)
            .env_remove("DATABASE_URL")
            .output()
            .unwrap();
        assert!(
            admission.status.success(),
            "{} admission: stdout={} stderr={}",
            operation.id.as_str(),
            String::from_utf8_lossy(&admission.stdout),
            String::from_utf8_lossy(&admission.stderr),
        );
        // Start/authorize every independent operation before awaiting any of
        // them. Temporal can execute these separate one-node runs concurrently;
        // the positive and negative assertions remain per-operation below.
        independent_runs.push((operation, expected, queue, kind, parent));
    }
    for (operation, expected, queue, kind, parent) in independent_runs {
        let completed = timeout(
            Duration::from_secs(90),
            parent.get_result(WorkflowGetResultOptions::default()),
        )
        .await
        .expect("independent semantic owner timed out");
        let events = parent
            .fetch_history(WorkflowFetchHistoryOptions::builder().build())
            .into_events()
            .await
            .unwrap();
        let children = events
            .iter()
            .filter_map(|event| match &event.attributes {
                Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(a)) => {
                    Some((event.event_id, a))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        let validation = children
            .iter()
            .filter(|(_, a)| a.workflow_id.starts_with("alegria-owner-validate-v1-"))
            .collect::<Vec<_>>();
        let executions = children
            .iter()
            .filter(|(_, a)| a.workflow_id.starts_with("alegria-owner-operation-v2-"))
            .collect::<Vec<_>>();
        assert_eq!(validation.len(), 1, "{} ValidateOnly", operation.id.as_str());
        assert_eq!(validation[0].1.task_queue.as_ref().unwrap().name, queue);
        if let Some(expected) = expected {
            let completed = completed.expect("independent semantic operation failed");
            let receipt: OperationDagReceiptV1 =
                completed.to_value(&PayloadConverter::serde_json());
            assert_eq!(receipt.owner_results.len(), 1);
            assert_eq!(receipt.artifacts[&"result".into()].payload, expected);
            assert_eq!(executions.len(), 1);
            assert!(validation[0].0 < executions[0].0);
            assert_eq!(executions[0].1.task_queue.as_ref().unwrap().name, queue);
            let proof = &receipt.produced_evidence[&"result".into()];
            assert_eq!(proof.child_workflow_id, executions[0].1.workflow_id);
            assert_eq!(proof.payload_hash, owner_content_hash(&expected));
            let owner_result = &receipt.owner_results[&"only".into()];
            assert_eq!(proof.receipt_hash, owner_content_hash(&owner_result.receipt_bytes));
            assert_eq!(
                proof.result_hash,
                operation_protocol::canonical_owner_result_hash(owner_result).unwrap()
            );
            if operation.id.as_str() == "knowledge.canonical_enrich" {
                eprintln!("CI_TEMPORAL_KNOWLEDGE_ENRICH_INDEPENDENT=PASS");
            }
            for (_, child) in &children {
                let server_history = client
                    .get_workflow_handle::<UntypedWorkflow>(child.workflow_id.clone())
                    .fetch_history(WorkflowFetchHistoryOptions::builder().build())
                    .to_json()
                    .await
                    .unwrap();
                let replay_file = secret(
                    "semantic-individual-history",
                    std::str::from_utf8(&server_history).unwrap(),
                );
                let mut replay = Command::new(&owner_bin);
                replay
                    .arg("--replay-history")
                    .arg(&replay_file)
                    .env("WORKER_BUILD_ID", &build_id)
                    .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH", &catalog.0)
                    .env_remove("ALEGRIA_SEMANTIC_PURE_WORKER_KIND")
                    .env_remove("DATABASE_URL");
                if let Some(kind) = kind {
                    replay.env("ALEGRIA_SEMANTIC_PURE_WORKER_KIND", kind);
                }
                let replay = replay.output().unwrap();
                fs::remove_file(&replay_file).unwrap();
                assert!(
                    replay.status.success(),
                    "{} history replay failed: {}",
                    operation.id.as_str(),
                    String::from_utf8_lossy(&replay.stderr)
                );
            }
            gate_a_pure_child_readback(
                &client,
                &operation,
                &proof.child_workflow_id,
                owner_result,
            )
            .await;
        } else {
            assert!(completed.is_err(), "wrong DTO must not execute");
            assert!(executions.is_empty(), "wrong DTO cannot reach owner execution");
            assert!(events.iter().any(|event| matches!(
                &event.attributes,
                Some(Attributes::ChildWorkflowExecutionFailedEventAttributes(a))
                    if a.initiated_event_id == validation[0].0
            )));
            gate_a_invalid_input_refused(&operation, &events);
        }
    }
}
