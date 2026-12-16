// Exact-source physical proof for both independently selectable Truth
// pure operations. This opt-in CI-only suite uses a disposable native Temporal
// server, the real generic V2 parent, root-installed V3 structural catalog,
// independent Truth ValidateOnly and owner Child workflows, and SDK
// replay of captured server History. No crawler/SQL/provider effects.

#[cfg(feature = "e2e")]
include!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../truth_domain/tests/fixtures/knowledge_operation_samples.rs"
));

#[cfg(feature = "e2e")]
fn truth_native_v2_case(
    contract: operation_protocol::OperationContract,
    payload: Vec<u8>,
    build_id: &str,
) -> (
    operation_protocol::OperationDagRunV6,
    operation_protocol::TrustedRouteCatalog,
) {
    use operation_protocol::{
        AdmittedArtifactV1, ArtifactBinding, ContractCatalog, ExecutionPlan, ExternalArtifact,
        OperationDagRunV6, OperationNode, OwnerCommandWireV1, PinnedOwnerRouteV1, PlanHash,
        RunScope, TrustedRouteCatalog, OPERATION_DAG_RUN_SCHEMA_REVISION_V6,
        OWNER_OPERATION_CHILD_TYPE_V1, PLAN_SCHEMA_REVISION,
    };
    use std::collections::{BTreeMap, BTreeSet};

    let scope = RunScope {
        tenant_id: "ci-native-truth-owner".to_owned(),
        run_id: Uuid::new_v4().to_string(),
    };
    let fields = if contract.inputs.len() == 1 {
        None
    } else {
        Some(serde_json::from_slice::<serde_json::Value>(&payload).unwrap())
    };
    let mut external_artifacts = BTreeMap::new();
    let mut admitted = BTreeMap::new();
    let mut inputs = BTreeMap::new();
    for (port, schema) in &contract.inputs {
        let artifact = operation_protocol::ArtifactId::from(format!("source:{}", port.as_str()).as_str());
        let provenance = "ci-unattested-external-source".to_owned();
        let bytes = if let Some(fields) = &fields {
            serde_json::to_vec(&fields[port.as_str()]).unwrap()
        } else {
            payload.clone()
        };
        external_artifacts.insert(artifact.clone(), ExternalArtifact {
            schema: schema.clone(),
            scope: scope.clone(),
            provenance: provenance.clone(),
        });
        admitted.insert(artifact.clone(), AdmittedArtifactV1 {
            schema: schema.clone(),
            scope: scope.clone(),
            provenance,
            payload: bytes,
        });
        inputs.insert(port.clone(), ArtifactBinding::External { artifact });
    }
    let mut contracts = ContractCatalog::default();
    contracts.register_contract(contract.clone()).unwrap();
    let plan = ExecutionPlan {
        schema_revision: PLAN_SCHEMA_REVISION,
        scope: scope.clone(),
        allowed_effects: BTreeSet::new(),
        external_artifacts,
        pinned_contracts: Vec::new(),
        nodes: vec![OperationNode {
            instance: "one_step".into(),
            operation: contract.reference.clone(),
            inputs,
            outputs: BTreeMap::from([("output".into(), "result".into())]),
            after: BTreeSet::new(),
            permitted_effects: BTreeSet::new(),
        }],
        hash: PlanHash(String::new()),
    }
    .seal(&contracts)
    .unwrap();
    let mut routes = TrustedRouteCatalog::default();
    routes
        .register(
            contract.clone(),
            PinnedOwnerRouteV1 {
                operation: contract.reference.clone(),
                owner: contract.owner.clone(),
                contract_hash: contract.fingerprint().unwrap(),
                workflow_type: OWNER_OPERATION_CHILD_TYPE_V1.into(),
                task_queue: "alegria-truth-pure-owner-v1".into(),
                build_id: build_id.into(),
            },
        )
        .unwrap();
    let run = OperationDagRunV6 {
        schema_revision: OPERATION_DAG_RUN_SCHEMA_REVISION_V6,
        admitted,
        owner_commands: BTreeMap::from([(
            "one_step".into(),
            OwnerCommandWireV1 {
                operation: contract.reference.clone(),
                owner: contract.owner.clone(),
                contract_hash: contract.fingerprint().unwrap(),
                command_bytes: b"{}".to_vec(),
            },
        )]),
        pinned_routes: routes.trusted_snapshot_for([&contract.reference]).unwrap(),
        plan,
    };
    routes.validate_run_routes(&run).unwrap();
    (run, routes)
}

#[cfg(feature = "e2e")]
#[tokio::test]
#[serial]
async fn truth_native_v2_both_independent_one_step_operations_and_replay() {
    use truth_domain::operation_owner_schema_json::truth_pure_operation_owner_schemas;
    use truth_domain::operations::{
        CompletenessInputV1, CompletenessOutputV1, ContradictionInputV1, ContradictionOutputV1,
        DetectContradictionsV1, FactAssertionV1, JudgeCompletenessV1, ValidateTruthCandidateV1,
        CandidateValidationOutputV1, CandidateValidationStatusV1, CandidateEvidenceBasisV1,
        BuildFactAssertionsV1, BuildFactAssertionsOutputV1, FactApplicabilityV1,
        ResolveFactConflictV1, ResolveFactConflictOutputV1, FactConflictDispositionV1,
        AdjudicateFactsV1, AdjudicateFactsOutputV1, FactAdjudicationStatusV1,
    };
    use operation_protocol::{
        canonical_owner_result_hash, compile_inline_pure_recipe, operation_dag_parent_workflow_id_v2,
        owner_content_hash, InlinePureRecipe, InlinePureRecipeStep, InlinePureSource, Operation,
        OperationDagReceiptV1,
        OPERATION_DAG_PARENT_QUEUE_V2, OPERATION_DAG_PARENT_TYPE_V2,
    };

    // A new owner binary is opt-in until CI produces and attests its exact
    // source build. Absence is a SKIP, never a successful physical E2E claim.
    if env::var_os("INTEGRATION_TRUTH_PURE_OWNER_BIN").is_none() {
        eprintln!("SKIP native Truth E2E: INTEGRATION_TRUTH_PURE_OWNER_BIN not configured");
        return;
    }

    let build_id = env::var("GITHUB_SHA").expect("real worker binary must pin exact CI SHA");
    assert_eq!(build_id.len(), 40);
    let schemas = truth_pure_operation_owner_schemas().unwrap();
    let mut cases = vec![
        truth_native_v2_case(
            JudgeCompletenessV1::contract(),
            serde_json::to_vec(&CompletenessInputV1 {
                section_id: "section-fees".into(),
                raw_text: "Fee EUR 25; applicant must submit documents".into(),
                source_numeric_tokens: vec!["25".into()],
                extracted_numeric_tokens: vec![],
                extracted_rule_keys: vec![],
            })
            .unwrap(),
            &build_id,
        ),
        truth_native_v2_case(
            DetectContradictionsV1::contract(),
            serde_json::to_vec(&ContradictionInputV1 {
                run_id: "truth-ci".into(),
                facts: vec![
                    FactAssertionV1 {
                        subject_key: "fee".into(),
                        predicate_key: "amount".into(),
                        value_normalized: "80 EUR".into(),
                        source_key: Some("source-a".into()),
                        confidence: 0.96,
                    },
                    FactAssertionV1 {
                        subject_key: "fee".into(),
                        predicate_key: "amount".into(),
                        value_normalized: "120 EUR".into(),
                        source_key: Some("source-b".into()),
                        confidence: 0.94,
                    },
                ],
            })
            .unwrap(),
            &build_id,
        ),
        truth_native_v2_case(
            ValidateTruthCandidateV1::contract(),
            br#"{"candidate":{"rule_candidate_id":"candidate-1","context_key":"context-1","role":"DOCUMENT_REQUIRED","concept_canonical_key":"passport","raw_mention":"valid passport","params":{"document":"passport"},"scope":{},"unresolved_applicability":false,"severity":"required","derivation_type":"deterministic","confidence":0.9,"evidence_section_id":1,"evidence_quote":"The applicant must submit a valid passport.","span_start":0,"span_end":43,"source_key":"source-1","source_tier":"official","source_snapshot_hash":"fixture-snapshot","is_numeric":false,"is_range":false,"is_incomplete":false,"uncertainty_flags":[]},"raw_text":"The applicant must submit a valid passport."}"#.to_vec(),
            &build_id,
        ),
        truth_native_v2_case(
            BuildFactAssertionsV1::contract(),
            br#"{"source":{"source_key":"manufacturer","snapshot_ref":"caller-snapshot-1","section_id":"warranty"},"raw_text":"Furniture warranty is 5 years.","facts":[{"candidate_id":"furniture-1","subject_key":"kitchen","predicate_key":"warranty","object":{"amount":5,"unit":"year"},"applicability":{"kind":"scoped","dimensions":{"component":"furniture"}},"evidence_quote":"Furniture warranty is 5 years.","span_start":0,"span_end":30,"uncertainty_flags":[]}]}"#.to_vec(),
            &build_id,
        ),
        truth_native_v2_case(
            ResolveFactConflictV1::contract(),
            br#"{"left":{"source":{"source_key":"manufacturer","snapshot_ref":"caller-snapshot-1","section_id":"warranty"},"raw_text":"furniture warranty is 5 years.","fact":{"candidate_id":"furniture-1","subject_key":"kitchen","predicate_key":"warranty","object":{"amount":5,"unit":"year"},"applicability":{"kind":"scoped","dimensions":{"component":"furniture"}},"evidence_quote":"furniture warranty is 5 years.","span_start":0,"span_end":30,"uncertainty_flags":[]}},"right":{"source":{"source_key":"manufacturer","snapshot_ref":"caller-snapshot-1","section_id":"warranty-hardware"},"raw_text":"hardware warranty is 2 years.","fact":{"candidate_id":"hardware-1","subject_key":"kitchen","predicate_key":"warranty","object":{"amount":2,"unit":"year"},"applicability":{"kind":"scoped","dimensions":{"component":"hardware"}},"evidence_quote":"hardware warranty is 2 years.","span_start":0,"span_end":29,"uncertainty_flags":[]}},"single_value_dimensions":["component"]}"#.to_vec(),
            &build_id,
        ),
        truth_native_v2_case(
            AdjudicateFactsV1::contract(),
            br#"{"assertions":{"source":{"source_key":"manufacturer","snapshot_ref":"manufacturer-snapshot","section_id":"warranty"},"raw_text":"Furniture warranty is 5 years.","source_identity_present":true,"evidence_basis":"caller_supplied","assertions":[{"candidate_id":"a","subject_key":"kitchen","predicate_key":"warranty","object":{"amount":5,"unit":"year"},"applicability":{"kind":"scoped","dimensions":{"component":"furniture"}},"evidence_quote":"Furniture warranty is 5 years.","span_start":0,"span_end":30,"uncertainty_flags":[]}],"rejected":[]},"context":{"assertion_freshness":"fresh","assertion_completeness":"complete","additional_candidates":[{"candidate":{"source":{"source_key":"installer","snapshot_ref":"installer-snapshot","section_id":"warranty"},"raw_text":"Furniture warranty is 5 years.","fact":{"candidate_id":"b","subject_key":"kitchen","predicate_key":"warranty","object":{"amount":5,"unit":"year"},"applicability":{"kind":"scoped","dimensions":{"component":"furniture"}},"evidence_quote":"Furniture warranty is 5 years.","span_start":0,"span_end":30,"uncertainty_flags":[]}},"freshness":"fresh","completeness":"complete"}],"source_policy":{"manufacturer":{"authority_class":"primary_authority","trust_level":5,"independence_group_key":"group-a"},"installer":{"authority_class":"official_publisher","trust_level":4,"independence_group_key":"group-b"}}}}"#.to_vec(),
            &build_id,
        ),
    ];
    cases.extend(
        knowledge_operation_samples("ci-native-truth-owner")
            .into_iter()
            .map(|(contract, payload)| truth_native_v2_case(contract, payload, &build_id)),
    );
    assert_eq!(schemas.len(), cases.len());
    // This production catalog format binds exact owner-issued structural
    // Input/Output/Failure DTO descriptors, not author-supplied JSON schemas.
    let entries = cases
        .iter()
        .flat_map(|(run, routes)| run.pinned_routes.iter().map(move |route| (route, routes)))
        .map(|(route, routes)| {
            let contract = routes.catalog().contract(&route.operation).unwrap();
            let pin = &schemas[&route.operation];
            pin.validate(contract).unwrap();
            serde_json::json!({
                "contract": contract,
                "route": route,
                "parameter_schema": {"type":"object","additionalProperties":false},
                "owner_schema": pin,
            })
        })
        .collect::<Vec<_>>();
    let catalog = SiteArchitectV2CiRootCatalog::new();
    catalog.install(&serde_json::json!({"schema_revision":3,"entries":entries}));
    let installed = trusted_owner_catalog::load_trusted_owner_bundle(&catalog.0).unwrap();
    assert_eq!(installed.routes.catalog().contracts().count(), cases.len());
    for (run, _) in &cases {
        let contract = &run.pinned_routes[0].operation;
        installed.verify_caller_schema(contract, &schemas[contract]).unwrap();
    }

    let temporal = TemporalHarness::start()
        .await
        .expect("real disposable Temporal server for Truth owner");
    let parent_bin = binary("INTEGRATION_EFFECT_DAG_WORKER_BIN");
    let truth_bin = binary("INTEGRATION_TRUTH_PURE_OWNER_BIN");
    let _parent = ChildGuard(Some(
        Command::new(&parent_bin)
            .env("ALLOW_OPERATION_DAG_V2_WITH_OWNER_VALIDATION", "true")
            .env("TEMPORAL_ORCHESTRATOR_TASK_QUEUE", OPERATION_DAG_PARENT_QUEUE_V2)
            .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH", &catalog.0)
            .env("WORKER_BUILD_ID", &build_id)
            .env("TEMPORAL_URL", &temporal.temporal_url)
            .env("TEMPORAL_NAMESPACE", &temporal.namespace)
            .env_remove("DATABASE_URL")
            .spawn()
            .expect("provider-free generic V2 Temporal parent"),
    ));
    let _owner = ChildGuard(Some(
        Command::new(&truth_bin)
            .env("ALEGRIA_ENABLE_TRUTH_PURE_OWNER_V1", "true")
            .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH", &catalog.0)
            .env("WORKER_BUILD_ID", &build_id)
            .env("TEMPORAL_URL", &temporal.temporal_url)
            .env("TEMPORAL_NAMESPACE", &temporal.namespace)
            .env_remove("DATABASE_URL")
            .spawn()
            .expect("independent native Truth ValidateOnly/Child worker"),
    ));
    let client = connect_client(
        &temporal.temporal_url,
        format!("ci-truth-native-v2-{}", Uuid::new_v4()),
        &temporal.namespace,
    )
    .await
    .unwrap();

    // Exercise the real public single-operation authoring path for the
    // existing two-input Truth contract, not a handcrafted one-node plan.
    // The local native command is the same application compiler as MCP Execute.
    {
        use std::{io::Write, process::Stdio};
        let original = &cases[5].0;
        let operation = AdjudicateFactsV1::contract().reference;
        let mut input = serde_json::Map::new();
        for (port, binding) in &original.plan.nodes[0].inputs {
            let operation_protocol::ArtifactBinding::External { artifact } = binding else {
                panic!("expected external input");
            };
            input.insert(
                port.as_str().to_owned(),
                serde_json::from_slice(&original.admitted[artifact].payload).unwrap(),
            );
        }
        let command = serde_json::json!({"operation":operation,"input":input});
        let run_id = Uuid::new_v4().to_string();
        let mut process = Command::new(&parent_bin)
            .arg("--start-pure-one")
            .env("ALEGRIA_ENABLE_SITE_ARCHITECT_DIRECT_PURE", "true")
            .env("SITE_ARCHITECT_DIRECT_PURE_TENANT_ID", "ci-native-truth-owner")
            .env("SITE_ARCHITECT_DIRECT_PURE_REQUEST_ID", &run_id)
            .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH", &catalog.0)
            .env("TEMPORAL_URL", &temporal.temporal_url)
            .env("TEMPORAL_NAMESPACE", &temporal.namespace)
            .env_remove("SITE_ARCHITECT_NATIVE_POLICY_DATABASE_URL_FILE")
            .env_remove("DATABASE_URL")
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
            .spawn().unwrap();
        process.stdin.take().unwrap().write_all(&serde_json::to_vec(&command).unwrap()).unwrap();
        let output = process.wait_with_output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let accepted: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(accepted["status"], "accepted");
        assert_eq!(accepted["request_id"], run_id);
        assert_eq!(accepted["step_count"], 1);
        let parent = client.get_workflow_handle::<UntypedWorkflow>(
            operation_dag_parent_workflow_id_v2(&run_id));
        let completed = timeout(Duration::from_secs(90),
            parent.get_result(WorkflowGetResultOptions::default()))
            .await.unwrap().unwrap();
        let receipt: OperationDagReceiptV1 = completed.to_value(&PayloadConverter::serde_json());
        assert_eq!(receipt.order, vec!["one_step".into()]);
        let result = &receipt.owner_results[&"one_step".into()];
        let assessment: AdjudicateFactsOutputV1 =
            serde_json::from_slice(&result.outputs[&"output".into()].payload).unwrap();
        assert_eq!(assessment.status, FactAdjudicationStatusV1::ConditionalSupport);
        eprintln!("CI_TRUTH_NATIVE_MULTI_PORT_SINGLE=PASS actual_native_command one_parent one_child typed_result");
    }

    for (index, (run, _)) in cases.iter().enumerate() {
        let parent_id = operation_dag_parent_workflow_id_v2(&run.plan.scope.run_id);
        let parent = client
            .start_workflow(
                UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
                RawValue::from_value(run, &PayloadConverter::serde_json()),
                WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2, parent_id).build(),
            )
            .await
            .expect("native owner-neutral V2 Start");
        let completed = timeout(
            Duration::from_secs(90),
            parent.get_result(WorkflowGetResultOptions::default()),
        )
        .await
        .expect("Truth owner Child did not complete")
        .expect("Truth owner Child failed");
        let result: OperationDagReceiptV1 = completed.to_value(&PayloadConverter::serde_json());
        assert_eq!(result.order, vec!["one_step".into()]);
        assert_eq!(result.plan_hash, run.plan.hash);
        assert_eq!(result.owner_results.len(), 1);
        assert_eq!(result.artifacts[&"result".into()].scope, run.plan.scope);
        assert_eq!(result.produced_evidence.len(), 1);
        let owner_result = &result.owner_results[&"one_step".into()];
        assert_eq!(
            owner_result.outputs[&"output".into()],
            result.artifacts[&"result".into()]
        );
        let proof = &result.produced_evidence[&"result".into()];
        assert_eq!(proof.producer, "one_step".into());
        assert_eq!(proof.port, "output".into());
        assert_eq!(
            proof.dispatch_execution_key,
            owner_result.dispatch_execution_key
        );
        assert_eq!(
            proof.result_hash,
            canonical_owner_result_hash(owner_result).unwrap()
        );
        assert_eq!(
            proof.receipt_hash,
            owner_content_hash(&owner_result.receipt_bytes)
        );
        assert_eq!(
            proof.payload_hash,
            owner_content_hash(&result.artifacts[&"result".into()].payload)
        );
        let payload = &result.artifacts[&"result".into()].payload;
        if index == 0 {
            let assessment: CompletenessOutputV1 =
                serde_json::from_slice(payload).unwrap();
            assert!(assessment.needs_hitl);
            assert!(assessment
                .missing_elements
                .iter()
                .any(|missing| missing.loss_type == "number"));
        } else if index == 1 {
            let assessment: ContradictionOutputV1 = serde_json::from_slice(payload).unwrap();
            assert!(assessment.is_blocked);
            assert!(assessment.needs_hitl);
            assert_eq!(assessment.conflict_count, 1);
        } else if index == 2 {
            let assessment: CandidateValidationOutputV1 = serde_json::from_slice(payload).unwrap();
            assert_eq!(assessment.status, CandidateValidationStatusV1::Structured);
            assert_eq!(assessment.evidence_basis, CandidateEvidenceBasisV1::CallerSupplied);
        } else if index == 3 {
            let assertions: BuildFactAssertionsOutputV1 = serde_json::from_slice(payload).unwrap();
            assert_eq!(assertions.evidence_basis, CandidateEvidenceBasisV1::CallerSupplied);
            assert!(assertions.rejected.is_empty());
            assert_eq!(assertions.assertions.len(), 1);
            assert!(matches!(
                &assertions.assertions[0].applicability,
                FactApplicabilityV1::Scoped { .. }
            ));
            assert_eq!(assertions.assertions[0].evidence_quote, "Furniture warranty is 5 years.");
        } else if index == 4 {
            let resolution: ResolveFactConflictOutputV1 = serde_json::from_slice(payload).unwrap();
            assert_eq!(
                resolution.disposition,
                FactConflictDispositionV1::DistinctApplicabilityUnderSuppliedPolicy
            );
            assert_eq!(resolution.exclusive_dimension.as_deref(), Some("component"));
            assert_eq!(resolution.evidence_basis, CandidateEvidenceBasisV1::CallerSupplied);
        } else if index == 5 {
            let assessment: AdjudicateFactsOutputV1 = serde_json::from_slice(payload).unwrap();
            assert_eq!(assessment.status, FactAdjudicationStatusV1::ConditionalSupport);
            assert_eq!(assessment.evidence_basis, CandidateEvidenceBasisV1::CallerSupplied);
            assert_eq!(assessment.decisions.len(), 2);
        } else if index == 6 {
            let report: truth_domain::knowledge_model::SchemaAssessmentV1 =
                serde_json::from_slice(payload).unwrap();
            assert!(report.is_valid());
        } else if index == 7 {
            let report: truth_domain::knowledge_operations::ClaimSetAssessmentV1 =
                serde_json::from_slice(payload).unwrap();
            assert!(report.batch_issues.is_empty());
            assert_eq!(report.assessments.len(), 2);
            assert!(report.assessments.iter().all(|item|
                item.status == truth_domain::knowledge_model::ClaimAssessmentStatusV1::StructurallyValid
            ));
        } else if index == 8 {
            let report: truth_domain::knowledge_operations::KnowledgeConflictReportV1 =
                serde_json::from_slice(payload).unwrap();
            assert!(report.comparison_complete);
            assert_eq!(report.pairs.len(), 1);
            assert_eq!(
                report.pairs[0].comparison,
                truth_domain::knowledge_model::ClaimComparisonV1::SingleValueConflict
            );
        } else if index == 9 {
            let report: truth_domain::knowledge_operations::KnowledgeCoverageReportV1 =
                serde_json::from_slice(payload).unwrap();
            assert!(report.evaluation_complete);
            assert_eq!(report.findings.len(), 1);
            assert_eq!(
                report.findings[0].status,
                truth_domain::knowledge_operations::CoverageStatusV1::Conflicting
            );
            assert_eq!(report.findings[0].matching_claim_keys, vec!["a", "b"]);
        } else {
            use truth_domain::knowledge_review::{
                AdmissionReport, ConflictReport, CoverageReport, PreparedClaims,
            };
            let reference = &run.pinned_routes[0].operation;
            assert_eq!(reference.revision, 2);
            match reference.id.as_str() {
                "truth.triples.build" => {
                    let report: PreparedClaims = serde_json::from_slice(payload).unwrap();
                    assert!(report.issues.is_empty());
                    assert_eq!(report.normalized.len(), 2);
                }
                "knowledge.conflicts.classify" => {
                    let report: ConflictReport = serde_json::from_slice(payload).unwrap();
                    assert!(report.comparison_complete);
                    assert_eq!((report.compared, report.conflicts), (1, 1));
                }
                "knowledge.coverage.assess" => {
                    let report: CoverageReport = serde_json::from_slice(payload).unwrap();
                    assert!(report.issues.is_empty());
                    let assessment = report.assessment.unwrap();
                    assert!(assessment.evaluation_complete);
                    assert_eq!(assessment.findings.len(), 1);
                    assert_eq!(
                        assessment.findings[0].status,
                        truth_domain::knowledge_operations::CoverageStatusV1::Conflicting
                    );
                }
                "truth.adjudicate" => {
                    let report: AdmissionReport = serde_json::from_slice(payload).unwrap();
                    assert_eq!(report.conflicts.conflicts, 1);
                    assert!(!report.ready_for_admissibility_check);
                }
                other => panic!("missing typed assertion for {other}"),
            }
        }
        let history = parent
            .fetch_history(WorkflowFetchHistoryOptions::builder().build())
            .into_events()
            .await
            .expect("genuine Temporal parent History");
        let validations = history.iter().filter_map(|event| match &event.attributes {
            Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(a))
                if a.workflow_id.starts_with("alegria-owner-validate-v1-") =>
            {
                Some((event.event_id, a.workflow_id.as_str()))
            }
            _ => None,
        }).collect::<Vec<_>>();
        let operations = history.iter().filter_map(|event| match &event.attributes {
            Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(a))
                if a.workflow_id.starts_with("alegria-owner-operation-v2-") =>
            {
                Some((event.event_id, a.workflow_id.as_str()))
            }
            _ => None,
        }).collect::<Vec<_>>();
        assert_eq!(validations.len(), 1);
        assert_eq!(operations.len(), 1);
        assert!(validations[0].0 < operations[0].0);
        // Replay both native server-issued Child histories, including the
        // ValidateOnly gate. An ordinary mocked Rust invocation is not proof.
        for (kind, workflow_id) in [
            ("validate", validations[0].1),
            ("execute", operations[0].1),
        ] {
            let child = client.get_workflow_handle::<UntypedWorkflow>(workflow_id.to_owned());
            let server_history = child
                .fetch_history(WorkflowFetchHistoryOptions::builder().build())
                .to_json()
                .await
                .expect("server-issued Truth Child History for native SDK replay");
            assert!(server_history.len() > 100);
            let replay_file = secret(&format!("truth-{kind}-server-history"), "{}");
            fs::write(&replay_file, server_history).unwrap();
            let replay = Command::new(&truth_bin)
                .arg("--replay-history")
                .arg(&replay_file)
                .env("WORKER_BUILD_ID", &build_id)
                .env_remove("DATABASE_URL")
                .output()
                .expect("run exact owner binary SDK History replay");
            fs::remove_file(&replay_file).unwrap();
            assert!(
                replay.status.success(),
                "{}",
                String::from_utf8_lossy(&replay.stderr)
            );
            assert!(String::from_utf8_lossy(&replay.stdout)
                .contains("CI_TEMPORAL_TRUTH_PURE_OWNER_REPLAY=PASS"));
        }
        assert_eq!(proof.child_workflow_id, operations[0].1);
        gate_a_pure_child_readback(
            &client, &run.plan.nodes[0].operation, operations[0].1, owner_result,
        ).await;
    }

    // Native, schema-identical TR-01 -> TR-06 with a separate external
    // policy context. Prove the consumer executes only after actual server
    // History confirms the prior child. The result remains conditional.
    let recipe = InlinePureRecipe {
        steps: vec![
            InlinePureRecipeStep {
                id: "assertions".into(),
                operation: BuildFactAssertionsV1::contract().reference,
                inputs: std::collections::BTreeMap::from([(
                    "input".into(),
                    InlinePureSource::Literal {
                        payload: br#"{"source":{"source_key":"manufacturer","snapshot_ref":"manufacturer-snapshot","section_id":"warranty"},"raw_text":"Furniture warranty is 5 years.","facts":[{"candidate_id":"a","subject_key":"kitchen","predicate_key":"warranty","object":{"amount":5,"unit":"year"},"applicability":{"kind":"scoped","dimensions":{"component":"furniture"}},"evidence_quote":"Furniture warranty is 5 years.","span_start":0,"span_end":30,"uncertainty_flags":[]}]}"#.to_vec(),
                    },
                )]),
                after: Default::default(),
            },
            InlinePureRecipeStep {
                id: "adjudicate".into(),
                operation: AdjudicateFactsV1::contract().reference,
                inputs: std::collections::BTreeMap::from([
                    (
                        "assertions".into(),
                        InlinePureSource::Produced {
                            step: "assertions".into(),
                            port: "output".into(),
                        },
                    ),
                    (
                        "context".into(),
                        InlinePureSource::Literal {
                            payload: br#"{"assertion_freshness":"fresh","assertion_completeness":"complete","additional_candidates":[{"candidate":{"source":{"source_key":"installer","snapshot_ref":"installer-snapshot","section_id":"warranty"},"raw_text":"Furniture warranty is 5 years.","fact":{"candidate_id":"b","subject_key":"kitchen","predicate_key":"warranty","object":{"amount":5,"unit":"year"},"applicability":{"kind":"scoped","dimensions":{"component":"furniture"}},"evidence_quote":"Furniture warranty is 5 years.","span_start":0,"span_end":30,"uncertainty_flags":[]}},"freshness":"fresh","completeness":"complete"}],"source_policy":{"manufacturer":{"authority_class":"primary_authority","trust_level":5,"independence_group_key":"group-a"},"installer":{"authority_class":"official_publisher","trust_level":4,"independence_group_key":"group-b"}}}"#.to_vec(),
                        },
                    ),
                ]),
                after: Default::default(),
            },
        ],
    };
    let run_id = Uuid::new_v4().to_string();
    let (run, _) = compile_inline_pure_recipe(
        &installed.routes, "ci-native-truth-owner", &run_id, &recipe,
    ).expect("two compatible owner-native Truth nodes");
    let parent = client.start_workflow(
        UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
        RawValue::from_value(&run, &PayloadConverter::serde_json()),
        WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2,
            operation_dag_parent_workflow_id_v2(&run_id)).build(),
    ).await.expect("native Truth composed recipe");
    let completed = timeout(Duration::from_secs(90),
        parent.get_result(WorkflowGetResultOptions::default()))
        .await.expect("Truth Produced recipe timed out")
        .expect("Truth Produced receipt must be independently attested");
    let receipt: OperationDagReceiptV1 = completed.to_value(&PayloadConverter::serde_json());
    assert_eq!(receipt.order, vec!["assertions".into(), "adjudicate".into()]);
    let assessment: AdjudicateFactsOutputV1 = serde_json::from_slice(
        &receipt.owner_results[&"adjudicate".into()].outputs[&"output".into()].payload,
    ).unwrap();
    assert_eq!(assessment.status, FactAdjudicationStatusV1::ConditionalSupport);
    assert_eq!(assessment.evidence_basis, CandidateEvidenceBasisV1::CallerSupplied);
    assert_eq!(assessment.decisions.len(), 2);
    let proof = &receipt.produced_evidence[&"produced:adjudicate:output".into()];
    let parent_history = parent.fetch_history(WorkflowFetchHistoryOptions::builder().build())
        .into_events().await.expect("exact parent History for Truth recipe");
    let starts: Vec<_> = parent_history.iter().filter_map(|event| match &event.attributes {
        Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(a))
            if a.workflow_execution.as_ref().is_some_and(|id|
                id.workflow_id == proof.child_workflow_id) => a.workflow_execution.as_ref(),
        _ => None,
    }).collect();
    assert_eq!(starts.len(), 1);
    let execution = starts[0];
    assert!(!execution.run_id.is_empty());
    let child = temporalio_client::WorkflowExecutionInfo::builder()
        .namespace(temporal.namespace.clone())
        .workflow_id(execution.workflow_id.clone())
        .run_id(execution.run_id.clone())
        .build().bind_untyped(client.clone());
    let history = child.fetch_history(WorkflowFetchHistoryOptions::builder().build())
        .into_events().await.expect("actual Truth consumer History");
    let scheduled: Vec<_> = history.iter().filter_map(|event| match &event.attributes {
        Some(Attributes::ActivityTaskScheduledEventAttributes(a)) =>
            Some((event.event_id, a.activity_type.as_ref().map(|ty| ty.name.as_str()))),
        _ => None,
    }).collect();
    assert_eq!(scheduled.len(), 1);
    assert_eq!(scheduled[0].1, Some("attest_truth_owner_history_v1"));
    let completed: Vec<_> = history.iter().filter_map(|event| match &event.attributes {
        Some(Attributes::ActivityTaskCompletedEventAttributes(a))
            if a.scheduled_event_id == scheduled[0].0 => Some(event.event_id),
        _ => None,
    }).collect();
    assert_eq!(completed.len(), 1);
    assert!(history.iter().any(|event| event.event_id > completed[0]
        && matches!(&event.attributes,
            Some(Attributes::WorkflowExecutionCompletedEventAttributes(_)))));
    let replay_file = secret("truth-produced-adjudication-history", "{}");
    fs::write(&replay_file, child.fetch_history(
        WorkflowFetchHistoryOptions::builder().build(),
    ).to_json().await.unwrap()).unwrap();
    let replay = Command::new(&truth_bin).arg("--replay-history").arg(&replay_file)
        .env("WORKER_BUILD_ID", &build_id)
        .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH", &catalog.0)
        .env_remove("DATABASE_URL").output().expect("replay produced Truth child");
    fs::remove_file(&replay_file).unwrap();
    assert!(replay.status.success(), "{}", String::from_utf8_lossy(&replay.stderr));

    // Every Truth operation must reject unknown fields at its *own*
    // independently executed ValidateOnly boundary. In particular, a nested
    // forged source field cannot reach contradiction classification.
    let mut invalid_cases = vec![
        (
            JudgeCompletenessV1::contract(),
            br#"{"section_id":"s","raw_text":"fee","source_numeric_tokens":[],"extracted_numeric_tokens":[],"extracted_rule_keys":[],"owner_override":true}"#.to_vec(),
        ),
        (
            DetectContradictionsV1::contract(),
            br#"{"run_id":"r","facts":[{"subject_key":"fee","predicate_key":"amount","value_normalized":"80 EUR","source_key":"official","confidence":0.9,"owner_override":true}]}"#.to_vec(),
        ),
        (
            ValidateTruthCandidateV1::contract(),
            br#"{"candidate":{"rule_candidate_id":"candidate-1","context_key":"context-1","role":"DOCUMENT_REQUIRED","concept_canonical_key":"passport","raw_mention":"valid passport","params":{"document":"passport"},"scope":{},"unresolved_applicability":false,"severity":"required","derivation_type":"deterministic","confidence":0.9,"evidence_section_id":1,"evidence_quote":"The applicant must submit a valid passport.","span_start":0,"span_end":43,"source_key":"source-1","source_tier":"official","source_snapshot_hash":"fixture-snapshot","is_numeric":false,"is_range":false,"is_incomplete":false,"uncertainty_flags":[],"verified":true},"raw_text":"The applicant must submit a valid passport."}"#.to_vec(),
        ),
        (
            BuildFactAssertionsV1::contract(),
            br#"{"source":{"source_key":"manufacturer","snapshot_ref":"caller-snapshot-1","section_id":"warranty"},"raw_text":"Furniture warranty is 5 years.","facts":[{"candidate_id":"furniture-1","subject_key":"kitchen","predicate_key":"warranty","object":{"amount":5,"unit":"year"},"applicability":{"kind":"scoped","dimensions":{"component":"furniture"}},"evidence_quote":"Furniture warranty is 5 years.","span_start":0,"span_end":30,"uncertainty_flags":[],"verified":true}]}"#.to_vec(),
        ),
        (
            ResolveFactConflictV1::contract(),
            br#"{"left":{"source":{"source_key":"manufacturer","snapshot_ref":"caller-snapshot-1","section_id":"warranty"},"raw_text":"furniture warranty is 5 years.","fact":{"candidate_id":"furniture-1","subject_key":"kitchen","predicate_key":"warranty","object":{"amount":5,"unit":"year"},"applicability":{"kind":"scoped","dimensions":{"component":"furniture"}},"evidence_quote":"furniture warranty is 5 years.","span_start":0,"span_end":30,"uncertainty_flags":[]}},"right":{"source":{"source_key":"manufacturer","snapshot_ref":"caller-snapshot-1","section_id":"warranty-hardware"},"raw_text":"hardware warranty is 2 years.","fact":{"candidate_id":"hardware-1","subject_key":"kitchen","predicate_key":"warranty","object":{"amount":2,"unit":"year"},"applicability":{"kind":"scoped","dimensions":{"component":"hardware"}},"evidence_quote":"hardware warranty is 2 years.","span_start":0,"span_end":29,"uncertainty_flags":[],"verified":true}},"single_value_dimensions":["component"]}"#.to_vec(),
        ),
        (
            AdjudicateFactsV1::contract(),
            br#"{"assertions":{"source":{"source_key":"manufacturer","snapshot_ref":"manufacturer-snapshot","section_id":"warranty"},"raw_text":"Furniture warranty is 5 years.","source_identity_present":true,"evidence_basis":"caller_supplied","assertions":[{"candidate_id":"a","subject_key":"kitchen","predicate_key":"warranty","object":{"amount":5,"unit":"year"},"applicability":{"kind":"scoped","dimensions":{"component":"furniture"}},"evidence_quote":"Furniture warranty is 5 years.","span_start":0,"span_end":30,"uncertainty_flags":[]}],"rejected":[]},"context":{"assertion_freshness":"fresh","assertion_completeness":"complete","additional_candidates":[{"candidate":{"source":{"source_key":"installer","snapshot_ref":"installer-snapshot","section_id":"warranty"},"raw_text":"Furniture warranty is 5 years.","fact":{"candidate_id":"b","subject_key":"kitchen","predicate_key":"warranty","object":{"amount":5,"unit":"year"},"applicability":{"kind":"scoped","dimensions":{"component":"furniture"}},"evidence_quote":"Furniture warranty is 5 years.","span_start":0,"span_end":30,"uncertainty_flags":[]}},"freshness":"fresh","completeness":"complete"}],"source_policy":{"manufacturer":{"authority_class":"primary_authority","trust_level":5,"override_eligible":true,"independence_group_key":"group-a"},"installer":{"authority_class":"official_publisher","trust_level":4,"independence_group_key":"group-b"}}}}"#.to_vec(),
        ),
    ];
    // Both forged nested fields and correctly shaped foreign tenant data
    // must stop at ValidateOnly, without an executable Child.
    invalid_cases.extend(knowledge_operation_samples("foreign-tenant"));
    for (contract, payload) in knowledge_operation_samples("ci-native-truth-owner") {
        let mut value: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        let path = match (contract.reference.id.as_str(), contract.reference.revision) {
            ("knowledge.schema.validate", 1) => "/predicates/0",
            ("knowledge.claims.validate" | "knowledge.conflicts.classify" | "knowledge.coverage.assess", 1) => "/claims/0/claim",
            ("truth.triples.build", 2) => "/data/claims/0/claim",
            ("knowledge.conflicts.classify" | "knowledge.coverage.assess", 2) => "/set/data/claims/0/claim",
            ("truth.adjudicate", 2) => "/coverage/set/data/claims/0/claim",
            _ => panic!("missing negative fixture path for {:?}", contract.reference),
        };
        let target = value.pointer_mut(path).and_then(serde_json::Value::as_object_mut)
            .expect("negative fixture must target an existing nested DTO object");
        assert!(target.insert("verified".into(), serde_json::json!(true)).is_none());
        invalid_cases.push((contract, serde_json::to_vec(&value).unwrap()));
    }
    for (contract, invalid_payload) in invalid_cases {
        let (invalid, _) = truth_native_v2_case(
            contract,
            invalid_payload,
            &build_id,
        );
        let invalid_id = operation_dag_parent_workflow_id_v2(&invalid.plan.scope.run_id);
        let denied = client.start_workflow(
            UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
            RawValue::from_value(&invalid, &PayloadConverter::serde_json()),
            WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2, invalid_id).build(),
        ).await.expect("start invalid native Truth DTO on disposable Temporal");
        let rejected = timeout(
            Duration::from_secs(90),
            denied.get_result(WorkflowGetResultOptions::default()),
        ).await.expect("invalid DTO must be denied, not remain running");
        assert!(rejected.is_err(), "unknown field must fail in owner ValidateOnly");
        let denied_history = denied.fetch_history(
            WorkflowFetchHistoryOptions::builder().build()
        ).into_events().await.unwrap();
        assert_eq!(denied_history.iter().filter(|event| matches!(
            &event.attributes,
            Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(a))
                if a.workflow_id.starts_with("alegria-owner-validate-v1-")
        )).count(), 1);
        assert_eq!(denied_history.iter().filter(|event| matches!(
            &event.attributes,
            Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(a))
                if a.workflow_id.starts_with("alegria-owner-operation-v2-")
        )).count(), 0, "invalid DTO must never reach executable owner Child");
        assert!(denied_history.iter().any(|event| matches!(
            &event.attributes,
            Some(Attributes::ChildWorkflowExecutionFailedEventAttributes(_))
        )));
        gate_a_invalid_input_refused(&invalid.plan.nodes[0].operation, &denied_history);
    }
}
